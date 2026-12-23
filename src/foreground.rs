//! Finds the programs that own the windows on screen.

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, PWSTR};

/// A program that owns a window.
#[derive(Debug, Clone)]
pub struct Program {
    pub path: PathBuf,
}

impl Program {
    /// The file name, such as `chrome.exe`.
    pub fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    /// The product name from the version information of the file.
    pub fn product(&self) -> Option<String> {
        read_version(&self.path, "ProductName")
    }

    /// What the file says it is, such as `Microsoft Word`. Programs of one
    /// suite share a product name, but not this.
    pub fn description(&self) -> Option<String> {
        read_version(&self.path, "FileDescription")
    }
}

/// The program in front.
pub fn program() -> Option<Program> {
    owner(unsafe { GetForegroundWindow() })
}

/// Every program with a window that the user can switch to, in order of name.
/// Programs with the same name and product count once.
pub fn open_programs() -> Vec<Program> {
    let mut windows: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut windows as isize)) };
    let programs = windows.into_iter().filter_map(owner);
    let mut programs: Vec<_> = programs
        .map(|program| ((program.name().to_lowercase(), program.product()), program))
        .collect();
    programs.sort_by(|a, b| a.0.cmp(&b.0));
    programs.dedup_by(|a, b| a.0 == b.0);
    programs.into_iter().map(|(_, program)| program).collect()
}

unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
    unsafe {
        let tool = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        // Windows hides the windows of suspended apps this way.
        let mut cloaked = 0u32;
        let value = (&raw mut cloaked).cast();
        let size = size_of::<u32>() as u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, value, size);
        let visible = IsWindowVisible(window).as_bool() && cloaked == 0;
        if visible && !tool && GetWindowTextLengthW(window) > 0 {
            (*(list.0 as *mut Vec<HWND>)).push(window);
        }
    }
    true.into()
}

fn owner(window: HWND) -> Option<Program> {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(window, Some(&mut id));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        result.ok()?;
    }
    let path = PathBuf::from(OsString::from_wide(&path[..length as usize]));
    Some(Program { path })
}

/// US English with Unicode text, which most files use.
const FALLBACK_LANGUAGE: [u16; 2] = [0x0409, 0x04B0];

/// Reads a text from the version information of a file.
fn read_version(path: &Path, key: &str) -> Option<String> {
    let file = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        // Whole numbers of 4 bytes keep the text in it aligned.
        let mut data = vec![0u32; (size as usize).div_ceil(4)];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;
        let block = data.as_ptr().cast();
        let mut languages: Vec<[u16; 2]> = Vec::new();
        if let Some((at, bytes)) = query(block, &HSTRING::from("\\VarFileInfo\\Translation")) {
            let pairs = std::slice::from_raw_parts(at.cast::<[u16; 2]>(), bytes / 4);
            languages.extend_from_slice(pairs);
        }
        languages.push(FALLBACK_LANGUAGE);
        languages.into_iter().find_map(|[language, page]| {
            let name = format!("\\StringFileInfo\\{language:04x}{page:04x}\\{key}");
            let (at, characters) = query(block, &HSTRING::from(name))?;
            let text = std::slice::from_raw_parts(at.cast::<u16>(), characters);
            let text = String::from_utf16_lossy(text);
            let text = text.trim_end_matches('\0').trim();
            (!text.is_empty()).then(|| text.to_string())
        })
    }
}

/// Where a value is in version information, and its length. The length counts
/// bytes for numbers and characters for text.
unsafe fn query(block: *const c_void, name: &HSTRING) -> Option<(*const c_void, usize)> {
    let (mut at, mut length) = (null_mut(), 0);
    unsafe { VerQueryValueW(block, name, &mut at, &mut length) }
        .as_bool()
        .then_some((at.cast_const(), length as usize))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn system_file(name: &str) -> Program {
        let root = std::env::var_os("SystemRoot").unwrap();
        Program {
            path: PathBuf::from(root).join(name),
        }
    }

    #[test]
    fn a_program_has_a_name_and_a_product() {
        let explorer = system_file("explorer.exe");
        assert_eq!(explorer.name(), "explorer.exe");
        assert!(explorer.product().is_some_and(|name| !name.is_empty()));
        // Other parts of Windows have the same product.
        assert_ne!(explorer.description(), explorer.product());
        assert_eq!(system_file("missing.exe").product(), None);
        // A file without version information.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert_eq!(Program { path: manifest }.product(), None);
    }

    #[test]
    fn open_programs_are_sorted_without_repeats() {
        let programs = open_programs();
        let keys: Vec<_> = programs
            .iter()
            .map(|program| (program.name().to_lowercase(), program.product()))
            .collect();
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]), "{keys:?}");
    }
}
