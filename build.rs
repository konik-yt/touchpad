//! Gives the `.exe` its icon and the details that Explorer shows.

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set(
            "LegalCopyright",
            "Copyright (c) 2026 konik-yt. MIT license.",
        )
        .compile()
}
