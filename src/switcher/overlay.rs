//! The thread that shows the deck. It owns the window over the screen, and turns
//! a slide into the motion of the deck.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, MonitorFromRect,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use super::Place;
use super::backdrop::{Coming, Shown};
use super::loader::{COARSEST, Loaded, Loader, NO_PICTURE, picture_size};
use super::preview::{Preview, Shot, Target};
use super::previews::Previews;
use super::render::{Renderer, Texture};
use super::scene::{Card, Scene, card_size};
use super::windows::{self as open, Window};
use crate::{display, theme};

/// Wakes the thread after a command or a picture was sent.
const WM_WAKE: u32 = WM_APP;
/// Frees an unused early capture if no slide follows a finger landing.
const FREE_TIMER: usize = 1;
const PREVIEW_TIMER: usize = 2;
const PROTECT_TIMER: usize = 3;
const FREE_MS: u32 = 2_000;
/// How often an open deck looks for a window that has started to block capture.
const PROTECT_MS: u32 = 50;

/// How long the first frame waits for the picture of the window in front.
/// Without it, a card with an icon would cover the window for a moment.
const PATIENCE: Duration = Duration::from_millis(60);
/// A picture taken when the finger landed is still right this long.
const FRESH: Duration = Duration::from_millis(1500);
/// The time of the first frame after the deck stood still.
const ONE_FRAME: f32 = 1.0 / 120.0;

enum Command {
    Prepare,
    Begin,
    Add(f32),
    End,
    Cancel,
}

/// Sends the slide to the thread of the overlay.
#[derive(Clone)]
pub struct Switcher {
    commands: Sender<Command>,
    window: isize,
}

impl Switcher {
    /// Starts the thread. It draws nothing yet.
    pub fn spawn() -> Self {
        Self::spawn_at(display::test_point())
    }

    /// Like `spawn`, but always on the screen that has this point.
    pub(super) fn spawn_at(point: Option<(i32, i32)>) -> Self {
        let (commands, received) = mpsc::channel();
        let (ready, window) = mpsc::channel();
        thread::spawn(
            move || match create_window(w!("TouchpadSwitcher"), Some(on_message)) {
                Ok(window) => {
                    let _ = ready.send(window.0 as isize);
                    Overlay::new(window, received, point).run();
                }
                Err(e) => eprintln!("The window switcher is not available: {e}"),
            },
        );
        // Zero makes every wake-up a message to no window.
        Self {
            commands,
            window: window.recv().unwrap_or(0),
        }
    }

    /// A finger landed where a slide could open the deck, so the first picture
    /// gets ready.
    pub fn prepare(&self) {
        self.send(Command::Prepare);
    }

    pub fn begin(&self) {
        self.send(Command::Begin);
    }

    /// Moves by a number of cards. Positive goes to the next window.
    pub fn add(&self, cards: f32) {
        self.send(Command::Add(cards));
    }

    /// The finger lifted, so the chosen window comes to the front.
    pub fn end(&self) {
        self.send(Command::End);
    }

    pub fn cancel(&self) {
        self.send(Command::Cancel);
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            wake(self.window);
        }
    }
}

/// Makes the thread of the overlay look at its channels.
pub(super) fn wake(window: isize) {
    if window != 0 {
        let window = HWND(window as _);
        let _ = unsafe { PostMessageW(Some(window), WM_WAKE, WPARAM(0), LPARAM(0)) };
    }
}

/// Creates a hidden window for showing something over all others.
pub fn create_window(name: PCWSTR, on_message: WNDPROC) -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: on_message,
        lpszClassName: name,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        CreateWindowExW(
            // Never takes focus or clicks, and stays out of Alt+Tab.
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }
}

/// Leaves every message to Windows.
pub(super) extern "system" fn on_message(
    window: HWND,
    message: u32,
    a: WPARAM,
    b: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, a, b) }
}

/// The screen that the overlay covers.
#[derive(Clone, Copy)]
struct Monitor {
    area: RECT,
    scale: f32,
}

impl Monitor {
    /// The monitor at the fixed point if there is one, or else with the window in
    /// front, or else with the cursor.
    fn find(fixed: Option<(i32, i32)>, front: Option<&Window>) -> Result<Self> {
        unsafe {
            let monitor = match (fixed, front) {
                (Some((x, y)), _) => MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY),
                (None, Some(window)) => MonitorFromRect(&window.frame, MONITOR_DEFAULTTOPRIMARY),
                (None, None) => {
                    let mut cursor = POINT::default();
                    GetCursorPos(&mut cursor)?;
                    MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
                }
            };
            Self::read(monitor)
        }
    }

    fn read(monitor: HMONITOR) -> Result<Self> {
        Ok(Self {
            area: display::info(monitor)?.rcMonitor,
            scale: display::scale(monitor)?,
        })
    }

    fn size(&self) -> (u32, u32) {
        let area = self.area;
        (
            (area.right - area.left).max(1) as u32,
            (area.bottom - area.top).max(1) as u32,
        )
    }

    fn has(&self, window: &Window) -> bool {
        let (frame, area) = (window.frame, self.area);
        let x = frame.left + (frame.right - frame.left) / 2;
        let y = frame.top + (frame.bottom - frame.top) / 2;
        (area.left..area.right).contains(&x) && (area.top..area.bottom).contains(&y)
    }

    /// The shape and the place of a window. It has no place here if it is
    /// minimized or mostly on another monitor.
    fn card(&self, window: &Window) -> Card {
        let (frame, area) = (window.frame, self.area);
        let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
        let is_empty = w <= 0 || h <= 0;
        Card {
            place: (self.has(window) && !window.minimized && !is_empty).then(|| Place {
                x: (frame.left - area.left) as f32,
                y: (frame.top - area.top) as f32,
                w: w as f32,
                h: h as f32,
            }),
            aspect: if is_empty { 1.6 } else { w as f32 / h as f32 },
        }
    }

    /// The size of the sharpest picture that the card of a window can show.
    fn picture_size(&self, window: &Window) -> (u32, u32) {
        let (w, h) = self.size();
        picture_size(card_size((w as f32, h as f32), self.card(window).aspect))
    }
}

/// The open windows, and which one is in front. A demo on a fixed screen has
/// only the windows there, and leaves the other screens alone.
fn find_windows(fixed: Option<(i32, i32)>) -> (Vec<Window>, Option<usize>) {
    let mut windows = open::list();
    if fixed.is_some()
        && let Ok(monitor) = Monitor::find(fixed, None)
    {
        windows.retain(|window| monitor.has(window));
        let front = windows.iter().position(|window| !window.minimized);
        return (windows, front);
    }
    let front = open::in_front(&windows);
    (windows, front)
}

/// The open windows in the order of Alt+Tab, with the one in front first,
/// whether there is one, and the screen to show them on.
fn survey(fixed: Option<(i32, i32)>) -> Result<(Vec<Window>, bool, Monitor)> {
    let (mut windows, front) = find_windows(fixed);
    // The list is in order of use, but a window that stays on top of the others
    // can come before the one in front.
    if let Some(front) = front {
        windows[..=front].rotate_right(1);
    }
    let from_front = front.is_some();
    let monitor = Monitor::find(fixed, from_front.then(|| &windows[0]))?;
    Ok((windows, from_front, monitor))
}

/// The picture of the window in front, taken when a finger landed.
struct Early {
    window: isize,
    /// Tells whether the handle belongs to another window by now.
    owner: Option<(u32, u32)>,
    taken: Instant,
    picture: Receiver<Option<Texture>>,
}

impl Early {
    fn take(front: &Window, limit: (u32, u32)) -> Self {
        let owner = open::owner(front.handle);
        let (sender, picture) = mpsc::channel();
        let window = front.clone();
        thread::spawn(move || {
            let make = |w, h, pixels: &[u32]| Texture::new((w, h), pixels, 0);
            sender.send(open::picture(&window, limit, make).flatten())
        });
        Self {
            window: front.handle,
            owner,
            taken: Instant::now(),
            picture,
        }
    }

    /// Whether it shows this window, which has this owner now.
    fn shows(&self, window: isize, owner: Option<(u32, u32)>) -> bool {
        self.window == window && owner.is_some() && self.owner == owner
    }
}

/// The open windows of one slide.
struct Deck {
    windows: Vec<Window>,
    blocked: open::Blocked,
    /// Whether the first card is the window in front.
    from_front: bool,
    scene: Scene,
    scale: f32,
    loader: Loader,
    /// Follows the window of the chosen card.
    live: Preview,
    pictures: Pictures,
    /// The size of the sharpest picture of each card.
    sizes: Vec<(u32, u32)>,
    /// What the blurred desktop shows, if there is one.
    shown: Option<Shown>,
    /// The time of the last frame, or `None` if the deck stood still.
    last: Option<Instant>,
    /// Whether the finger is gone.
    closing: bool,
    report: Report,
}

impl Deck {
    /// Makes the chosen card the live one. It stands still if its window blocks
    /// capture or is minimized, or once the deck closes.
    fn aim(&self) {
        let index = self.scene.chosen();
        let target = self.windows.get(index).filter(|window| {
            !self.closing
                && !window.minimized
                && !self.blocked.has(index)
                && open::can_capture(window.handle)
        });
        self.live.aim(target.map(|window| Target {
            index,
            window: window.clone(),
            limit: self.sizes[index],
        }));
    }

    /// Puts a picture on its card, and asks for a frame that shows it.
    fn place(&mut self, shot: Shot, renderer: &mut Renderer, previews: &mut Previews) {
        let Shot {
            index,
            taken,
            picture,
        } = shot;
        if !self.pictures.accept(index, taken, &self.blocked) {
            return;
        }
        let window = &self.windows[index];
        if !window.minimized && taken.is_some() {
            previews.keep_open(window.handle, picture.small());
        }
        // The user may have moved far away from the card meanwhile.
        let wanted = self.loader.wanted(index);
        if wanted != NO_PICTURE {
            renderer.set_picture(index, picture);
            renderer.reduce_picture(index, wanted);
            self.scene.picture_arrived(index);
            self.last.get_or_insert_with(Instant::now);
        }
    }
}

/// When the picture on each card was taken. The live pictures and those of the
/// loader come from different threads, so an older one can arrive last.
struct Pictures(Vec<Option<Instant>>);

impl Pictures {
    fn new(count: usize) -> Self {
        Self(vec![None; count])
    }

    /// Whether a picture may go on its card, which then has it.
    fn accept(&mut self, index: usize, taken: Option<Instant>, blocked: &open::Blocked) -> bool {
        let Some(last) = self.0.get_mut(index) else {
            return false;
        };
        // No time at all counts as older than any.
        if blocked.has(index) || *last > taken {
            return false;
        }
        *last = taken;
        true
    }
}

/// What the app prints when a deck closes.
struct Report {
    begun: Instant,
    first: Option<Duration>,
    /// How long each frame took to draw.
    frames: Vec<Duration>,
}

impl Report {
    fn print(mut self) {
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        self.frames.sort_unstable();
        let at = |share: f64| {
            let last = self.frames.len().saturating_sub(1) as f64;
            ms(*self
                .frames
                .get((last * share) as usize)
                .unwrap_or(&Duration::ZERO))
        };
        println!(
            "Switcher closed. First frame after {:.1} ms, {} frames, median {:.2} ms, \
             95% under {:.2} ms, slowest {:.2} ms.",
            ms(self.first.unwrap_or_default()),
            self.frames.len(),
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }
}

struct Overlay {
    window: HWND,
    commands: Receiver<Command>,
    /// A point on the only screen to use, for the demo.
    fixed: Option<(i32, i32)>,
    renderer: Option<Renderer>,
    early: Option<Early>,
    /// The picture of the desktop, taken when a finger landed.
    behind: Option<Coming>,
    deck: Option<Deck>,
    previews: Previews,
}

impl Overlay {
    fn new(window: HWND, commands: Receiver<Command>, fixed: Option<(i32, i32)>) -> Self {
        Self {
            window,
            commands,
            fixed,
            renderer: None,
            early: None,
            behind: None,
            deck: None,
            previews: Previews::default(),
        }
    }

    fn run(&mut self) {
        loop {
            if !self.pump() {
                return;
            }
            if self.is_drawing()
                && let Some(renderer) = &self.renderer
            {
                // Commands are read after this, so the frame has the newest movement.
                renderer.wait();
            }
            while let Ok(command) = self.commands.try_recv() {
                self.on_command(command);
            }
            self.take_loaded();
            if self.is_drawing()
                && let Err(e) = self.draw()
            {
                eprintln!("The window switcher could not draw: {e}");
                self.close();
            }
        }
    }

    /// Handles the messages that are here. Waits for one if nothing moves.
    /// Returns false when the thread should end.
    fn pump(&mut self) -> bool {
        let mut message = MSG::default();
        unsafe {
            if !self.is_drawing() {
                if GetMessageW(&mut message, None, 0, 0).0 <= 0 {
                    return false;
                }
                self.on_window_message(&message);
            }
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    return false;
                }
                self.on_window_message(&message);
            }
        }
        true
    }

    fn on_window_message(&mut self, message: &MSG) {
        if message.message == WM_TIMER && message.wParam.0 == PREVIEW_TIMER {
            self.previews.prune(open::owner, open::can_capture);
            if self.previews.is_empty() {
                let _ = unsafe { KillTimer(Some(self.window), PREVIEW_TIMER) };
            }
            return;
        }
        if message.message == WM_TIMER && message.wParam.0 == FREE_TIMER {
            if self.deck.is_none() {
                self.early = None;
                self.behind = None;
            }
            let _ = unsafe { KillTimer(Some(self.window), FREE_TIMER) };
            return;
        }
        unsafe { DispatchMessageW(message) };
    }

    fn is_drawing(&self) -> bool {
        self.deck
            .as_ref()
            .is_some_and(|deck| deck.scene.is_moving() || deck.closing || deck.last.is_some())
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Prepare => self.prepare(),
            Command::Begin => {
                if let Err(e) = self.begin() {
                    eprintln!("The window switcher could not open: {e}");
                    self.close();
                }
            }
            Command::Add(cards) => {
                let open = self.deck.as_mut().filter(|deck| !deck.closing);
                if let Some(deck) = open {
                    let changed = deck.scene.drag(cards);
                    if changed {
                        deck.aim();
                        let details = deck.loader.choose(deck.scene.chosen(), cards > 0.0);
                        if let Some(renderer) = &mut self.renderer {
                            for (index, detail) in details.into_iter().enumerate() {
                                renderer.reduce_picture(index, detail);
                            }
                        }
                    }
                    // Without animations the deck has already jumped and does not
                    // move, so this frame has to be asked for.
                    if changed && !deck.scene.is_moving() {
                        deck.last.get_or_insert_with(Instant::now);
                    }
                }
            }
            Command::End => {
                if let Some(deck) = self.open_deck() {
                    deck.closing = true;
                    deck.aim();
                    let chosen = deck.scene.chosen();
                    if chosen != 0 || !deck.from_front {
                        let window = deck.windows[chosen].handle;
                        // Another thread, because Windows can take a moment.
                        thread::spawn(move || {
                            if !open::activate(window) {
                                eprintln!("The chosen window did not come to the front.");
                            }
                        });
                    }
                    deck.scene.switch();
                }
            }
            Command::Cancel => {
                if let Some(deck) = self.open_deck() {
                    deck.closing = true;
                    deck.aim();
                    deck.scene.cancel();
                }
            }
        }
    }

    /// The deck that the finger moves. One that closes ignores the finger.
    fn open_deck(&mut self) -> Option<&mut Deck> {
        self.deck.as_mut().filter(|deck| !deck.closing)
    }

    /// Takes the pictures of the window in front and of the desktop, which are the
    /// slow part of `begin`.
    fn prepare(&mut self) {
        if self.deck.is_some() {
            return;
        }
        let (windows, front) = find_windows(self.fixed);
        let front = front.map(|i| &windows[i]);
        if let Ok(monitor) = Monitor::find(self.fixed, front) {
            self.early = front
                .filter(|front| !front.minimized)
                .map(|front| Early::take(front, monitor.picture_size(front)));
            self.behind = Some(Coming::take(monitor.area));
        }
        unsafe { SetTimer(Some(self.window), FREE_TIMER, FREE_MS, None) };
    }

    fn begin(&mut self) -> Result<()> {
        let begun = Instant::now();
        // The last deck can still be closing. It must not stand still on the
        // screen while this one gets ready.
        if self.deck.is_some() {
            self.close();
            // It must be gone before the desktop is pictured.
            let _ = unsafe { DwmFlush() };
        }
        let early = self.early.take();
        let behind = self.behind.take();
        let (windows, from_front, monitor) = survey(self.fixed)?;
        if windows.is_empty() {
            return Ok(());
        }
        let behind = behind
            .filter(|behind| behind.area == monitor.area && behind.taken.elapsed() < FRESH)
            .unwrap_or_else(|| Coming::take(monitor.area));
        // Before any picture is shown, those of windows that block capture go.
        self.previews.prune(open::owner, open::can_capture);
        let mut blocked = open::Blocked::new(&windows, open::can_capture);
        let renderer = self
            .renderer
            .insert(Renderer::new(Some(self.window), monitor.size())?);
        renderer.make_room(windows.len());

        let cards: Vec<_> = windows.iter().map(|window| monitor.card(window)).collect();
        let size = monitor.size();
        let mut scene = Scene::new(
            (size.0 as f32, size.1 as f32),
            monitor.scale,
            cards,
            from_front,
            theme::wants_animation(),
        );

        // The first card takes the place of the real window, so it needs a
        // picture before anything appears.
        let left = || PATIENCE.saturating_sub(begun.elapsed());
        let mut pictures = Pictures::new(windows.len());
        let mut has_first = false;
        if from_front && !windows[0].minimized && !blocked.has(0) {
            let front = &windows[0];
            let early = early
                .filter(|early| {
                    early.shows(front.handle, open::owner(front.handle))
                        && early.taken.elapsed() < FRESH
                })
                .unwrap_or_else(|| Early::take(front, monitor.picture_size(front)));
            let picture = early.picture.recv_timeout(left()).ok().flatten();
            // While it waited, a window can have closed or started to block capture.
            for index in blocked.newly(&windows, open::can_capture) {
                self.previews.forget(windows[index].handle);
            }
            if let Some(picture) = picture
                && early.shows(front.handle, open::owner(front.handle))
                && pictures.accept(0, Some(early.taken), &blocked)
            {
                self.previews.keep_open(front.handle, picture.small());
                renderer.set_picture(0, picture);
                scene.picture_arrived(0);
                has_first = true;
            }
        }

        // Once the deck is on the screen, a picture would have the deck in it. So
        // one that is late is not used, and the desktop is only dark.
        let behind = behind.backdrop.recv_timeout(left()).ok().flatten();
        let mut shown = None;
        if let Some(behind) = behind.filter(|behind| behind.shown.is_still_allowed()) {
            shown = renderer
                .set_backdrop(Some(behind.picture))
                .then_some(behind.shown);
        }

        let area = monitor.area;
        unsafe {
            SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                SWP_NOACTIVATE,
            )?;
        }
        let sizes: Vec<_> = windows.iter().map(|w| monitor.picture_size(w)).collect();
        // Only a minimized window can need a kept picture, if Windows has none of
        // it. It is as coarse as the loader's smallest ones.
        let saved = windows
            .iter()
            .map(|window| {
                let kept = window
                    .minimized
                    .then(|| self.previews.of_open(window.handle));
                let kept = kept.flatten()?;
                let size = (kept.width, kept.height);
                Texture::new(size, &kept.pixels(), COARSEST)
            })
            .collect();
        let loader = Loader::start(
            saved,
            &windows,
            sizes.clone(),
            has_first,
            size.0,
            monitor.scale,
            self.window.0 as isize,
        );
        // It wakes the thread while the deck stands still.
        unsafe { SetTimer(Some(self.window), PROTECT_TIMER, PROTECT_MS, None) };
        let deck = self.deck.insert(Deck {
            live: Preview::start(self.window.0 as isize),
            pictures,
            sizes,
            windows,
            blocked,
            from_front,
            scene,
            scale: monitor.scale,
            loader,
            shown,
            last: Some(Instant::now()),
            closing: false,
            report: Report {
                begun,
                first: None,
                frames: Vec::new(),
            },
        });
        deck.aim();
        Ok(())
    }

    /// Gives the renderer what the worker threads sent.
    fn take_loaded(&mut self) {
        let (Some(deck), Some(renderer)) = (&mut self.deck, &mut self.renderer) else {
            return;
        };
        // A window can start to block capture while the deck is open.
        for index in deck.blocked.newly(&deck.windows, open::can_capture) {
            self.previews.forget(deck.windows[index].handle);
            renderer.reduce_picture(index, NO_PICTURE);
            deck.aim();
            deck.last.get_or_insert_with(Instant::now);
        }
        if deck
            .shown
            .as_ref()
            .is_some_and(|shown| !shown.is_still_allowed())
        {
            deck.shown = None;
            renderer.set_backdrop(None);
            deck.last.get_or_insert_with(Instant::now);
        }
        if let Some(shot) = deck.live.take() {
            deck.place(shot, renderer, &mut self.previews);
        }
        while let Ok(loaded) = deck.loader.loaded.try_recv() {
            match loaded {
                Loaded::Picture(shot) => deck.place(shot, renderer, &mut self.previews),
                Loaded::Icon(index, icon) => renderer.set_icon(index, icon),
                Loaded::Title(index, title) => renderer.set_title(index, title),
            }
            // What arrives does not move, so this frame has to be asked for.
            deck.last.get_or_insert_with(Instant::now);
        }
    }

    fn draw(&mut self) -> Result<()> {
        let (Some(deck), Some(renderer)) = (&mut self.deck, &mut self.renderer) else {
            return Ok(());
        };
        let now = Instant::now();
        let is_first = deck.report.first.is_none();
        let seconds = match deck.last {
            // The first frame shows the desktop as it is.
            Some(_) if is_first => 0.0,
            Some(last) => (now - last).as_secs_f32(),
            None => ONE_FRAME,
        };
        deck.scene.step(seconds);
        if deck.scene.is_done() {
            self.close();
            return Ok(());
        }
        renderer.draw(&deck.scene.frame(), deck.scale)?;
        deck.last = deck.scene.is_moving().then_some(now);

        let report = &mut deck.report;
        report.frames.push(now.elapsed());
        if is_first {
            report.first = Some(report.begun.elapsed());
            let _ = unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
        }
        Ok(())
    }

    /// Takes the deck off the screen and immediately frees its buffers and pictures.
    fn close(&mut self) {
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        let _ = unsafe { KillTimer(Some(self.window), PROTECT_TIMER) };
        self.renderer = None;
        self.early = None;
        self.behind = None;
        if !self.previews.is_empty() {
            unsafe { SetTimer(Some(self.window), PREVIEW_TIMER, 500, None) };
        }
        if let Some(Deck { report, .. }) = self.deck.take() {
            report.print();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Monitor = Monitor {
        area: RECT {
            left: 1000,
            top: -200,
            right: 2920,
            bottom: 880,
        },
        scale: 1.0,
    };

    fn window(left: i32, top: i32, right: i32, bottom: i32) -> Window {
        Window {
            handle: 1,
            title: "A window".into(),
            frame: RECT {
                left,
                top,
                right,
                bottom,
            },
            minimized: false,
        }
    }

    #[test]
    fn a_window_has_its_place_on_the_overlay() {
        let card = MONITOR.card(&window(1100, -100, 1900, 400));
        let place = Place {
            x: 100.0,
            y: 100.0,
            w: 800.0,
            h: 500.0,
        };
        assert_eq!(card.place, Some(place));
        assert_eq!(card.aspect, 1.6);
    }

    #[test]
    fn an_early_picture_is_only_for_the_window_that_it_shows() {
        let early = |owner| Early {
            window: 1,
            owner,
            taken: Instant::now(),
            picture: mpsc::channel().1,
        };
        let taken = early(Some((5, 6)));
        assert!(taken.shows(1, Some((5, 6))));
        assert!(!taken.shows(2, Some((5, 6))));
        // Windows gave the handle to a window of another program or thread.
        assert!(!taken.shows(1, Some((7, 6))));
        assert!(!taken.shows(1, Some((5, 7))));
        // It has closed, now or before the picture was taken.
        assert!(!taken.shows(1, None));
        assert!(!early(None).shows(1, None));
    }

    #[test]
    fn the_newest_picture_stays_on_its_card() {
        let windows = [window(0, 0, 9, 9), window(0, 0, 9, 9)];
        let mut blocked = open::Blocked::new(&windows, |_| true);
        let mut pictures = Pictures::new(2);
        let now = Instant::now();
        let early = Some(now);
        let late = Some(now + Duration::from_millis(5));
        // One from an earlier use fills an empty card, and any other replaces it.
        assert!(pictures.accept(0, None, &blocked));
        assert!(pictures.accept(0, late, &blocked));
        // The loader began this one before the live one, and it arrives after it.
        assert!(!pictures.accept(0, early, &blocked));
        assert!(!pictures.accept(0, None, &blocked));
        // It says nothing about the other card, which keeps its own.
        assert!(pictures.accept(1, early, &blocked));
        assert!(!pictures.accept(2, late, &blocked));

        let mut protected = windows;
        protected[0].handle = 7;
        assert_eq!(blocked.newly(&protected, |window| window != 7), [0]);
        let later = Some(now + Duration::from_millis(9));
        assert!(!pictures.accept(0, later, &blocked));
        assert!(pictures.accept(1, later, &blocked));
    }

    #[test]
    fn a_window_elsewhere_has_a_shape_but_no_place() {
        let card = MONITOR.card(&window(0, 0, 800, 400));
        assert_eq!((card.place, card.aspect), (None, 2.0));
        let mut minimized = window(1100, 0, 1900, 400);
        minimized.minimized = true;
        let card = MONITOR.card(&minimized);
        assert_eq!((card.place, card.aspect), (None, 2.0));
        assert_eq!(MONITOR.card(&window(1100, 0, 1100, 0)).place, None);
    }
}
