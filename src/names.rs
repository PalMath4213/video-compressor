//! File names and sizes, as shown in the list.

use std::path::Path;

use crate::engine::{Container, MB, VIDEO_EXTENSIONS};
use crate::settings::Format;

/// The file name without its extension.
pub fn stem(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

pub fn suggested(original: &str, format: Format) -> String {
    format!("{} compressed.{}", stem(original), format.extension())
}

pub fn with_format(name: &str, format: Format) -> String {
    format!("{}.{}", stem(name), format.extension())
}

/// Turns what the user typed into a usable file name.
/// A typed extension counts too: video.mkv really becomes an mkv.
pub fn clean(typed: &str, original: &str, format: Format) -> String {
    // These are not allowed in Windows file names
    let forbidden = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    let name: String = typed
        .trim()
        .chars()
        .map(|c| if forbidden(c) { '-' } else { c })
        .collect();
    let extension = extension(&name);
    let is_video = VIDEO_EXTENSIONS.contains(&extension.as_str());
    let base = if is_video { stem(&name) } else { name };
    let base = base.trim_matches([' ', '.']);
    let wanted = match Container::from_extension(&extension) {
        Some(_) => &extension,
        None => format.extension(),
    };
    match base {
        "" => format!("{} compressed.{wanted}", stem(original)),
        _ => format!("{base}.{wanted}"),
    }
}

pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / MB;
    if mb >= 1000.0 {
        format!("{:.2} GB", mb / 1000.0)
    } else {
        format!("{mb:.1} MB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_names() {
        let clean = |typed| clean(typed, "holiday.avi", Format::Mp4);
        assert_eq!(clean("beach.mkv"), "beach.mkv");
        assert_eq!(clean("beach.MOV"), "beach.mov");
        assert_eq!(clean("beach"), "beach.mp4");
        assert_eq!(clean("beach.avi"), "beach.mp4");
        assert_eq!(clean("v1.2"), "v1.2.mp4");
        assert_eq!(clean("  a/b: c?.mkv "), "a-b- c-.mkv");
        assert_eq!(clean(""), "holiday compressed.mp4");
        assert_eq!(clean(" .. "), "holiday compressed.mp4");
        assert_eq!(clean("..\\..\\x.mp4"), "-..-x.mp4");
        assert_eq!(clean("beach .mp4"), "beach.mp4");
    }

    #[test]
    fn other_names() {
        assert_eq!(
            suggested("my.trip.webm", Format::Mkv),
            "my.trip compressed.mkv"
        );
        assert_eq!(with_format("a.b.mp4", Format::Mov), "a.b.mov");
        assert_eq!(size(5_740_000), "5.7 MB");
        assert_eq!(size(1_234_000_000), "1.23 GB");
    }
}
