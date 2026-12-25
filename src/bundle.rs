//! Where the ffmpeg shipped with the app is.
//!
//! The AppImage carries it as a folder next to the program. The exe carries it inside itself, as
//! an archive that is unpacked the first time and reused afterwards.

use std::path::{Path, PathBuf};

#[cfg(not(bundled_ffmpeg))]
pub fn ffmpeg_folder(is_usable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let folder = std::env::current_exe()
        .ok()?
        .parent()?
        .join("ffmpeg")
        .join("bin");
    is_usable(&folder).then_some(folder)
}

#[cfg(bundled_ffmpeg)]
pub fn ffmpeg_folder(is_usable: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let parent = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    let parent = parent.join("video-compressor");
    let folder = parent.join(concat!("ffmpeg-", env!("FFMPEG_ID")));
    if is_usable(&folder) {
        return Some(folder);
    }
    let _ = std::fs::remove_dir_all(&folder); // damaged, for example by an antivirus
    unpack(&parent, &folder).ok()?;
    remove_old(&parent, &folder);
    is_usable(&folder).then_some(folder)
}

#[cfg(bundled_ffmpeg)]
fn unpack(parent: &Path, folder: &Path) -> std::io::Result<()> {
    static ARCHIVE: &[u8] = include_bytes!(env!("FFMPEG_ARCHIVE"));
    std::fs::create_dir_all(parent)?;
    // Unpack elsewhere first, so an interruption never leaves half an ffmpeg
    let temporary = tempfile::Builder::new()
        .prefix("unpacking-")
        .tempdir_in(parent)?;
    tar::Archive::new(lzma_rust2::XzReader::new(ARCHIVE, false)).unpack(temporary.path())?;
    match std::fs::rename(temporary.path(), folder) {
        Err(_) if folder.is_dir() => Ok(()), // another window did it at the same time
        result => result,
    }
}

/// Deletes the ffmpeg of other versions of the app.
#[cfg(bundled_ffmpeg)]
fn remove_old(parent: &Path, current: &Path) {
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let path = entry.path();
        if path != current && entry.file_name().to_string_lossy().starts_with("ffmpeg-") {
            // Renaming fails if it is in use, and then it must not be touched
            let old = path.with_file_name("old-ffmpeg");
            if std::fs::rename(&path, &old).is_ok() {
                let _ = std::fs::remove_dir_all(old);
            }
        }
    }
}
