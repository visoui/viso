//! The documents the app is handed to open, read and saved through
//! `viso::documents` off the app's thread: in place, on a host whose paths
//! are the files.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::services::{Reply, ServiceResult};
use viso::ui::Sizing;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static READS: RefCell<Vec<Reply<Vec<u8>>>> = const { RefCell::new(Vec::new()) };
}

/// Reads each document it is handed.
struct Reader;

impl Application for Reader {
    fn new(_cx: &mut AppCx) -> Self {
        Reader
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        cx.leaf(LeafStyle {
            size: Sizing::fill(),
            ..LeafStyle::default()
        });
    }

    fn on_open_files(&mut self, _cx: &mut EventCx<'_>, paths: &[PathBuf]) {
        for path in paths {
            let reply = viso::documents::read(path);
            READS.with(|r| r.borrow_mut().push(reply));
        }
    }
}

/// `reply`'s answer, the app run on until it arrives.
fn answer<T>(app: &mut DrivenApp<Reader>, mut reply: Reply<T>) -> ServiceResult<T> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        app.step([RawEvent::RedrawRequested { window: WIN }], 0);
        if let Some(answer) = reply.try_take() {
            return answer;
        }
        assert!(Instant::now() < until, "no answer");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_document_opened_reads_and_saves_in_place() {
    let dir = std::env::temp_dir().join(format!("viso-documents-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("notes.visonote");
    std::fs::write(&path, "a long first draft").unwrap();

    let mut app = drive_scripted::<Reader>(
        vec![
            RawEvent::RedrawRequested { window: WIN },
            RawEvent::OpenFiles {
                paths: vec![path.clone()],
            },
            RawEvent::RedrawRequested { window: WIN },
        ],
        STEP,
    );
    let read = READS
        .with(|r| r.borrow_mut().pop())
        .expect("the app read it");
    assert_eq!(answer(&mut app, read).unwrap(), b"a long first draft");

    // The whole document, in place: nothing of the longer text is left.
    let saved = viso::documents::save(&path, b"edited".to_vec());
    answer(&mut app, saved).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"edited");

    let missing = viso::documents::read(dir.join("gone.visonote"));
    assert!(answer(&mut app, missing).is_err(), "a document gone fails");
    std::fs::remove_dir_all(&dir).unwrap();
}
