//! The thread that shows the deck. It owns the window over the screen, and turns
//! a slide into the motion of the deck.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    MonitorFromRect,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use super::loader::{self, Loaded};
use super::render::Renderer;
use super::scene::{Card, Scene};
use super::windows::{self as open, Window};
use super::{Frame, Picture, Place};
use crate::theme;

/// Wakes the thread after a command or a picture was sent.
const WM_WAKE: u32 = WM_APP;
/// Frees the GPU parts after a while without use. They take more than 100 MB, and
/// about 85 ms to make when a finger lands on the edge.
const FREE_TIMER: usize = 1;
const FREE_MS: u32 = 5_000;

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
pub struct Switcher {
    commands: Sender<Command>,
    window: isize,
}

impl Switcher {
    /// Starts the thread. It makes nothing for the GPU yet.
    pub fn spawn() -> Self {
        Self::spawn_at(None)
    }

    /// Like `spawn`, but always on the screen that has this point.
    pub(super) fn spawn_at(point: Option<(i32, i32)>) -> Self {
        let (commands, received) = mpsc::channel();
        let (ready, window) = mpsc::channel();
        thread::spawn(move || match create_window() {
            Ok(window) => {
                let _ = ready.send(window.0 as isize);
                Overlay::new(window, received, point).run();
            }
            Err(e) => eprintln!("The window switcher is not available: {e}"),
        });
        // Zero makes every wake-up a message to no window.
        Self {
            commands,
            window: window.recv().unwrap_or(0),
        }
    }

    /// A finger landed where a slide could open the deck, so the GPU parts get ready.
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

fn create_window() -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        lpszClassName: w!("TouchpadSwitcher"),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        let window = CreateWindowExW(
            // Never takes focus or clicks, stays out of Alt+Tab, and has no
            // surface of its own, because the GPU draws it.
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_TOPMOST
                | WS_EX_NOREDIRECTIONBITMAP,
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
        )?;
        Ok(window)
    }
}

extern "system" fn on_message(window: HWND, message: u32, a: WPARAM, b: LPARAM) -> LRESULT {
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
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut unused) = (96, 96);
        unsafe {
            GetMonitorInfoW(monitor, &mut info).ok()?;
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused)?;
        }
        Ok(Self {
            area: info.rcMonitor,
            scale: dpi as f32 / 96.0,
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
}

/// The picture of the window in front, taken when a finger landed.
struct Early {
    window: isize,
    taken: Instant,
    picture: Receiver<Option<Picture>>,
}

impl Early {
    fn take(front: &Window, limit: (u32, u32)) -> Self {
        let (sender, picture) = mpsc::channel();
        let window = front.clone();
        thread::spawn(move || sender.send(open::picture(&window, limit)));
        Self {
            window: front.handle,
            taken: Instant::now(),
            picture,
        }
    }
}

/// The open windows of one slide.
struct Deck {
    windows: Vec<Window>,
    /// Whether the first card is the window in front.
    from_front: bool,
    scene: Scene,
    scale: f32,
    loaded: Receiver<Loaded>,
    /// The time of the last frame, or `None` if the deck stood still.
    last: Option<Instant>,
    /// Whether the finger is gone.
    closing: bool,
    report: Report,
}

/// What the app prints when a deck closes.
struct Report {
    begun: Instant,
    first: Option<Duration>,
    frames: u32,
    slowest: Duration,
}

struct Overlay {
    window: HWND,
    commands: Receiver<Command>,
    /// A point on the only screen to use, for the demo.
    fixed: Option<(i32, i32)>,
    renderer: Option<Renderer>,
    size: (u32, u32),
    early: Option<Early>,
    deck: Option<Deck>,
}

impl Overlay {
    fn new(window: HWND, commands: Receiver<Command>, fixed: Option<(i32, i32)>) -> Self {
        Self {
            window,
            commands,
            fixed,
            renderer: None,
            size: (0, 0),
            early: None,
            deck: None,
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
                // The GPU may be gone, for example after a driver update.
                self.renderer = None;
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
        if message.message == WM_TIMER && message.wParam.0 == FREE_TIMER {
            if self.deck.is_none() {
                self.renderer = None;
                self.early = None;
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
                    self.renderer = None;
                    self.close();
                }
            }
            Command::Add(cards) => {
                if let Some(deck) = self.open_deck() {
                    let changed = deck.scene.drag(cards);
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
                    let chosen = deck.scene.chosen();
                    if chosen != 0 || !deck.from_front {
                        let window = deck.windows[chosen].clone();
                        // Another thread, because Windows can take a moment.
                        thread::spawn(move || {
                            if !open::activate(&window) {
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
                    deck.scene.cancel();
                }
            }
        }
    }

    /// The deck that the finger moves. One that closes ignores the finger.
    fn open_deck(&mut self) -> Option<&mut Deck> {
        self.deck.as_mut().filter(|deck| !deck.closing)
    }

    /// The open windows, and which one is in front. A demo on a fixed screen has
    /// only the windows there, and leaves the other screens alone.
    fn find_windows(&self) -> (Vec<Window>, Option<usize>) {
        let mut windows = open::list();
        if self.fixed.is_some()
            && let Ok(monitor) = Monitor::find(self.fixed, None)
        {
            windows.retain(|window| monitor.has(window));
            let front = windows.iter().position(|window| !window.minimized);
            return (windows, front);
        }
        let front = open::in_front(&windows);
        (windows, front)
    }

    /// Makes the GPU parts and takes the picture of the window in front, which
    /// are the slow parts of `begin`.
    fn prepare(&mut self) {
        if self.deck.is_some() {
            return;
        }
        let (windows, front) = self.find_windows();
        let front = front.map(|i| &windows[i]);
        let result = Monitor::find(self.fixed, front).and_then(|monitor| {
            self.early = front
                .filter(|front| !front.minimized)
                .map(|front| Early::take(front, monitor.size()));
            self.make_renderer(monitor)
        });
        if let Err(e) = result {
            eprintln!("The window switcher could not get ready: {e}");
            self.renderer = None;
        }
        self.free_later();
    }

    fn free_later(&self) {
        unsafe { SetTimer(Some(self.window), FREE_TIMER, FREE_MS, None) };
    }

    fn make_renderer(&mut self, monitor: Monitor) -> Result<()> {
        let size = monitor.size();
        match &mut self.renderer {
            Some(_) if self.size == size => {}
            Some(renderer) => renderer.resize(size)?,
            None => self.renderer = Some(Renderer::new(Some(self.window), size)?),
        }
        self.size = size;
        Ok(())
    }

    fn begin(&mut self) -> Result<()> {
        let begun = Instant::now();
        // The last deck can still be closing. It must not stand still on the
        // screen while this one gets ready.
        if self.deck.is_some() {
            self.close();
        }
        let early = self.early.take();
        let (mut windows, front) = self.find_windows();
        if windows.is_empty() {
            return Ok(());
        }
        // The list is in order of use, but a window that stays on top of the
        // others can come before the one in front.
        if let Some(front) = front {
            windows[..=front].rotate_right(1);
        }
        let from_front = front.is_some();
        let monitor = Monitor::find(self.fixed, from_front.then(|| &windows[0]))?;
        self.make_renderer(monitor)?;
        let Some(renderer) = &mut self.renderer else {
            return Ok(());
        };
        renderer.clear(windows.len());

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
        let mut has_first = false;
        if from_front && !windows[0].minimized {
            let early = early
                .filter(|early| early.window == windows[0].handle && early.taken.elapsed() < FRESH)
                .unwrap_or_else(|| Early::take(&windows[0], size));
            if let Ok(Some(picture)) = early.picture.recv_timeout(PATIENCE) {
                renderer.set_picture(0, &picture)?;
                scene.picture_arrived(0);
                has_first = true;
            }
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
        let loaded = loader::start(
            &windows,
            has_first,
            size,
            monitor.scale,
            self.window.0 as isize,
        );
        self.deck = Some(Deck {
            windows,
            from_front,
            scene,
            scale: monitor.scale,
            loaded,
            last: Some(Instant::now()),
            closing: false,
            report: Report {
                begun,
                first: None,
                frames: 0,
                slowest: Duration::ZERO,
            },
        });
        Ok(())
    }

    /// Gives the renderer what the worker threads sent. A picture is large, so
    /// each frame takes only one.
    fn take_loaded(&mut self) {
        let (Some(deck), Some(renderer)) = (&mut self.deck, &mut self.renderer) else {
            return;
        };
        while let Ok(loaded) = deck.loaded.try_recv() {
            let result = match &loaded {
                Loaded::Picture(index, picture) => renderer.set_picture(*index, picture),
                Loaded::Icon(index, icon) => renderer.set_icon(*index, icon),
                Loaded::Title(index, title) => renderer.set_title(*index, title),
            };
            if let Err(e) = result {
                eprintln!("A window has no picture in the switcher: {e}");
                continue;
            }
            // Icons and titles do not move, so this frame has to be asked for.
            deck.last.get_or_insert_with(Instant::now);
            if let Loaded::Picture(index, _) = loaded {
                deck.scene.picture_arrived(index);
                // The rest waits for the next frame.
                wake(self.window.0 as isize);
                break;
            }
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
        report.frames += 1;
        report.slowest = report.slowest.max(now.elapsed());
        if is_first {
            report.first = Some(report.begun.elapsed());
            let _ = unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
        }
        Ok(())
    }

    /// Takes the deck off the screen and forgets its pictures.
    fn close(&mut self) {
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        if let Some(renderer) = &mut self.renderer {
            renderer.clear(0);
            // The next deck must not begin with the last frame of this one.
            if renderer.draw(&Frame::default(), 1.0).is_err() {
                self.renderer = None;
            }
        }
        if let Some(Deck { report, .. }) = self.deck.take() {
            println!(
                "Switcher closed. First frame after {:.1} ms, {} frames, slowest {:.2} ms.",
                report.first.unwrap_or_default().as_secs_f64() * 1000.0,
                report.frames,
                report.slowest.as_secs_f64() * 1000.0
            );
        }
        self.free_later();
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
