//! The settings window. It runs as its own process, so closing it frees all of
//! its memory. Every change goes to the settings file, and the app reads it.

mod icons;
mod pad;
mod programs;
mod view;

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, DeleteObject, MONITOR_DEFAULTTONEAREST, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, PWSTR, Result, w};

use crate::canvas::Canvas;
use crate::config::{Action, App, Config, ConfigFile, EdgeChange, without_numbers};
use crate::shortcut::Shortcut;
use crate::splash::Splash;
use crate::touchpad::{self, Input, Touchpad};
use crate::{display, fonts, foreground, logo, theme, tray};
use view::{HEIGHT, Id, MARGIN, View, WIDTH, display_name, small_icon};

/// Starts this window instead of the app.
pub const ARGUMENT: &str = "settings";
const CLASS: PCWSTR = w!("TouchpadSettings");
/// The window draws its own frame. These keep Alt+Space and the taskbar working.
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);
const FRAME_TIMER: usize = 1;
/// Windows rounds this to about 16 ms.
const FRAME_MS: u32 = 10;
/// After this many frames in a row without memory, the next touch, change or
/// return of the window tries again.
const MOST_FAILURES: u32 = 5;
/// The windows crate has this name only with its controls feature.
const WM_MOUSELEAVE: u32 = 0x02A3;

struct State {
    view: View,
    file: ConfigFile,
    pads: Vec<Touchpad>,
    scale: f32,
    /// When the last frame was drawn, or `None` while the frame timer is off.
    last_frame: Option<Instant>,
    /// Whether the user works in this window.
    active: bool,
    /// Whether the window shows an old picture, because it was hidden or there
    /// was no memory for a new one.
    stale: bool,
    /// How many frames in a row had no memory.
    failures: u32,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

/// Returns `None` if the state is in use, which happens when Windows delivers
/// a message while another one is handled.
fn with_state<T>(run: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

/// Closes `splash` once the window is open, and opens on the same screen.
pub fn run(mut splash: Option<Splash>) -> Result<()> {
    if let Ok(open) = unsafe { FindWindowW(CLASS, None) } {
        unsafe {
            let _ = ShowWindow(open, SW_RESTORE);
            let _ = SetForegroundWindow(open);
        }
        return Ok(());
    }
    let mut file = ConfigFile::open()?;
    let Some(config) = load(&mut file, &mut splash)? else {
        return Ok(());
    };
    fonts::add();
    let pads = touchpad::connected();
    let size = pads.first().map(|pad| (pad.width(), pad.height()));
    let light = theme::apps_are_light();
    let mut view = View::new(config, size.unwrap_or((117.0, 72.0)), light);
    view.load_icons(programs::icon);
    STATE.set(Some(State {
        view,
        file,
        pads,
        scale: 1.0,
        last_frame: None,
        active: false,
        stale: false,
        failures: 0,
    }));

    let corner = splash.as_ref().map(Splash::corner).unwrap_or_default();
    let window = create_window(corner)?;
    // Only now, because Windows would bring another program to the front.
    drop(splash);
    // Without touch input the window still works, but no edge lights up.
    if let Err(e) = touchpad::register(window) {
        eprintln!("Touches cannot be shown: {e}");
    }
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        unsafe {
            // Alt+Space needs this to open the window's own menu.
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message)
        };
    }
    Ok(())
}

/// Returns `None` if the user wants to repair a broken file by hand.
fn load(file: &mut ConfigFile, splash: &mut Option<Splash>) -> Result<Option<Config>> {
    let mistake = match file.read_if_changed() {
        Some(Ok(config)) => return Ok(Some(config)),
        Some(Err(mistake)) => mistake,
        None => "The file could not be read.".to_string(),
    };
    let text = format!(
        "The settings file has a mistake.\n\n{mistake}\n\nStart over with the default settings? \
         The old file is kept as config.old.toml. Choose No to correct the file in Notepad."
    );
    // It would cover the message.
    drop(splash.take());
    let answer = unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("touchpad"),
            MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    if answer == IDYES {
        file.reset()?;
        return Ok(Some(Config::default()));
    }
    let path = HSTRING::from(format!("\"{}\"", file.path().display()));
    unsafe { ShellExecuteW(None, None, w!("notepad.exe"), &path, None, SW_SHOWNORMAL) };
    Ok(None)
}

/// The window goes to the middle of the screen that has `corner`.
fn create_window(corner: POINT) -> Result<HWND> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: logo::icon(32, false).icon(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_APPWINDOW,
            CLASS,
            w!("touchpad settings"),
            STYLE,
            corner.x,
            corner.y,
            0,
            0,
            None,
            None,
            None,
            None,
        )?;
        fit(window, GetDpiForWindow(window), None)?;
        if !paint(window) {
            with_state(|s| s.start_frames(window));
        }
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
        Ok(window)
    }
}

/// Sizes the window for the scaling of its screen, and shrinks it if the screen
/// is too small. Without a corner, the window goes to the middle.
fn fit(window: HWND, dpi: u32, corner: Option<POINT>) -> Result<()> {
    let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
    let area = display::info(monitor)?.rcWork;
    let (wide, high) = (area.right - area.left, area.bottom - area.top);
    let scale = (dpi as f32 / 96.0)
        .min(wide as f32 / WIDTH)
        .min(high as f32 / HEIGHT);
    with_state(|state| {
        state.scale = scale;
        state.view.restyled();
    });
    let size = |length: f32| ((length + 2.0 * MARGIN) * scale).round() as i32;
    let (w, h) = (size(WIDTH), size(HEIGHT));
    let corner = corner.unwrap_or(POINT {
        x: area.left + (wide - w) / 2,
        y: area.top + (high - h) / 2,
    });
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe { SetWindowPos(window, None, corner.x, corner.y, w, h, flags) }
}

extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    let point = || {
        let (x, y) = (lparam.0 as i16, (lparam.0 >> 16) as i16);
        (f32::from(x), f32::from(y))
    };
    let redraw = |changed: Option<bool>| update(window, changed);
    match message {
        // The empty parts of the window move it, like a title bar.
        WM_NCHITTEST => {
            let (x, y) = point();
            let mut at = POINT {
                x: x as i32,
                y: y as i32,
            };
            let _ = unsafe { ScreenToClient(window, &mut at) };
            let part = with_state(|s| s.part_at((at.x as f32, at.y as f32)));
            LRESULT(part.unwrap_or(HTCLIENT) as isize)
        }
        WM_INPUT => {
            with_state(|s| {
                if s.on_touch(HRAWINPUT(lparam.0 as _)) {
                    s.start_frames(window);
                }
            });
            default()
        }
        WM_TIMER => {
            let moving = with_state(State::on_frame);
            let drawn = render(window);
            // Without an answer, the next frame tries again.
            if let Some(moving) = moving {
                with_state(|s| s.end_frame(window, moving, drawn));
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                ..Default::default()
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            redraw(with_state(|s| s.on_move(point())))
        }
        WM_MOUSELEAVE => redraw(with_state(|s| s.view.hover.take().is_some())),
        WM_LBUTTONDOWN => {
            let hit = with_state(|s| s.on_press(point())).flatten();
            if matches!(hit, Some(Id::Width | Id::CornerWidth | Id::HoldTime)) {
                unsafe { SetCapture(window) };
            }
            redraw(Some(true));
            match hit {
                Some(menu @ (Id::More | Id::Add)) => open_menu(window, menu),
                Some(Id::Close) => {
                    let _ = unsafe { DestroyWindow(window) };
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if with_state(|s| s.end_drag()) == Some(true) {
                let _ = unsafe { ReleaseCapture() };
                with_state(|s| s.on_move(point()));
                redraw(Some(true));
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => redraw(with_state(State::end_drag)),
        // Alt combinations arrive as system keys.
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = VIRTUAL_KEY(wparam.0 as u16);
            match with_state(|s| s.on_key(key)) {
                Some(Key::Used) => redraw(Some(true)),
                Some(Key::OpenMenu(menu)) => {
                    open_menu(window, menu);
                    LRESULT(0)
                }
                Some(Key::Close) => {
                    let _ = unsafe { DestroyWindow(window) };
                    LRESULT(0)
                }
                Some(Key::Unused) | None => default(),
            }
        }
        // Windows beeps for every Alt combination except Alt+Space.
        WM_SYSCHAR if wparam.0 != usize::from(VK_SPACE.0) => LRESULT(0),
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            with_state(|s| s.active = active);
            if !active {
                with_state(|s| s.view.restyled());
                default()
            } else {
                // The file may have been edited in the meantime.
                redraw(with_state(|s| s.reload() || s.stale));
                default()
            }
        }
        // The window may have been minimized, hidden or brought back.
        WM_WINDOWPOSCHANGED => {
            let result = default();
            if is_hidden(window) {
                with_state(|s| s.view.restyled());
            } else if with_state(|s| s.stale) == Some(true) {
                redraw(Some(true));
            }
            result
        }
        WM_KILLFOCUS => redraw(with_state(|s| s.view.capturing.take().is_some())),
        WM_SETTINGCHANGE => {
            let light = theme::apps_are_light();
            redraw(with_state(|s| {
                s.view.light = light;
                s.view.restyled();
                true
            }))
        }
        WM_DPICHANGED => {
            let place = unsafe { *(lparam.0 as *const RECT) };
            let corner = POINT {
                x: place.left,
                y: place.top,
            };
            if let Err(e) = fit(window, (wparam.0 & 0xFFFF) as u32, Some(corner)) {
                eprintln!("The window could not be resized: {e}");
            }
            redraw(Some(true))
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => default(),
    }
}

/// Draws the window again after a change, and starts the animation if the pad
/// has to move to new widths.
fn update(window: HWND, changed: Option<bool>) -> LRESULT {
    if changed == Some(true) {
        let stale = with_state(|s| {
            s.view.changed();
            s.stale
        });
        let drawn = render(window);
        with_state(|s| {
            // A movement may have stopped halfway when the picture became old.
            if !drawn || stale == Some(true) || s.view.needs_frames() {
                s.start_frames(window);
            }
        });
    }
    LRESULT(0)
}

/// Draws the window. Windows keeps the picture, so this runs only on changes.
/// Returns false if there was no memory for the picture.
fn render(window: HWND) -> bool {
    if is_hidden(window) {
        with_state(|s| {
            s.stale = true;
            s.view.restyled();
        });
        return true;
    }
    paint(window)
}

fn is_hidden(window: HWND) -> bool {
    unsafe { IsIconic(window).as_bool() || !IsWindowVisible(window).as_bool() }
}

/// Like `render`, also before the window shows up for the first time.
fn paint(window: HWND) -> bool {
    let shown = with_state(|s| {
        let shown = s.view.draw(s.scale).map(|c| c.show_on(window, None));
        s.stale = shown.is_none();
        if s.stale {
            s.view.restyled();
        }
        s.trim();
        shown
    });
    if let Some(Some(Err(e))) = &shown {
        eprintln!("The window could not be drawn: {e}");
    }
    !matches!(shown, Some(None))
}

fn is_held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0.into()) < 0 }
}

enum Key {
    Used,
    Unused,
    /// Opens the menu of this button.
    OpenMenu(Id),
    Close,
}

impl State {
    /// Returns whether the picture changes.
    fn on_touch(&mut self, handle: HRAWINPUT) -> bool {
        let Some(mut input) = Input::read(handle) else {
            return false;
        };
        let known = self.pads.iter().position(|p| p.device == input.device);
        let index = match known {
            Some(index) => index,
            None => {
                let Some(pad) = Touchpad::open(input.device) else {
                    return false;
                };
                self.pads.push(pad);
                self.pads.len() - 1
            }
        };
        let pad = &mut self.pads[index];
        let mut touched = false;
        for report in input.reports() {
            if let Some(touches) = pad.read(report) {
                let size = (pad.width(), pad.height());
                touched |= self.view.touch(size, &touches.fingers);
            }
        }
        touched
    }

    /// Setting a running timer again would put off its next frame, and a
    /// touchpad reports faster than the timer runs.
    fn start_frames(&mut self, window: HWND) {
        if self.last_frame.is_none()
            && unsafe { SetTimer(Some(window), FRAME_TIMER, FRAME_MS, None) } != 0
        {
            self.last_frame = Some(Instant::now());
        }
    }

    /// Stops the timer if nothing moves, or if there is no memory for a while.
    fn end_frame(&mut self, window: HWND, moving: bool, drawn: bool) {
        self.failures = if drawn { 0 } else { self.failures + 1 };
        if (drawn && !moving) || self.failures == MOST_FAILURES {
            self.stop_frames(window);
        }
    }

    fn stop_frames(&mut self, window: HWND) {
        self.failures = 0;
        let _ = unsafe { KillTimer(Some(window), FRAME_TIMER) };
        self.last_frame = None;
        self.trim();
    }

    /// Frees memory once nothing moves and the user works in another window.
    fn trim(&mut self) {
        if !self.active && self.last_frame.is_none() {
            self.view.trim();
        }
    }

    /// Returns whether anything still moves.
    fn on_frame(&mut self) -> bool {
        let now = Instant::now();
        let seconds = self.last_frame.map_or(0.016, |last| {
            now.duration_since(last).as_secs_f32().min(0.05)
        });
        let moving = self.view.step(seconds, theme::wants_animation());
        self.last_frame = Some(now);
        moving
    }

    /// Turns a pixel of the window into a place in the view.
    fn place(&self, point: (f32, f32)) -> (f32, f32) {
        let place = |pixel: f32| pixel / self.scale - MARGIN;
        (place(point.0), place(point.1))
    }

    fn part_at(&self, point: (f32, f32)) -> u32 {
        let (x, y) = self.place(point);
        if !(0.0..WIDTH).contains(&x) || !(0.0..HEIGHT).contains(&y) {
            HTNOWHERE
        } else if self.view.hit(x, y).is_some() {
            HTCLIENT
        } else {
            HTCAPTION
        }
    }

    /// Returns whether the window has to be drawn again.
    fn on_move(&mut self, point: (f32, f32)) -> bool {
        let (x, y) = self.place(point);
        if self.view.is_dragging() {
            self.view.hover = Some(self.view.focus);
            return self.view.drag_to(x);
        }
        let hover = self.view.hit(x, y);
        let changed = hover != self.view.hover;
        self.view.hover = hover;
        changed
    }

    fn on_press(&mut self, point: (f32, f32)) -> Option<Id> {
        let (x, y) = self.place(point);
        self.view.show_focus = false;
        self.view.capturing = None;
        let id = self.view.hit(x, y)?;
        self.view.focus = id;
        if matches!(id, Id::Width | Id::CornerWidth | Id::HoldTime) {
            self.view.begin_drag(x);
        } else {
            self.activate(id);
        }
        Some(id)
    }

    fn end_drag(&mut self) -> bool {
        let Some(moved) = self.view.end_drag() else {
            return false;
        };
        self.view.hover = None;
        if moved {
            self.save();
        }
        true
    }

    fn on_key(&mut self, key: VIRTUAL_KEY) -> Key {
        if let Some(field) = self.view.capturing {
            self.capture(field, key);
            return Key::Used;
        }
        if is_held(VK_MENU) {
            return Key::Unused;
        }
        // Keys could select another edge, and the drag would change that one.
        if self.view.is_dragging() {
            return Key::Used;
        }
        let focus = self.view.focus;
        match key {
            VK_TAB if self.view.show_focus => {
                self.view.focus = self.view.next_group(is_held(VK_SHIFT));
            }
            // The first press only shows where the focus is.
            VK_TAB => {}
            VK_UP | VK_RIGHT | VK_DOWN | VK_LEFT
                if matches!(focus, Id::Width | Id::CornerWidth | Id::HoldTime)
                    && self.view.place(focus).is_some() =>
            {
                if self.view.step_slider(matches!(key, VK_UP | VK_RIGHT)) {
                    self.save();
                }
            }
            VK_UP | VK_RIGHT | VK_DOWN | VK_LEFT => {
                let back = matches!(key, VK_UP | VK_LEFT);
                let row = matches!(key, VK_UP | VK_DOWN);
                let next = self.view.next_choice(back, row);
                if next != focus {
                    self.view.focus = next;
                    self.activate(next);
                }
            }
            VK_SPACE | VK_RETURN if matches!(focus, Id::More | Id::Add) => {
                return Key::OpenMenu(focus);
            }
            VK_SPACE | VK_RETURN if focus == Id::Close => return Key::Close,
            VK_SPACE | VK_RETURN => self.activate(focus),
            _ => return Key::Unused,
        }
        self.view.show_focus = true;
        Key::Used
    }

    /// Takes the key as the new shortcut. Esc alone keeps the old one.
    fn capture(&mut self, field: Id, key: VIRTUAL_KEY) {
        let modifier_keys = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_CAPITAL];
        if modifier_keys.contains(&key) {
            return;
        }
        let mut modifiers = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN].to_vec();
        modifiers.retain(|&m| is_held(m) || (m == VK_LWIN && is_held(VK_RWIN)));
        if key == VK_ESCAPE && modifiers.is_empty() {
            self.view.capturing = None;
            return;
        }
        let Some(shortcut) = Shortcut::new(&modifiers, key) else {
            self.view.problem = Some("That key cannot be used in a shortcut.".into());
            return;
        };
        self.view.capturing = None;
        self.view.record(field, shortcut);
        self.save();
    }

    /// Does what a click on the control does.
    fn activate(&mut self, id: Id) {
        let view = &mut self.view;
        match id {
            Id::App(app) => {
                view.select(app);
                return;
            }
            Id::Spot(spot) => {
                view.select_spot(spot);
                return;
            }
            Id::Page(page) => {
                view.open_page(page);
                return;
            }
            Id::General => {
                view.general ^= true;
                return;
            }
            Id::Forward | Id::Back | Id::TapKeys => {
                view.capturing = Some(id);
                return;
            }
            Id::More | Id::Add | Id::Close | Id::Width => return,
            Id::Undo => {
                view.undo();
                // The button is gone now.
                view.focus = Id::Gestures;
            }
            Id::Gestures => {
                let app = view.app.and_then(|i| view.config.apps.get_mut(i));
                if let Some(app) = app {
                    app.gestures ^= true;
                }
            }
            Id::Screen(screen) => view.config.brightness_screen = screen,
            Id::LevelBar => view.config.level_bar ^= true,
            Id::Startup => view.config.start_with_windows ^= true,
            Id::Updates => view.config.check_for_updates ^= true,
            Id::Direction(reversed) => view.set(EdgeChange {
                reversed: Some(reversed),
                ..Default::default()
            }),
            Id::DoubleTapCorners => view.change_corner(None),
            Id::CornerWidth | Id::HoldTime => return,
            Id::Gesture(gesture) => {
                view.gesture = gesture;
                return;
            }
            Id::Tap(tile) => view.choose_tap(tile),
            Id::Action(action) => {
                let now = view.edge();
                let mut change = EdgeChange {
                    action: Some(action),
                    ..Default::default()
                };
                if action == Action::Shortcuts {
                    // The app refuses this action without both shortcuts. The
                    // ones of the normal setup are used if there are any.
                    let tab = |modifiers| Shortcut::new(modifiers, VK_TAB);
                    if now.forward.is_none() {
                        change.forward = tab(&[VK_CONTROL]);
                    }
                    if now.back.is_none() {
                        change.back = tab(&[VK_CONTROL, VK_SHIFT]);
                    }
                }
                view.set(change);
            }
        }
        self.save();
    }

    fn save(&mut self) {
        self.view.problem = match self.file.save(&self.view.config) {
            Ok(()) => {
                tray::settings_changed();
                None
            }
            Err(e) => Some(format!("The settings were not saved: {e}")),
        };
    }

    /// Returns whether the window has to be drawn again.
    fn reload(&mut self) -> bool {
        // The drag would change the wrong settings. The file is read after it.
        if self.view.is_dragging() {
            return false;
        }
        match self.file.read_if_changed() {
            Some(Ok(config)) => {
                self.view.replace(config);
                self.view.load_icons(programs::icon);
                self.view.problem = None;
            }
            Some(Err(_)) => {
                self.view.problem = Some("The settings file was edited and has a mistake.".into());
            }
            None => return false,
        }
        true
    }
}

/// What a line of a menu does.
enum Choice {
    /// Selects a program that left the row.
    Select(usize),
    /// Adds a program that is open, with the file of its icon.
    Add(Box<App>, PathBuf),
    /// Removes the selected program.
    Remove,
}

/// A line of a menu.
enum Line {
    Separator,
    Item {
        text: String,
        icon: Option<Canvas>,
        enabled: bool,
    },
}

impl Line {
    fn item(text: String, icon: Option<Canvas>) -> Self {
        Line::Item {
            text,
            icon,
            enabled: true,
        }
    }
}

/// Opens the menu of the `More` or `Add` button under it, and does what the
/// chosen line says.
fn open_menu(window: HWND, button: Id) {
    let found = with_state(|s| Some((s.view.place(button)?, s.scale)));
    let Some((place, scale)) = found.flatten() else {
        return;
    };
    // Windows draws the icons of a menu in the size of their bitmaps.
    let size = (16.0 * scale).round() as i32;
    let lines = if button == Id::More {
        more_lines(size)
    } else {
        add_lines(size)
    };
    let corner = POINT {
        x: ((place.x + MARGIN) * scale) as i32,
        y: ((place.y + place.h + MARGIN) * scale) as i32,
    };
    // The state is not borrowed here, because the menu runs its own message
    // loop that can call the window again.
    let Some(line) = show_menu(window, corner, &lines) else {
        return;
    };
    match lines.into_iter().nth(line).and_then(|(_, choice)| choice) {
        Some(Choice::Select(i)) => {
            with_state(|s| s.view.select(Some(i)));
        }
        Some(Choice::Add(app, path)) => {
            programs::keep_icon(&app, &path);
            with_state(|s| {
                s.view.add_app(*app);
                s.view.load_icons(programs::icon);
                s.save();
            });
        }
        Some(Choice::Remove) => {
            let gone = with_state(|s| {
                let gone = s.view.remove_app();
                if gone.is_some() {
                    s.save();
                }
                gone
            });
            if let Some(app) = gone.flatten() {
                programs::forget_icon(&app);
            }
        }
        None => return,
    }
    update(window, Some(true));
}

type Lines = Vec<(Line, Option<Choice>)>;

/// The programs that left the row.
fn more_lines(size: i32) -> Lines {
    let lines = with_state(|s| {
        let found = s.view.left_out().into_iter();
        let found = found.filter_map(|i| Some((i, s.view.menu_entry(i, size)?)));
        let lines =
            found.map(|(i, (name, icon))| (Line::item(name, Some(icon)), Some(Choice::Select(i))));
        lines.collect()
    });
    lines.unwrap_or_default()
}

/// The programs that are open and have no entry, and a line to remove the
/// selected program.
fn add_lines(size: i32) -> Lines {
    // The state is not borrowed below, because the list of open programs asks
    // this window for its title too.
    let state = with_state(|s| (s.view.config.clone(), s.view.selected_name()));
    let Some((config, selected)) = state else {
        return Vec::new();
    };
    let mut lines = Lines::new();
    for program in foreground::open_programs() {
        let (file, product) = (program.name(), program.product());
        if file.eq_ignore_ascii_case("touchpad.exe") || config.has_entry(&file, product.as_deref())
        {
            continue;
        }
        let mut app = App::new(file, product);
        app.name = program.description().map(|name| without_numbers(&name));
        let name = display_name(&app);
        let icon = small_icon(programs::extract(&program.path).as_ref(), &name, size);
        let choice = Choice::Add(Box::new(app), program.path);
        lines.push((Line::item(name, Some(icon)), Some(choice)));
    }
    if lines.is_empty() {
        let none = Line::Item {
            text: "No other programs are open".to_string(),
            icon: None,
            enabled: false,
        };
        lines.push((none, None));
    }
    if let Some(name) = selected {
        lines.push((Line::Separator, None));
        lines.push((
            Line::item(format!("Remove {name}"), None),
            Some(Choice::Remove),
        ));
    }
    lines
}

/// Shows the lines and returns the index of the chosen one.
fn show_menu(window: HWND, mut corner: POINT, lines: &Lines) -> Option<usize> {
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    let mut bitmaps = Vec::new();
    for (i, (line, _)) in lines.iter().enumerate() {
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            ..Default::default()
        };
        // The text must stay alive until the line is inserted.
        let mut text: Vec<u16>;
        match line {
            Line::Separator => {
                info.fMask = MIIM_FTYPE;
                info.fType = MFT_SEPARATOR;
            }
            Line::Item {
                text: label,
                icon,
                enabled,
            } => {
                // A single & would underline the next letter.
                text = label.replace('&', "&&").encode_utf16().chain([0]).collect();
                info.fMask = MIIM_ID | MIIM_STRING | MIIM_STATE;
                info.wID = i as u32 + 1;
                info.dwTypeData = PWSTR(text.as_mut_ptr());
                info.fState = if *enabled { MFS_ENABLED } else { MFS_DISABLED };
                if let Some(bitmap) = icon.as_ref().and_then(|icon| icon.bitmap().ok()) {
                    info.fMask |= MIIM_BITMAP;
                    info.hbmpItem = bitmap;
                    bitmaps.push(bitmap);
                }
            }
        }
        let _ = unsafe { InsertMenuItemW(menu, i as u32, true, &info) };
    }
    let choice = unsafe {
        let _ = ClientToScreen(window, &mut corner);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY;
        let choice = TrackPopupMenu(menu, flags, corner.x, corner.y, None, window, None);
        let _ = DestroyMenu(menu);
        for bitmap in bitmaps {
            let _ = DeleteObject(bitmap.into());
        }
        choice.0 as usize
    };
    choice.checked_sub(1)
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;
    use std::time::Duration;

    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };

    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDIBits, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};

    use super::*;
    use crate::canvas::bitmap_info;
    use crate::gesture::Contact;

    /// Stands for a `WM_INPUT` with the report that has the number in `wparam`.
    const WM_REPORT: u32 = WM_APP + 1;
    /// How often a touchpad reports, taken from a recording of a real one.
    const REPORT: Duration = Duration::from_micros(7200);
    /// What the fingers do, and for how many reports.
    const PHASES: [(&str, usize); 7] = [
        ("one finger moves", 350),
        ("moves and rests in turn", 420),
        ("one finger rests", 140),
        ("moves over the buttons", 280),
        ("three fingers move", 350),
        ("slides on an edge", 210),
        ("lifted", 140),
    ];

    static BEGIN: OnceLock<Instant> = OnceLock::new();
    /// How many times slower than this computer the window runs.
    static SLOWER: OnceLock<u32> = OnceLock::new();

    #[derive(Default)]
    struct Phase {
        /// When each frame was on its way to the screen.
        frames: Vec<Instant>,
        /// How long the window was busy with each frame, and with each redraw
        /// for a button.
        work: Vec<Duration>,
        /// From each new place of a finger to the end of the frame that used it.
        delays: Vec<Duration>,
    }

    #[derive(Default)]
    struct Replay {
        phases: [Phase; PHASES.len()],
        now: usize,
        /// The reports that no frame has shown yet.
        waiting: Vec<usize>,
    }

    thread_local!(static REPLAY: RefCell<Replay> = RefCell::default());

    /// The phase of a report, and its number in that phase.
    fn phase_of(mut report: usize) -> (usize, usize) {
        for (i, (_, count)) in PHASES.iter().enumerate() {
            if report < *count {
                return (i, report);
            }
            report -= count;
        }
        (PHASES.len() - 1, report)
    }

    fn fingers(report: usize) -> Vec<Contact> {
        let (phase, i) = phase_of(report);
        let on_circle = |id: u32, step: usize| {
            let (sin, cos) = (step as f64 * 0.045 + f64::from(id) * 2.1).sin_cos();
            Contact {
                id,
                x: 58.0 + 26.0 * cos,
                y: 36.0 + 14.0 * sin,
            }
        };
        match phase {
            0 => vec![on_circle(0, i)],
            // Moves for 30 reports and then rests for 40.
            1 => vec![on_circle(0, i / 70 * 30 + (i % 70).min(30))],
            2 => vec![on_circle(0, 0)],
            3 => vec![on_circle(0, i)],
            4 => (0..3).map(|id| on_circle(id, i)).collect(),
            5 => vec![Contact {
                id: 0,
                x: 4.0,
                y: 36.0 + 22.0 * (i as f64 * 0.045).sin(),
            }],
            _ => Vec::new(),
        }
    }

    fn state() -> State {
        // Tests run at the same time, so each one has its own file.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let file = format!("touchpad-test-{}-{count}.toml", std::process::id());
        State {
            view: View::new(Config::default(), (117.0, 72.0), false),
            file: ConfigFile::at(std::env::temp_dir().join(file)).unwrap(),
            pads: Vec::new(),
            scale: 1.0,
            last_frame: None,
            // The test window does not take the focus, but it measures a window
            // that has it.
            active: true,
            stale: false,
            failures: 0,
        }
    }

    #[test]
    fn a_timer_that_did_not_start_is_tried_again() {
        let mut state = state();
        // Windows refuses a timer for a window that does not exist.
        state.start_frames(HWND(1 as _));
        assert!(state.last_frame.is_none());
        std::fs::remove_file(state.file.path()).unwrap();
    }

    #[test]
    fn frames_without_memory_stop_after_a_few() {
        let mut state = state();
        let name = w!("touchpad test");
        let style = WINDOW_EX_STYLE(0);
        // This kind of window never shows on a screen.
        let parent = Some(HWND_MESSAGE);
        let window = unsafe {
            CreateWindowExW(
                style,
                w!("STATIC"),
                name,
                WS_POPUP,
                0,
                0,
                0,
                0,
                parent,
                None,
                None,
                None,
            )
        };
        let window = window.unwrap();
        // The second round shows that a touch or a change starts again.
        for _ in 0..2 {
            state.start_frames(window);
            for _ in 1..MOST_FAILURES {
                state.end_frame(window, false, false);
                assert!(state.last_frame.is_some());
            }
            state.end_frame(window, false, false);
            assert!(state.last_frame.is_none());
        }
        // A picture in between starts the count over.
        state.start_frames(window);
        for drawn in [false, false, false, false, true, false] {
            state.end_frame(window, true, drawn);
        }
        assert!(state.last_frame.is_some());
        state.end_frame(window, false, true);
        assert!(state.last_frame.is_none());
        unsafe { DestroyWindow(window) }.unwrap();
        std::fs::remove_file(state.file.path()).unwrap();
    }

    /// Takes as much longer as a slower processor would need.
    fn stretched<T>(run: impl FnOnce() -> T) -> T {
        let begin = Instant::now();
        let result = run();
        let whole = begin.elapsed() * *SLOWER.get().unwrap();
        while begin.elapsed() < whole {
            std::hint::spin_loop();
        }
        result
    }

    extern "system" fn on_replay(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_REPORT {
            let report = wparam.0;
            REPLAY.with_borrow_mut(|r| {
                r.now = phase_of(report).0;
                if report == 0 || fingers(report) != fingers(report - 1) {
                    r.waiting.push(report);
                }
            });
            with_state(|s| {
                if s.view.touch((117.0, 72.0), &fingers(report)) {
                    s.start_frames(window);
                }
            });
            // The finger also moves the cursor, which reaches a button now and then.
            if let (3, i) = phase_of(report)
                && i % 20 == 0
            {
                let target = (i % 40 == 0).then_some(Id::General);
                let begin = Instant::now();
                stretched(|| {
                    with_state(|s| s.view.hover = target);
                    update(window, Some(true))
                });
                REPLAY.with_borrow_mut(|r| r.phases[r.now].work.push(begin.elapsed()));
            }
            return LRESULT(0);
        }
        let begin = Instant::now();
        let result = stretched(|| on_message(window, message, wparam, lparam));
        if message == WM_TIMER {
            let end = Instant::now();
            REPLAY.with_borrow_mut(|r| {
                for report in std::mem::take(&mut r.waiting) {
                    let made = *BEGIN.get().unwrap() + REPORT * report as u32;
                    r.phases[phase_of(report).0].delays.push(end - made);
                }
                let phase = &mut r.phases[r.now];
                phase.frames.push(end);
                phase.work.push(end - begin);
            });
        }
        result
    }

    /// Opens the real window at `TOUCHPAD_AT` without taking the focus.
    fn open_window() -> HWND {
        let at = std::env::var("TOUCHPAD_AT").expect("TOUCHPAD_AT says where the window opens");
        let (x, y) = at.split_once(',').unwrap();
        let (x, y) = (x.parse().unwrap(), y.parse().unwrap());
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        fonts::add();
        STATE.set(Some(state()));
        let window = unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_replay),
                lpszClassName: w!("TouchpadReplay"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
            let (class, name) = (class.lpszClassName, w!("touchpad replay"));
            CreateWindowExW(
                style, class, name, STYLE, x, y, 0, 0, None, None, None, None,
            )
            .unwrap()
        };
        fit(window, unsafe { GetDpiForWindow(window) }, None).unwrap();
        paint(window);
        let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
        window
    }

    fn pump(time: Duration) {
        let begin = Instant::now();
        let mut message = MSG::default();
        while begin.elapsed() < time {
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&message) };
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// What Windows shows of the window.
    fn picture(window: HWND) -> Vec<u32> {
        let mut area = RECT::default();
        unsafe { GetWindowRect(window, &mut area) }.unwrap();
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let canvas = Canvas::new(w, h);
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = canvas.bitmap().unwrap();
            let before = SelectObject(dc, bitmap.into());
            // The content of a layered window needs PW_RENDERFULLCONTENT.
            assert!(PrintWindow(window, dc, PRINT_WINDOW_FLAGS(2)).as_bool());
            let mut pixels = vec![0u32; (w * h) as usize];
            let mut info = bitmap_info(w, h);
            let memory = Some(pixels.as_mut_ptr().cast());
            GetDIBits(dc, bitmap, 0, h as u32, memory, &mut info, DIB_RGB_COLORS);
            SelectObject(dc, before);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            pixels
        }
    }

    /// Checks the bitmaps and the picture while the user works in another window.
    /// Run it with `TOUCHPAD_AT` like `dots_follow_the_fingers`.
    #[test]
    #[ignore = "opens a window for some seconds"]
    fn the_background_keeps_one_bitmap_and_hiding_keeps_the_picture() {
        SLOWER.set(1).unwrap();
        let window = open_window();
        let touch = |places: &[(f64, f64)]| {
            let places = places.iter().map(|&(x, y)| Contact { id: 0, x, y });
            let places: Vec<_> = places.collect();
            with_state(|s| {
                if s.view.touch((117.0, 72.0), &places) {
                    s.start_frames(window);
                }
            });
            pump(Duration::from_millis(1500));
            assert!(with_state(|s| s.last_frame.is_none()).unwrap());
        };
        let activate = |on: usize| {
            on_message(window, WM_ACTIVATE, WPARAM(on), LPARAM(0));
        };
        let kept = || {
            let bitmaps = with_state(|s| s.view.kept()).unwrap();
            let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
            let size = size_of_val(&memory) as u32;
            let counters = (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>();
            unsafe { GetProcessMemoryInfo(GetCurrentProcess(), counters, size) }.unwrap();
            println!(
                "{bitmaps} bitmaps, {:.1} MB in use, {:.1} MB committed",
                memory.WorkingSetSize as f64 / 1e6,
                memory.PrivateUsage as f64 / 1e6
            );
            bitmaps
        };
        let (here, there) = ([(58.0, 36.0)], [(80.0, 30.0)]);
        touch(&here);
        println!("active, settled:");
        assert_eq!(kept(), 3);
        activate(0);
        println!("inactive:");
        assert_eq!(kept(), 0);
        touch(&there);
        println!("inactive after a touch:");
        assert_eq!(kept(), 1);
        let risen = picture(window);
        touch(&[]);
        let flat = picture(window);
        assert!(risen != flat);

        for (hide, show) in [
            (SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE),
            (SW_HIDE, SW_SHOWNA),
        ] {
            let _ = unsafe { ShowWindow(window, hide) };
            assert!(is_hidden(window));
            pump(Duration::from_millis(300));
            println!("minimized or hidden before a touch:");
            assert_eq!(kept(), 0);
            touch(&there);
            println!("minimized or hidden after a touch:");
            assert_eq!(kept(), 0);
            let _ = unsafe { ShowWindow(window, show) };
            pump(Duration::from_millis(300));
            assert!(picture(window) == risen, "the picture is old");
            touch(&[]);
            assert!(picture(window) == flat);
            assert_eq!(kept(), 1);
        }

        // Windows refuses bitmaps without a size, like ones it has no memory for.
        let scale = with_state(|s| s.scale).unwrap();
        let frames = || REPLAY.with_borrow(|r| r.phases[0].frames.len());
        let fail = |places: &[(f64, f64)]| {
            with_state(|s| {
                s.scale = 0.0;
                s.view.restyled();
            });
            let before = frames();
            touch(places);
            println!("without memory: {} frames", frames() - before);
            assert_eq!(frames() - before, MOST_FAILURES as usize);
            assert_eq!(with_state(|s| (s.view.kept(), s.stale)), Some((0, true)));
            with_state(|s| s.scale = scale);
        };
        fail(&there);
        touch(&here);
        touch(&there);
        assert!(picture(window) == risen, "a touch does not recover");
        // The finger lifts without memory, so the dots stop halfway.
        fail(&[]);
        update(window, Some(true));
        pump(Duration::from_millis(1500));
        assert!(picture(window) == flat, "a change does not recover");
        fail(&there);
        let _ = unsafe { ShowWindow(window, SW_SHOWMINNOACTIVE) };
        let _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
        pump(Duration::from_millis(1500));
        assert!(picture(window) == risen, "a restore does not recover");
        fail(&[]);
        activate(1);
        pump(Duration::from_millis(1500));
        assert!(picture(window) == flat, "the focus does not recover");
        let _ = unsafe { DestroyWindow(window) };
        with_state(|s| std::fs::remove_file(s.file.path()).unwrap());
    }

    /// Replays made-up touches in the real window and prints how far the dots
    /// are behind. `TOUCHPAD_AT` is a point of the screen for the window, such as
    /// `3000,100`. The window does not take the focus. `TOUCHPAD_SLOWER=5` stretches
    /// all work of the window to five times its length, like a slower processor.
    /// Run it with
    /// `cargo test --release dots_follow -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens a window for some seconds"]
    fn dots_follow_the_fingers() {
        let slower = std::env::var("TOUCHPAD_SLOWER").map_or(1, |s| s.parse().unwrap());
        SLOWER.set(slower).unwrap();
        let window = open_window();
        let handle = window.0 as usize;
        let count: usize = PHASES.iter().map(|(_, count)| count).sum();
        let fed = thread::spawn(move || {
            let window = Some(HWND(handle as _));
            let begin = *BEGIN.get_or_init(|| Instant::now() + Duration::from_millis(200));
            for report in 0..count {
                let due = begin + REPORT * report as u32;
                thread::sleep(due.saturating_duration_since(Instant::now()));
                unsafe { PostMessageW(window, WM_REPORT, WPARAM(report), LPARAM(0)) }.unwrap();
            }
            unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
        });
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            unsafe { DispatchMessageW(&message) };
        }
        fed.join().unwrap();
        with_state(|s| std::fs::remove_file(s.file.path()).unwrap());

        let scale = with_state(|s| s.scale).unwrap();
        println!("scale {scale}, {slower} times slower, times in ms: median / 95% / slowest");
        REPLAY.with_borrow_mut(|r| {
            for ((name, count), phase) in PHASES.iter().zip(&mut r.phases) {
                let gaps = phase.frames.windows(2).map(|f| f[1] - f[0]).collect();
                let busy = phase.work.iter().sum::<Duration>().as_secs_f64();
                println!(
                    "{name:24} frames {:4}  work {}  gap {}  delay {}  busy {:3.0}%",
                    phase.frames.len(),
                    spread(std::mem::take(&mut phase.work)),
                    spread(gaps),
                    spread(std::mem::take(&mut phase.delays)),
                    busy / (REPORT * *count as u32).as_secs_f64() * 100.0
                );
            }
        });
        let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = size_of_val(&memory) as u32;
        let counters = (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>();
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), counters, size) }.unwrap();
        println!(
            "memory: most in use {:.1} MB, most committed {:.1} MB, page faults {}",
            memory.PeakWorkingSetSize as f64 / 1e6,
            memory.PeakPagefileUsage as f64 / 1e6,
            memory.PageFaultCount
        );
    }

    fn spread(mut times: Vec<Duration>) -> String {
        times.sort();
        let at = |share: f64| {
            let time = times.get((times.len().max(1) - 1) * (share * 100.0) as usize / 100);
            time.map_or(0.0, |t| t.as_secs_f64() * 1000.0)
        };
        format!("{:5.1} /{:5.1} /{:5.1}", at(0.5), at(0.95), at(1.0))
    }
}
