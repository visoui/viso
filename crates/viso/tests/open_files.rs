//! Files the app is asked to open reach `Application::on_open_files` with the
//! launch window's context, in order with the links, and one that comes
//! before the window waits for it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Duration;

use viso::__test_support::drive_scripted;
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;
use viso::ui::{BoxStyle, EventCx, Sizing};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static TITLE: Cell<Option<StateId>> = const { Cell::new(None) };
}

struct Notes {
    title: Option<StateId>,
}

impl Application for Notes {
    fn new(_cx: &mut AppCx) -> Self {
        Notes { title: None }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let title = cx.state(StateValue::Int(0));
        self.title = Some(title);
        TITLE.with(|t| t.set(Some(title)));
        let leaf = cx.leaf(LeafStyle {
            size: Sizing::fill(),
            style: BoxStyle::NONE,
        });
        cx.bind(title, leaf, DirtyClass::PAINT);
    }

    fn on_open_url(&mut self, _cx: &mut EventCx<'_>, url: &str) {
        OPENED.with(|o| o.borrow_mut().push(url.to_owned()));
    }

    fn on_open_files(&mut self, cx: &mut EventCx<'_>, paths: &[PathBuf]) {
        OPENED.with(|o| {
            o.borrow_mut()
                .extend(paths.iter().map(|p| p.display().to_string()))
        });
        if let Some(title) = self.title {
            cx.set(title, StateValue::Int(paths.len() as i32));
        }
    }
}

fn files(paths: &[&str]) -> RawEvent {
    RawEvent::OpenFiles {
        paths: paths.iter().map(PathBuf::from).collect(),
    }
}

#[test]
fn files_reach_the_app_in_order_with_links() {
    OPENED.with(|o| o.borrow_mut().clear());
    let redraw = || RawEvent::RedrawRequested { window: WIN };
    let app = drive_scripted::<Notes>(
        vec![
            files(&["/docs/a.note"]),
            redraw(),
            RawEvent::OpenUrl {
                url: "notes://item/1".to_owned(),
            },
            files(&["/docs/b.note", "/docs/c.note"]),
            redraw(),
        ],
        STEP,
    );
    assert_eq!(
        OPENED.with(|o| o.borrow().clone()),
        [
            "/docs/a.note",
            "notes://item/1",
            "/docs/b.note",
            "/docs/c.note"
        ]
    );
    let title = TITLE.with(Cell::get).unwrap();
    assert_eq!(app.states().get(title), Some(StateValue::Int(2)));
}
