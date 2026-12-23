//! The settings window. It runs as its own process, so closing it frees all of
//! its memory. Every change goes to the settings file, and the app reads it.

mod icons;
mod pad;
#[allow(dead_code)] // The row of programs uses it from the next commit.
mod programs;
mod view;

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    ScreenToClient,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

use crate::config::{Action, App, Config, ConfigFile};
use crate::foreground;
use crate::shortcut::Shortcut;
use crate::touchpad::{self, Input, Touchpad};
use crate::{canvas, theme, tray};
use view::{FONT_FILES, HEIGHT, Id, MARGIN, View, WIDTH};

/// Starts this window instead of the app.
pub const ARGUMENT: &str = "settings";
const CLASS: PCWSTR = w!("TouchpadSettings");
/// The window draws its own frame. These keep Alt+Space and the taskbar working.
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);
const FRAME_TIMER: usize = 1;
/// Windows rounds this to about 16 ms.
const FRAME_MS: u32 = 10;
/// The windows crate has this name only with its controls feature.
const WM_MOUSELEAVE: u32 = 0x02A3;

struct State {
    view: View,
    file: ConfigFile,
    pads: Vec<Touchpad>,
    scale: f32,
    /// When the last frame was drawn, or `None` while nothing moves.
    last_frame: Option<Instant>,
    /// The width before a slider drag began, or `None` when not dragging.
    dragging_from: Option<f64>,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

/// Returns `None` if the state is in use, which happens when Windows delivers
/// a message while another one is handled.
fn with_state<T>(run: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

pub fn run() -> Result<()> {
    if let Ok(open) = unsafe { FindWindowW(CLASS, None) } {
        unsafe {
            let _ = ShowWindow(open, SW_RESTORE);
            let _ = SetForegroundWindow(open);
        }
        return Ok(());
    }
    let mut file = ConfigFile::open()?;
    let Some(config) = load(&mut file)? else {
        return Ok(());
    };
    canvas::add_fonts(&FONT_FILES);
    let pads = touchpad::connected();
    let size = pads.first().map(|pad| (pad.width(), pad.height()));
    let light = theme::apps_are_light();
    STATE.set(Some(State {
        view: View::new(config, size.unwrap_or((117.0, 72.0)), light),
        file,
        pads,
        scale: 1.0,
        last_frame: None,
        dragging_from: None,
    }));

    let window = create_window(light)?;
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
fn load(file: &mut ConfigFile) -> Result<Option<Config>> {
    let mistake = match file.read_if_changed() {
        Some(Ok(config)) => return Ok(Some(config)),
        Some(Err(mistake)) => mistake,
        None => "The file could not be read.".to_string(),
    };
    let text = format!(
        "The settings file has a mistake.\n\n{mistake}\n\nStart over with the default settings? \
         The old file is kept as config.old.toml. Choose No to correct the file in Notepad."
    );
    let answer = unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("touchpad"),
            MB_YESNO | MB_ICONWARNING,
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

fn create_window(light: bool) -> Result<HWND> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: tray::draw_icon(32, light, false).icon(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_APPWINDOW,
            CLASS,
            w!("touchpad settings"),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            None,
            None,
        )?;
        fit(window, GetDpiForWindow(window), None)?;
        render(window);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
        Ok(window)
    }
}

/// Sizes the window for the scaling of its screen, and shrinks it if the screen
/// is too small. Without a corner, the window goes to the middle.
fn fit(window: HWND, dpi: u32, corner: Option<POINT>) -> Result<()> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).ok()?;
    }
    let area = info.rcWork;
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
    let redraw = |changed: Option<bool>| {
        if changed == Some(true) {
            let start = with_state(|s| {
                s.view.changed();
                // Setting a running timer again would put off its next frame.
                let start = s.view.is_resizing() && s.last_frame.is_none();
                if start {
                    s.last_frame = Some(Instant::now());
                }
                start
            });
            render(window);
            if start == Some(true) {
                unsafe { SetTimer(Some(window), FRAME_TIMER, FRAME_MS, None) };
            }
        }
        LRESULT(0)
    };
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
            if with_state(|s| s.on_touch(HRAWINPUT(lparam.0 as _))) == Some(true) {
                unsafe { SetTimer(Some(window), FRAME_TIMER, FRAME_MS, None) };
            }
            default()
        }
        WM_TIMER => {
            if with_state(State::on_frame) != Some(true) {
                let _ = unsafe { KillTimer(Some(window), FRAME_TIMER) };
            }
            render(window);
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
            if hit == Some(Id::Width) {
                unsafe { SetCapture(window) };
            }
            redraw(Some(true));
            if hit == Some(Id::Apps) {
                choose_apps(window);
            } else if hit == Some(Id::Close) {
                let _ = unsafe { DestroyWindow(window) };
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
                Some(Key::OpenApps) => {
                    choose_apps(window);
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
            // The file may have been edited in the meantime.
            redraw(with_state(State::reload));
            default()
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

/// Draws the window. Windows keeps the picture, so this runs only on changes.
fn render(window: HWND) {
    if let Some(canvas) = with_state(|s| s.view.draw(s.scale))
        && let Err(e) = canvas.show_on(window, None)
    {
        eprintln!("The window could not be drawn: {e}");
    }
}

/// Whether Windows is set to show animations.
fn wants_animation() -> bool {
    let mut on = BOOL::from(true);
    let value = (&raw mut on).cast();
    let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(value), flags) };
    on.as_bool()
}

fn is_held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0.into()) < 0 }
}

enum Key {
    Used,
    Unused,
    OpenApps,
    Close,
}

impl State {
    /// Returns whether the animation has to start.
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
            if let Some(contacts) = pad.read(report) {
                self.view.touch((pad.width(), pad.height()), &contacts);
                touched = true;
            }
        }
        touched && self.last_frame.is_none()
    }

    /// Returns whether anything still moves.
    fn on_frame(&mut self) -> bool {
        let now = Instant::now();
        let seconds = self.last_frame.map_or(0.016, |last| {
            now.duration_since(last).as_secs_f32().min(0.05)
        });
        let moving = self.view.step(seconds, wants_animation());
        self.last_frame = moving.then_some(now);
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
        if self.dragging_from.is_some() {
            let width = self.view.width_at(x);
            let edge = self.view.edge_mut();
            let changed = edge.width_mm != width;
            edge.width_mm = width;
            self.view.hover = Some(Id::Width);
            return changed;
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
        if id == Id::Width {
            self.dragging_from = Some(self.view.edge().width_mm);
            self.view.edge_mut().width_mm = self.view.width_at(x);
        } else {
            self.activate(id);
        }
        Some(id)
    }

    fn end_drag(&mut self) -> bool {
        let Some(from) = self.dragging_from.take() else {
            return false;
        };
        self.view.hover = None;
        if self.view.edge().width_mm != from {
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
        if self.dragging_from.is_some() {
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
                if focus == Id::Width && self.view.place(Id::Width).is_some() =>
            {
                let next = self.view.next_width(matches!(key, VK_UP | VK_RIGHT));
                if next != self.view.edge().width_mm {
                    self.view.edge_mut().width_mm = next;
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
            VK_SPACE | VK_RETURN if focus == Id::Apps => return Key::OpenApps,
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
        let edge = self.view.edge_mut();
        if field == Id::Forward {
            edge.forward = Some(shortcut);
        } else {
            edge.back = Some(shortcut);
        }
        self.save();
    }

    /// Does what a click on the control does.
    fn activate(&mut self, id: Id) {
        let config = &mut self.view.config;
        match id {
            Id::Edge(edge) => {
                self.view.selected = edge;
                self.view.general = false;
                return;
            }
            Id::General => {
                self.view.general ^= true;
                return;
            }
            Id::Forward | Id::Back => {
                self.view.capturing = Some(id);
                return;
            }
            Id::Apps | Id::Close | Id::Width => return,
            Id::Screen(screen) => config.brightness_screen = screen,
            Id::LevelBar => config.level_bar ^= true,
            Id::Startup => config.start_with_windows ^= true,
            Id::Direction(reversed) => self.view.edge_mut().reversed = reversed,
            Id::Action(action) => {
                let edge = self.view.edge_mut();
                edge.action = action;
                if action == Action::Shortcuts {
                    // The app refuses this action without both shortcuts.
                    let tab = |modifiers| Shortcut::new(modifiers, VK_TAB);
                    edge.forward = edge.forward.take().or(tab(&[VK_CONTROL]));
                    edge.back = edge.back.take().or(tab(&[VK_CONTROL, VK_SHIFT]));
                }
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
        match self.file.read_if_changed() {
            Some(Ok(config)) => {
                self.view.config = config;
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

/// Opens a menu with the programs where gestures are off and the ones that are
/// open now. Choosing a program switches it.
fn choose_apps(window: HWND) {
    let found = with_state(|s| {
        let off = s.view.config.apps.iter().filter(|app| !app.gestures);
        let apps: Vec<_> = off.map(|app| app.program.clone()).collect();
        Some((apps, s.view.place(Id::Apps)?, s.scale))
    });
    let Some((apps, place, scale)) = found.flatten() else {
        return;
    };
    let mut open: Vec<_> = foreground::open_programs()
        .iter()
        .map(|p| p.name())
        .collect();
    open.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    open.retain(|name| {
        !name.eq_ignore_ascii_case("touchpad.exe")
            && !apps.iter().any(|app| app.eq_ignore_ascii_case(name))
    });
    let mut corner = POINT {
        x: ((place.x + MARGIN) * scale) as i32,
        y: ((place.y + place.h + MARGIN) * scale) as i32,
    };
    // The state is not borrowed here, because the menu runs its own message
    // loop that can call the window again.
    let choice = unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        for (i, app) in apps.iter().chain(&open).enumerate() {
            if i == apps.len() && i > 0 {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            }
            let checked = if i < apps.len() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            // A single & would underline the next letter.
            let text = HSTRING::from(app.replace('&', "&&"));
            let _ = AppendMenuW(menu, MF_STRING | checked, i + 1, &text);
        }
        let _ = ClientToScreen(window, &mut corner);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY;
        let choice = TrackPopupMenu(menu, flags, corner.x, corner.y, None, window, None);
        let _ = DestroyMenu(menu);
        choice.0 as usize
    };
    let Some(index) = choice.checked_sub(1) else {
        return;
    };
    let (name, off) = match apps.get(index) {
        Some(name) => (name.clone(), false),
        None => (open.swap_remove(index - apps.len()), true),
    };
    with_state(|s| {
        let all = &mut s.view.config.apps;
        if !off {
            for app in all
                .iter_mut()
                .filter(|a| a.program.eq_ignore_ascii_case(&name))
            {
                app.gestures = true;
            }
        } else {
            let mut app = App::new(name, None);
            app.gestures = false;
            all.push(app);
        }
        s.save();
        s.view.changed();
    });
    render(window);
}
