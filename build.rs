use std::hash::{DefaultHasher, Hash, Hasher};

/// With FFMPEG_ARCHIVE set to a .tar.xz, the program carries that ffmpeg inside itself.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(bundled_ffmpeg)");
    println!("cargo::rerun-if-env-changed=FFMPEG_ARCHIVE");
    if let Some(archive) = std::env::var_os("FFMPEG_ARCHIVE") {
        let archive = std::path::absolute(archive).unwrap();
        let mut hasher = DefaultHasher::new();
        std::fs::read(&archive)
            .expect("FFMPEG_ARCHIVE must exist")
            .hash(&mut hasher);
        println!("cargo::rerun-if-changed={}", archive.display());
        println!("cargo::rustc-env=FFMPEG_ARCHIVE={}", archive.display());
        println!("cargo::rustc-env=FFMPEG_ID={:016x}", hasher.finish());
        println!("cargo::rustc-cfg=bundled_ffmpeg");
    }
    println!("cargo::rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile()
            .unwrap();
    }
}
