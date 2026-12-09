//! The documents the app is handed to open
//! ([`Application::on_open_files`](crate::Application::on_open_files)),
//! read and saved where they came from.
//!
//! A path the app is handed names a document. [`read`] and [`save`] work on
//! it wherever it lies, which plain file calls do not everywhere: on
//! Android the path is a copy in the app's cache, and a save writes it back
//! over the document through the app that lent it, where that app let this
//! one write; on iOS an editor's document stays where it lies (Files,
//! iCloud Drive), held open to the app for the rest of the run; on the web
//! the path names the file the browser handed the installed app, which a
//! save writes once the user lets it. Elsewhere the path is the file.
//!
//! ```no_run
//! use viso::prelude::*;
//!
//! fn opened(cx: &mut EventCx<'_>, path: std::path::PathBuf) {
//!     cx.spawn(async move {
//!         let Ok(bytes) = viso::documents::read(&path).await else {
//!             return;
//!         };
//!         let edited = [bytes.as_slice(), b"\nseen"].concat();
//!         let _ = viso::documents::save(&path, edited).await;
//!     });
//! }
//! ```
//!
//! Both run off the app's thread and answer through a [`Reply`]; a save
//! writes the whole document, in place.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use viso_platform::LoopWaker;
use viso_runtime::RuntimeCx;
use viso_services::{Completer, Reply, ServiceError, reply};

/// The bytes of the document at `path`.
pub fn read(path: impl AsRef<Path>) -> Reply<Vec<u8>> {
    let (done, answer) = reply();
    ask(Ask::Read(path.as_ref().to_owned(), done));
    answer
}

/// Saves `bytes` as the whole of the document at `path`, where it came
/// from. It fails where the app that lent the document let this one only
/// read it, and on the web where the user did not let the page write it.
pub fn save(path: impl AsRef<Path>, bytes: impl Into<Vec<u8>>) -> Reply<()> {
    let (done, answer) = reply();
    ask(Ask::Save(path.as_ref().to_owned(), bytes.into(), done));
    answer
}

/// A read or a save asked for, waiting for the loop.
enum Ask {
    Read(PathBuf, Completer<Vec<u8>>),
    Save(PathBuf, Vec<u8>, Completer<()>),
}

#[derive(Default)]
struct Asked {
    asks: Vec<Ask>,
    waker: Option<LoopWaker>,
}

thread_local! {
    static ASKED: RefCell<Asked> = RefCell::default();
}

fn ask(ask: Ask) {
    ASKED.with(|asked| {
        let mut asked = asked.borrow_mut();
        asked.asks.push(ask);
        if let Some(waker) = &asked.waker {
            waker.wake();
        }
    });
}

/// Has the loop `waker` kick hear what is asked from now on.
pub(crate) fn launch(waker: LoopWaker) {
    ASKED.with(|asked| asked.borrow_mut().waker = Some(waker));
}

/// Hands the platform what was asked since it last looked.
pub(crate) fn apply(cx: &mut RuntimeCx<'_>) {
    let asks = ASKED.with(|asked| std::mem::take(&mut asked.borrow_mut().asks));
    for ask in asks {
        match ask {
            Ask::Read(path, done) => cx.read_document(path, answer(done)),
            Ask::Save(path, bytes, done) => cx.save_document(path, bytes, answer(done)),
        }
    }
}

/// What a platform hears the outcome through, on whichever thread.
fn answer<T: Send + 'static>(done: Completer<T>) -> viso_platform::DocumentDone<T> {
    Box::new(move |result| done.complete(result.map_err(ServiceError::Failed)))
}

/// Forgets the run's waker and what it left asked, which hears it was
/// cancelled.
pub(crate) fn end_run() {
    ASKED.with(|asked| *asked.borrow_mut() = Asked::default());
}
