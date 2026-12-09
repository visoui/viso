//! Documents the app was handed to open ([`RawEvent::OpenFiles`]), read and
//! saved where they came from.
//!
//! [`RawEvent::OpenFiles`]: crate::RawEvent::OpenFiles

use std::path::PathBuf;

/// What reading or saving a document comes to, heard on whichever thread
/// finished it.
pub type DocumentDone<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// Reads the file at `path`, off the calling thread.
pub(crate) fn read_file(path: PathBuf, done: DocumentDone<Vec<u8>>) {
    spawn(move || done(std::fs::read(&path).map_err(|e| e.to_string())));
}

/// Writes `bytes` over the file at `path`, in place, off the calling
/// thread, then runs `after` there.
pub(crate) fn write_file(
    path: PathBuf,
    bytes: Vec<u8>,
    after: impl FnOnce(PathBuf) -> Result<(), String> + Send + 'static,
    done: DocumentDone<()>,
) {
    spawn(move || {
        // In place rather than renamed over: a file the system lent may
        // be the only one in its folder the app can write.
        let written = std::fs::write(&path, bytes).map_err(|e| e.to_string());
        done(written.and_then(|()| after(path)));
    });
}

/// Runs `work` on a thread of its own; a thread that cannot start drops
/// it, its answer with it.
fn spawn(work: impl FnOnce() + Send + 'static) {
    drop(
        std::thread::Builder::new()
            .name("viso-document".into())
            .spawn(work),
    );
}
