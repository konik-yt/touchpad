//! Finds the programs that own the windows on screen.

use std::ffi::OsString;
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

/// The program that owns a window.
pub fn owner(window: HWND) -> Option<Program> {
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
    let size = unsafe { GetFileVersionInfoSizeW(&file, None) };
    if size == 0 {
        return None;
    }
    // Whole numbers of 4 bytes keep the text in it aligned.
    let mut data = vec![0u32; (size as usize).div_ceil(4)];
    unsafe { GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()) }.ok()?;
    let translation = query(&data, "\\VarFileInfo\\Translation").unwrap_or_default();
    // This length counts bytes. Each language has two numbers of 2 bytes.
    let (languages, _) = translation[..translation.len() / 2].as_chunks::<2>();
    languages
        .iter()
        .chain([&FALLBACK_LANGUAGE])
        .find_map(|[language, page]| {
            let name = format!("\\StringFileInfo\\{language:04x}{page:04x}\\{key}");
            let text = query(&data, &name)?;
            let text = String::from_utf16_lossy(text.split(|&c| c == 0).next()?);
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        })
}

/// Finds a value in version information. Its length is in characters for text
/// and in bytes for numbers.
fn query<'a>(data: &'a [u32], name: &str) -> Option<&'a [u16]> {
    let (mut at, mut length) = (null_mut(), 0);
    let found = unsafe {
        VerQueryValueW(
            data.as_ptr().cast(),
            &HSTRING::from(name),
            &mut at,
            &mut length,
        )
    };
    let words = found.as_bool().then(|| unsafe {
        std::slice::from_raw_parts(data.as_ptr().cast::<u16>(), data.len() * 2)
    })?;
    words_at(words, at as usize, length as usize)
}

/// The value at an address inside `words`. A damaged file can claim more than
/// there is, so the value ends with `words` at the latest.
fn words_at(words: &[u16], address: usize, length: usize) -> Option<&[u16]> {
    let offset = address.checked_sub(words.as_ptr() as usize)?;
    let rest = words.get(offset / 2..).filter(|_| offset % 2 == 0)?;
    Some(&rest[..length.min(rest.len())])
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
    fn a_damaged_file_gives_nothing_outside_its_data() {
        let words = [1u16, 2, 3, 4];
        let start = words.as_ptr() as usize;
        assert_eq!(words_at(&words, start + 2, 2), Some(&[2, 3][..]));
        assert_eq!(words_at(&words, start + 4, 900), Some(&[3, 4][..]));
        for address in [0, start - 2, start + 1, start + 10] {
            assert_eq!(words_at(&words, address, 1), None);
        }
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
