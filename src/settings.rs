//! The settings window. It runs as its own process, so closing it frees all of
//! its memory. Every change goes to the settings file, and the app reads it.

mod view;

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, BeginPaint, ClientToScreen, DIB_RGB_COLORS, EndPaint,
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    PAINTSTRUCT, SetDIBitsToDevice,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::HRAWINPUT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

use crate::config::{Action, Config, ConfigFile};
use crate::foreground;
use crate::gesture::Edge;
use crate::shortcut::Shortcut;
use crate::touchpad::{self, Input, Touchpad};
use crate::{theme, tray};
use view::{HEIGHT, Id, View, WIDTH, slider_share};

/// Starts this window instead of the app.
pub const ARGUMENT: &str = "settings";
const CLASS: PCWSTR = w!("TouchpadSettings");
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);
/// The windows crate has this name only with its controls feature.
const WM_MOUSELEAVE: u32 = 0x02A3;

struct State {
    view: View,
    file: ConfigFile,
    pads: Vec<Touchpad>,
    scale: f32,
    /// The slider that follows the mouse.
    drag: Option<Id>,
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
    let pads = touchpad::connected();
    let size = pads.first().map(|pad| (pad.width(), pad.height()));
    let light = theme::apps_are_light();
    STATE.set(Some(State {
        view: View {
            config,
            selected: Edge::Left,
            pad: size.unwrap_or((117.0, 72.0)),
            touches: Vec::new(),
            hover: None,
            focus: Id::Edge(Edge::Left),
            show_focus: false,
            capturing: None,
            problem: None,
            light,
        },
        file,
        pads,
        scale: 1.0,
        drag: None,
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
            WINDOW_EX_STYLE(0),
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
        follow_theme(window, light);
        fit(window, GetDpiForWindow(window), None)?;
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
    let mut frame = RECT::default();
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).ok()?;
        AdjustWindowRectExForDpi(&mut frame, STYLE, false, WINDOW_EX_STYLE(0), dpi)?;
    }
    let area = info.rcWork;
    let (wide, high) = (area.right - area.left, area.bottom - area.top);
    let (frame_w, frame_h) = (frame.right - frame.left, frame.bottom - frame.top);
    let scale = (dpi as f32 / 96.0)
        .min((wide - frame_w) as f32 / WIDTH)
        .min((high - frame_h) as f32 / HEIGHT);
    with_state(|state| state.scale = scale);
    let w = (WIDTH * scale).round() as i32 + frame_w;
    let h = (HEIGHT * scale).round() as i32 + frame_h;
    let corner = corner.unwrap_or(POINT {
        x: area.left + (wide - w) / 2,
        y: area.top + (high - h) / 2,
    });
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe { SetWindowPos(window, None, corner.x, corner.y, w, h, flags) }
}

/// Gives the title bar the same theme as the rest of the window.
fn follow_theme(window: HWND, light: bool) {
    let dark = BOOL::from(!light);
    let size = size_of::<BOOL>() as u32;
    let value = (&raw const dark).cast();
    let _ = unsafe { DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, value, size) };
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
            let _ = unsafe { InvalidateRect(Some(window), None, false) };
        }
        LRESULT(0)
    };
    match message {
        WM_PAINT => {
            paint(window);
            LRESULT(0)
        }
        // The whole window is painted at once, so clearing it only flickers.
        WM_ERASEBKGND => LRESULT(1),
        WM_INPUT => {
            redraw(with_state(|s| s.on_touch(HRAWINPUT(lparam.0 as _))));
            default()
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
            unsafe { SetCapture(window) };
            let hit = with_state(|s| s.on_press(point())).flatten();
            redraw(Some(true));
            if hit == Some(Id::Apps) {
                let _ = unsafe { ReleaseCapture() };
                choose_apps(window);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // This also sends WM_CAPTURECHANGED, which ends the drag.
            let _ = unsafe { ReleaseCapture() };
            LRESULT(0)
        }
        WM_CAPTURECHANGED => redraw(with_state(|s| {
            let dragged = s.drag.take().is_some();
            if dragged {
                s.save();
            }
            dragged
        })),
        // Alt combinations arrive as system keys.
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = VIRTUAL_KEY(wparam.0 as u16);
            match with_state(|s| s.on_key(key)) {
                Some(Key::Used) => redraw(Some(true)),
                Some(Key::OpenApps) => {
                    choose_apps(window);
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
            follow_theme(window, light);
            redraw(with_state(|s| {
                s.view.light = light;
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

fn paint(window: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let canvas = with_state(|s| s.view.draw(s.scale));
    unsafe {
        let dc = BeginPaint(window, &mut paint);
        if let Some(canvas) = canvas {
            let (w, h) = (canvas.width, canvas.height);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    // Negative means the first row is at the top.
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let pixels = canvas.pixels().as_ptr().cast();
            let (wide, high) = (w as u32, h as u32);
            SetDIBitsToDevice(
                dc,
                0,
                0,
                wide,
                high,
                0,
                0,
                0,
                high,
                pixels,
                &info,
                DIB_RGB_COLORS,
            );
        }
        let _ = EndPaint(window, &paint);
    }
}

fn is_held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0.into()) < 0 }
}

enum Key {
    Used,
    Unused,
    OpenApps,
}

impl State {
    /// Returns whether the window has to be drawn again.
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
        let mut changed = false;
        for report in input.reports() {
            if let Some(contacts) = pad.read(report)
                && contacts != self.view.touches
            {
                self.view.pad = (pad.width(), pad.height());
                self.view.touches = contacts;
                changed = true;
            }
        }
        changed
    }

    /// Returns whether the window has to be drawn again.
    fn on_move(&mut self, point: (f32, f32)) -> bool {
        let (x, y) = (point.0 / self.scale, point.1 / self.scale);
        if let Some(id) = self.drag {
            self.drag_to(id, x);
            return true;
        }
        let hover = self.view.hit(x, y);
        let changed = hover != self.view.hover;
        self.view.hover = hover;
        changed
    }

    fn on_press(&mut self, point: (f32, f32)) -> Option<Id> {
        let (x, y) = (point.0 / self.scale, point.1 / self.scale);
        self.view.show_focus = false;
        self.view.capturing = None;
        let id = self.view.hit(x, y)?;
        self.view.focus = id;
        if matches!(id, Id::Sensitivity | Id::Width) {
            // The file is saved once, when the button goes up.
            self.drag = Some(id);
            self.drag_to(id, x);
        } else {
            self.activate(id);
        }
        Some(id)
    }

    fn drag_to(&mut self, id: Id, x: f32) {
        if let Some(place) = self.view.place(id) {
            self.view.set_slider(id, slider_share(place, x));
        }
    }

    fn on_key(&mut self, key: VIRTUAL_KEY) -> Key {
        if let Some(field) = self.view.capturing {
            self.capture(field, key);
            return Key::Used;
        }
        if is_held(VK_MENU) {
            return Key::Unused;
        }
        let focus = self.view.focus;
        let slider = matches!(focus, Id::Sensitivity | Id::Width);
        match key {
            VK_TAB if self.view.show_focus => {
                self.view.focus = self.view.next_group(is_held(VK_SHIFT));
            }
            // The first press only shows where the focus is.
            VK_TAB => {}
            VK_UP | VK_RIGHT | VK_DOWN | VK_LEFT if slider => {
                let up = matches!(key, VK_UP | VK_RIGHT);
                self.view.step_slider(focus, up);
                self.save();
            }
            VK_UP | VK_RIGHT | VK_DOWN | VK_LEFT => {
                let next = self.view.next_choice(matches!(key, VK_UP | VK_LEFT));
                if next != focus {
                    self.view.focus = next;
                    self.activate(next);
                }
            }
            VK_SPACE | VK_RETURN if focus == Id::Apps => return Key::OpenApps,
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
                return;
            }
            Id::Forward | Id::Back => {
                self.view.capturing = Some(id);
                return;
            }
            Id::Sensitivity | Id::Width | Id::Apps => return,
            Id::Screen(screen) => config.brightness_screen = screen,
            Id::LevelBar => config.level_bar ^= true,
            Id::Startup => config.start_with_windows ^= true,
            Id::Reversed => self.view.edge_mut().reversed ^= true,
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
        let apps = s.view.config.disabled_apps.clone();
        Some((apps, s.view.place(Id::Apps)?, s.scale))
    });
    let Some((mut apps, place, scale)) = found.flatten() else {
        return;
    };
    let mut open = foreground::open_programs();
    open.retain(|name| {
        !name.eq_ignore_ascii_case("touchpad.exe")
            && !apps.iter().any(|app| app.eq_ignore_ascii_case(name))
    });
    let mut corner = POINT {
        x: (place.x * scale) as i32,
        y: ((place.y + place.h) * scale) as i32,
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
    if index < apps.len() {
        apps.remove(index);
    } else {
        apps.push(open.swap_remove(index - apps.len()));
    }
    with_state(|s| {
        s.view.config.disabled_apps = apps;
        s.save();
    });
    let _ = unsafe { InvalidateRect(Some(window), None, false) };
}
