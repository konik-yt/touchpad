//! The icons of programs in the settings window. The settings file has no
//! paths, so an icon is kept in `%APPDATA%\touchpad\icons` once it is found.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::{env, fs, slice};

use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, SelectObject,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RRF_SUBKEY_WOW6432KEY, RegGetValueW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_MASK, DI_NORMAL, DestroyIcon, DrawIconEx, HICON, PrivateExtractIconsW,
};
use windows::core::{HSTRING, PCWSTR};

use crate::canvas::Canvas;
use crate::config::{App, without_numbers};
use crate::foreground::{self, Program};

/// The width and height of an icon, in pixels.
const SIZE: i32 = 64;

/// The icon of a program. It comes from the kept file, then from the program
/// if it is open, then from the registry. A found icon is kept.
pub fn icon(app: &App) -> Option<Canvas> {
    let folder = folder();
    if let Some(icon) = folder.as_deref().and_then(|folder| read_in(folder, app)) {
        return Some(icon);
    }
    let path = open_program(app).or_else(|| registered_program(app))?;
    let icon = extract(&path)?;
    if let Some(folder) = &folder {
        write_in(folder, app, &icon);
    }
    Some(icon)
}

/// Keeps the icon of the program at `path` for this entry.
pub fn keep_icon(app: &App, path: &Path) {
    if let (Some(folder), Some(icon)) = (folder(), extract(path)) {
        write_in(&folder, app, &icon);
    }
}

pub fn forget_icon(app: &App) {
    if let Some(folder) = folder() {
        forget_in(&folder, app);
    }
}

fn folder() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    Some(Path::new(&appdata).join("touchpad").join("icons"))
}

/// The file of an icon. Only letters, digits, dots and dashes stay in its name,
/// so no name leaves the folder. The case and the numbers in product names do
/// not count, as when programs are found.
fn file_in(folder: &Path, app: &App) -> PathBuf {
    let clean = |text: &str| -> String {
        let text = text.to_lowercase();
        let keep = |c: &char| c.is_alphanumeric() || *c == '.' || *c == '-';
        text.chars()
            .map(|c| if keep(&c) { c } else { '_' })
            .collect()
    };
    let product = app.product.as_deref().map(without_numbers);
    let name = format!(
        "icon~{}~{}.bgra",
        clean(&app.program),
        clean(&product.unwrap_or_default())
    );
    folder.join(name)
}

fn read_in(folder: &Path, app: &App) -> Option<Canvas> {
    let bytes = fs::read(file_in(folder, app)).ok()?;
    if bytes.len() != (SIZE * SIZE) as usize * 4 {
        return None;
    }
    let mut icon = Canvas::new(SIZE, SIZE);
    let (chunks, _) = bytes.as_chunks::<4>();
    for (pixel, chunk) in icon.pixels_mut().iter_mut().zip(chunks) {
        *pixel = u32::from_le_bytes(*chunk);
    }
    Some(icon)
}

/// An icon that cannot be kept is found again next time.
fn write_in(folder: &Path, app: &App, icon: &Canvas) {
    let bytes: Vec<u8> = icon.pixels().iter().flat_map(|p| p.to_le_bytes()).collect();
    let _ = fs::create_dir_all(folder).and_then(|()| fs::write(file_in(folder, app), bytes));
}

fn forget_in(folder: &Path, app: &App) {
    let _ = fs::remove_file(file_in(folder, app));
}

/// Whether the program is the one that the entry is for.
fn is_for(app: &App, program: &Program) -> bool {
    let product = || program.product().is_some_and(|p| app.names_product(&p));
    program.name().eq_ignore_ascii_case(&app.program) && (app.product.is_none() || product())
}

fn open_program(app: &App) -> Option<PathBuf> {
    let programs = foreground::open_programs();
    programs
        .into_iter()
        .find(|p| is_for(app, p))
        .map(|p| p.path)
}

/// The program in the `App Paths` key of the registry, where installers list
/// their programs.
fn registered_program(app: &App) -> Option<PathBuf> {
    let key = format!(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{}",
        app.program
    );
    let key = HSTRING::from(key);
    let views = [
        (HKEY_CURRENT_USER, REG_ROUTINE_FLAGS(0)),
        (HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS(0)),
        (HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY),
    ];
    views.into_iter().find_map(|(hive, view)| {
        let mut text = [0u16; 520];
        let mut bytes = size_of_val(&text) as u32;
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | view;
        let data = Some(text.as_mut_ptr().cast());
        let status = unsafe {
            RegGetValueW(
                hive,
                &key,
                PCWSTR::null(),
                flags,
                None,
                data,
                Some(&mut bytes),
            )
        };
        status.ok().ok()?;
        // The size counts the final zero.
        let length = (bytes as usize / size_of::<u16>()).saturating_sub(1);
        let path = String::from_utf16_lossy(&text[..length]);
        let program = Program {
            path: PathBuf::from(path.trim_matches('"')),
        };
        is_for(app, &program).then_some(program.path)
    })
}

/// Reads the icon of a program file.
pub(super) fn extract(path: &Path) -> Option<Canvas> {
    let mut file = [0u16; 260];
    let name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if name.len() >= file.len() {
        return None;
    }
    file[..name.len()].copy_from_slice(&name);
    let mut icon = [HICON::default()];
    unsafe { PrivateExtractIconsW(&file, 0, SIZE, SIZE, Some(&mut icon), None, 0) };
    if icon[0].is_invalid() {
        return None;
    }
    let canvas = draw(icon[0]);
    let _ = unsafe { DestroyIcon(icon[0]) };
    canvas
}

/// Draws an icon with its transparency. The colours are multiplied by the
/// alpha, which is how the canvas keeps them.
fn draw(icon: HICON) -> Option<Canvas> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            // Negative means the first row is at the top.
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let count = (SIZE * SIZE) as usize;
    let mut canvas = Canvas::new(SIZE, SIZE);
    unsafe {
        let mut memory = null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut memory, None, 0).ok()?;
        let memory = memory.cast::<u32>();
        let dc = CreateCompatibleDC(None);
        let previous = SelectObject(dc, bitmap.into());
        let draw = |flags| {
            let _ = DrawIconEx(dc, 0, 0, icon, SIZE, SIZE, 0, None, flags);
            let _ = GdiFlush();
        };
        draw(DI_NORMAL);
        canvas
            .pixels_mut()
            .copy_from_slice(slice::from_raw_parts(memory, count));
        // An icon without transparency data has a mask instead. Drawn on
        // white, the mask is black where the icon is visible.
        if canvas.pixels().iter().all(|pixel| pixel >> 24 == 0) {
            memory.write_bytes(0xFF, count);
            draw(DI_MASK);
            let mask = slice::from_raw_parts(memory, count);
            for (pixel, mask) in canvas.pixels_mut().iter_mut().zip(mask) {
                *pixel = if mask & 0xFF == 0 {
                    *pixel | 0xFF << 24
                } else {
                    0
                };
            }
        }
        SelectObject(dc, previous);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
    }
    Some(canvas)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::{env, fs};

    use super::*;

    fn explorer() -> PathBuf {
        PathBuf::from(env::var_os("SystemRoot").unwrap()).join("explorer.exe")
    }

    /// A new folder in the temporary folder, which a test removes at its end.
    fn folder(name: &str) -> PathBuf {
        let folder = env::temp_dir().join(format!("touchpad-icons-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    fn app(program: &str, product: Option<&str>) -> App {
        App::new(program.into(), product.map(String::from))
    }

    #[test]
    fn an_icon_has_visible_and_transparent_pixels() {
        let icon = extract(&explorer()).unwrap();
        assert_eq!((icon.width, icon.height), (64, 64));
        let pixels = icon.pixels();
        let alpha = |p: &u32| p >> 24;
        assert!(pixels.iter().any(|p| alpha(p) == 255));
        assert!(pixels.iter().any(|p| alpha(p) == 0));
        // The colours are multiplied by the alpha, as the canvas expects.
        let channels = |p: &u32| [p >> 16 & 0xFF, p >> 8 & 0xFF, p & 0xFF];
        assert!(
            pixels
                .iter()
                .all(|p| channels(p).iter().all(|&c| c <= alpha(p)))
        );
        assert!(extract(Path::new("C:\\missing\\none.exe")).is_none());
    }

    #[test]
    fn an_icon_without_alpha_gets_its_transparency_from_its_mask() {
        use windows::Win32::Graphics::Gdi::CreateBitmap;
        use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

        // 32 by 32 pixels: blue without alpha, and visible only in the middle.
        let blue = [0x0000_00FFu32; 32 * 32];
        let mut mask = [0u8; 32 * 4];
        for (row, bytes) in mask.chunks_mut(4).enumerate() {
            let hole = if (8..24).contains(&row) {
                0x00FF_FF00u32
            } else {
                0
            };
            // A set bit is transparent.
            bytes.copy_from_slice(&(!hole).to_be_bytes());
        }
        let icon = unsafe {
            let color = CreateBitmap(32, 32, 1, 32, Some(blue.as_ptr().cast()));
            let mask = CreateBitmap(32, 32, 1, 1, Some(mask.as_ptr().cast()));
            let info = ICONINFO {
                fIcon: true.into(),
                hbmMask: mask,
                hbmColor: color,
                ..Default::default()
            };
            let icon = CreateIconIndirect(&info).unwrap();
            let _ = DeleteObject(color.into());
            let _ = DeleteObject(mask.into());
            icon
        };
        let canvas = draw(icon).unwrap();
        let _ = unsafe { DestroyIcon(icon) };
        let at = |x: usize, y: usize| canvas.pixels()[y * 64 + x];
        assert_eq!(at(32, 32), 0xFF00_00FF);
        assert_eq!(at(2, 2), 0);
        assert_eq!(at(60, 32), 0);
    }

    #[test]
    fn a_kept_icon_reads_back_equal() {
        let folder = folder("keep");
        let entry = app("explorer.exe", Some("Windows"));
        assert!(read_in(&folder, &entry).is_none());
        let icon = extract(&explorer()).unwrap();
        write_in(&folder, &entry, &icon);
        assert_eq!(read_in(&folder, &entry).unwrap().pixels(), icon.pixels());

        // Another product has no icon yet.
        assert!(read_in(&folder, &app("explorer.exe", None)).is_none());

        // A file of the wrong size is not an icon.
        let file = file_in(&folder, &entry);
        fs::write(&file, [0u8; 100]).unwrap();
        assert!(read_in(&folder, &entry).is_none());

        write_in(&folder, &entry, &icon);
        forget_in(&folder, &entry);
        assert!(!file.exists());
        forget_in(&folder, &entry);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn names_that_differ_only_in_product_have_their_own_files() {
        let folder = Path::new("icons");
        let file = |program, product| file_in(folder, &app(program, product));
        let files = [
            file("chrome.exe", None),
            file("chrome.exe", Some("Helium")),
            file("chrome.exe", Some("Google Chrome")),
            file("other.exe", Some("Helium")),
        ];
        for (i, a) in files.iter().enumerate() {
            assert!(files[..i].iter().all(|b| a != b), "{a:?}");
        }
        // The case and the numbers in names do not count, as when programs are found.
        assert_eq!(
            file("Chrome.EXE", Some("Helium 2")),
            file("chrome.exe", Some("helium"))
        );
    }

    #[test]
    fn no_name_can_leave_the_folder() {
        let folder = Path::new("icons");
        let names = [
            "..\\..\\x.exe",
            "C:\\x.exe",
            "../x",
            "a/b",
            "nul.exe",
            "..",
            ".",
            "",
        ];
        for program in names.into_iter().chain(["\\\\server\\share\\x", "x:y"]) {
            for product in [None, Some("..\\x"), Some("a/../b")] {
                let file = file_in(folder, &app(program, product));
                assert_eq!(file.parent(), Some(folder), "{file:?}");
                let name = file.file_name().unwrap().to_str().unwrap();
                assert!(!name.contains(['\\', '/', ':']), "{name}");
                assert!(name.starts_with("icon~"), "{name}");
            }
        }
    }

    #[test]
    fn an_icon_must_match_the_product_of_the_entry() {
        let explorer = Program { path: explorer() };
        let product = explorer.product().unwrap();
        assert!(is_for(&app("Explorer.exe", None), &explorer));
        assert!(is_for(&app("explorer.exe", Some(&product)), &explorer));
        assert!(!is_for(&app("explorer.exe", Some("Helium")), &explorer));
        assert!(!is_for(&app("chrome.exe", None), &explorer));
        assert_eq!(registered_program(&app("no-such-program.exe", None)), None);
    }
}
