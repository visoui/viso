//! Opening a video the user picks, through the system's own picker.
//!
//! The desktop and Android hand back where the file lives — a path, or a
//! `content://` URI the player reads through the system. iOS and the web
//! hand back its bytes alone: iOS keeps them in a temporary file, the web
//! in a blob URL, either of which the player opens.

use viso_file_picker::{FileDialog, FileLocation, PickedFile, Reply, ServiceResult};

/// The picker, offering videos.
pub fn dialog() -> Reply<PickedFile> {
    FileDialog::new().set_title("Open a video").pick_video()
}

/// What the player opens for `picked`; `None` when the user cancelled.
pub fn located(picked: ServiceResult<PickedFile>) -> Option<String> {
    let file = picked.ok()?;
    match &file.location {
        Some(FileLocation::Path(path)) => Some(path.display().to_string()),
        Some(FileLocation::Uri(uri)) => Some(uri.clone()),
        None => stash(file),
    }
}

/// The picked bytes, in a temporary file.
#[cfg(not(target_arch = "wasm32"))]
fn stash(file: PickedFile) -> Option<String> {
    let name = file_name(&file.name);
    let name = if name.is_empty() {
        "picked.mp4".to_owned()
    } else {
        name
    };
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, &file.contents).ok()?;
    Some(path.display().to_string())
}

/// The picked bytes, behind a blob URL the page's `<video>` plays.
#[cfg(target_arch = "wasm32")]
fn stash(file: PickedFile) -> Option<String> {
    let bytes = js_sys::Uint8Array::from(file.contents.as_slice());
    let parts = js_sys::Array::of1(&bytes);
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

/// The last segment of a path or URL, without its query.
pub fn file_name(path: &str) -> String {
    let path = path.trim();
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn a_name_is_the_last_segment() {
        assert_eq!(file_name("/home/a/Movies/trip.mp4"), "trip.mp4");
        assert_eq!(file_name("C:\\Videos\\clip.mkv"), "clip.mkv");
        assert_eq!(
            file_name("https://example.com/hls/master.m3u8?token=1"),
            "master.m3u8"
        );
        assert_eq!(file_name("content://media/external/video/42"), "42");
        assert_eq!(file_name("  "), "");
    }
}
