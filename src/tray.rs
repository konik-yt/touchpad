//! The tray icon and its menu. They run on their own thread, because an open
//! menu holds up every message on its thread.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFY_ICON_MESSAGE, NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::canvas::{Canvas, Rect};

const ICON_ID: u32 = 1;
/// Mouse events on the icon.
const WM_ICON: u32 = WM_APP;
const WM_NOTIFY_USER: u32 = WM_APP + 1;

const SETTINGS: usize = 1;
const PAUSE: usize = 2;
const QUIT: usize = 3;

struct Shared {
    paused: AtomicBool,
    /// Text waiting to appear as a notification.
    notice: Mutex<String>,
}

pub struct Tray {
    window: Option<isize>,
    shared: Arc<Shared>,
}

impl Tray {
    /// `quit` runs on the tray's thread when the user chooses Quit.
    pub fn spawn(settings: Option<PathBuf>, quit: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            paused: AtomicBool::new(false),
            notice: Mutex::new(String::new()),
        });
        let tray_shared = shared.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            STATE.set(Some(State {
                shared: tray_shared,
                settings,
                quit: Box::new(quit),
                icon: HICON::default(),
                taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            }));
            match create_window() {
                Ok(window) => sender.send(window.0 as isize).unwrap(),
                Err(e) => {
                    eprintln!("The tray icon is not available: {e}");
                    return;
                }
            }
            let mut message = MSG::default();
            while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                unsafe { DispatchMessageW(&message) };
            }
        });
        Self {
            window: receiver.recv().ok(),
            shared,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    /// Shows a warning, for example about a mistake in the settings file.
    pub fn notify(&self, text: &str) {
        eprintln!("{text}");
        *self.shared.notice.lock().unwrap() = text.to_string();
        if let Some(window) = self.window {
            let window = HWND(window as _);
            let _ = unsafe { PostMessageW(Some(window), WM_NOTIFY_USER, WPARAM(0), LPARAM(0)) };
        }
    }
}

struct State {
    shared: Arc<Shared>,
    settings: Option<PathBuf>,
    quit: Box<dyn Fn()>,
    icon: HICON,
    /// Explorer broadcasts this message after it restarts.
    taskbar_created: u32,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

/// Returns `None` if the state is in use. Windows can deliver a message from
/// another program while this thread waits for the taskbar to answer.
fn with_state<T>(run: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|state| state.try_borrow_mut().ok()?.as_mut().map(run))
}

fn create_window() -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        lpszClassName: w!("TouchpadTray"),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&class);
        // Hidden, but not message-only, because those miss broadcasts.
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("touchpad"),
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
        with_state(|state| state.update_icon(window, NIM_ADD));
        Ok(window)
    }
}

extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ICON => {
            if matches!(lparam.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) {
                // The state is not borrowed here, because the menu runs its
                // own message loop that can call this function again.
                let paused = with_state(|s| s.shared.paused.load(Ordering::Relaxed));
                let choice = open_menu(window, paused == Some(true));
                with_state(|state| state.run(window, choice));
            }
        }
        WM_NOTIFY_USER => {
            with_state(|state| state.show_notice(window));
        }
        // Windows sends this when the user switches between light and dark.
        WM_SETTINGCHANGE => {
            with_state(|state| state.update_icon(window, NIM_MODIFY));
        }
        _ => {
            let created = with_state(|s| s.taskbar_created == message) == Some(true);
            if created {
                with_state(|state| state.update_icon(window, NIM_ADD));
            }
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
    }
    LRESULT(0)
}

/// Returns the chosen item, or 0 if the user closed the menu.
fn open_menu(window: HWND, paused: bool) -> usize {
    let checked = if paused { MF_CHECKED } else { MF_UNCHECKED };
    let mut cursor = POINT::default();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        let _ = AppendMenuW(menu, MF_STRING, SETTINGS, w!("Settings"));
        let _ = AppendMenuW(menu, MF_STRING | checked, PAUSE, w!("Pause"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Quit"));
        let _ = GetCursorPos(&mut cursor);
        // Without this the menu stays open when the user clicks elsewhere.
        let _ = SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
        let choice = TrackPopupMenu(menu, flags, cursor.x, cursor.y, None, window, None);
        let _ = DestroyMenu(menu);
        choice.0 as usize
    }
}

impl State {
    fn run(&mut self, window: HWND, choice: usize) {
        match choice {
            SETTINGS => self.open_settings(),
            PAUSE => {
                self.shared.paused.fetch_xor(true, Ordering::Relaxed);
                self.update_icon(window, NIM_MODIFY);
            }
            QUIT => {
                let data = self.data(window);
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
                (self.quit)();
            }
            _ => {}
        }
    }

    /// Opens the settings file in Notepad until there is a settings window.
    fn open_settings(&self) {
        let Some(path) = &self.settings else {
            return;
        };
        let argument = HSTRING::from(format!("\"{}\"", path.display()));
        unsafe {
            ShellExecuteW(
                None,
                None,
                w!("notepad.exe"),
                &argument,
                None,
                SW_SHOWNORMAL,
            )
        };
    }

    fn data(&self, window: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn update_icon(&mut self, window: HWND, change: NOTIFY_ICON_MESSAGE) {
        let paused = self.shared.paused.load(Ordering::Relaxed);
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let icon = draw_icon(size, taskbar_is_light(), paused).icon();
        let mut data = self.data(window);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_ICON;
        data.hIcon = icon;
        let tip = if paused {
            "touchpad (paused)"
        } else {
            "touchpad"
        };
        copy_text(tip, &mut data.szTip);
        unsafe {
            let _ = Shell_NotifyIconW(change, &data);
            let previous = std::mem::replace(&mut self.icon, icon);
            if !previous.is_invalid() {
                let _ = DestroyIcon(previous);
            }
        }
    }

    fn show_notice(&self, window: HWND) {
        let mut data = self.data(window);
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        copy_text("touchpad", &mut data.szInfoTitle);
        copy_text(&self.shared.notice.lock().unwrap(), &mut data.szInfo);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }
}

/// Copies as much as fits and leaves room for the final zero.
fn copy_text(text: &str, target: &mut [u16]) {
    let room = target.len() - 1;
    for (slot, unit) in target[..room].iter_mut().zip(text.encode_utf16()) {
        *slot = unit;
    }
}

fn taskbar_is_light() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let path: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && value == 1
}

/// A touchpad outline with a bold bar on each active edge.
fn draw_icon(size: i32, light: bool, paused: bool) -> Canvas {
    let mut canvas = Canvas::new(size, size);
    let unit = size as f32 / 16.0;
    let rect = |x: f32, y: f32, w: f32, h: f32| Rect {
        x: x * unit,
        y: y * unit,
        w: w * unit,
        h: h * unit,
    };
    let color = if light { 0x00_00_00_00 } else { 0x00_FF_FF_FF };
    let (outline, edges) = if paused {
        (0x40_00_00_00 | color, 0x70_00_00_00 | color)
    } else {
        (0x90_00_00_00 | color, 0xFF_00_00_00 | color)
    };
    canvas.outline(rect(1.5, 2.5, 13.0, 11.0), 2.0 * unit, unit, outline);
    canvas.fill(rect(0.0, 4.0, 3.0, 7.0), 1.0 * unit, edges);
    canvas.fill(rect(13.0, 4.0, 3.0, 7.0), 1.0 * unit, edges);
    canvas.fill(rect(4.5, 12.0, 7.0, 3.0), 1.0 * unit, edges);
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_and_ends_with_zero() {
        let mut target = [0u16; 4];
        copy_text("abcdef", &mut target);
        assert_eq!(target, [97, 98, 99, 0]);
    }

    /// Writes pictures of the icon to `target/preview`.
    #[test]
    #[ignore = "writes files"]
    fn preview() {
        std::fs::create_dir_all("target/preview").unwrap();
        for (name, size, light, paused) in [
            ("icon-dark", 16, false, false),
            ("icon-light", 32, true, false),
            ("icon-paused", 32, false, true),
        ] {
            let canvas = draw_icon(size, light, paused);
            let bytes: Vec<u8> = canvas
                .pixels()
                .iter()
                .flat_map(|p| p.to_le_bytes())
                .collect();
            std::fs::write(format!("target/preview/{name}-{size}x{size}.bgra"), bytes).unwrap();
        }
    }
}
