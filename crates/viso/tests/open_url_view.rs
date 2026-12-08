//! A view hears the links and files the app is asked to open: an `open_url`
//! or `open_files` handler on any of its nodes runs with the launch
//! window's context, after the app's own handler, whether the view is a
//! `component!` or a `.vs` file.

use std::cell::Cell;
use std::time::Duration;

use viso::__test_support::drive_accessible;
use viso::platform::RawEvent;
use viso::prelude::*;

const STEP: Duration = Duration::from_millis(16);

viso::component! {
    Opener {
        state opened = "nothing";
        view {
            Column {
                width: 200dp;
                height: 100dp;
                on open_url(e) {
                    let id = viso::text::parse_int(viso::url::path(e.url)[0]) ?? 0;
                    let tab = viso::url::query(e.url, "tab") ?? "-";
                    opened = "{viso::url::scheme(e.url)} {viso::url::host(e.url)} {id + 1} {tab}";
                }
                on open_files(e) { opened = "files {e.paths[0]}"; }
                Text("{opened}") { width: 200dp; height: 20dp; }
            }
        }
    }
}

thread_local! {
    static FROM_FILE: Cell<bool> = const { Cell::new(false) };
}

struct App;

impl Application for App {
    fn new(_cx: &mut AppCx) -> Self {
        App
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        if FROM_FILE.with(Cell::get) {
            viso::view!("fixtures/opener.vs")(cx);
        } else {
            Opener::build(cx);
        }
    }
}

#[test]
fn a_link_and_files_reach_the_views_that_hear_them() {
    for from_file in [false, true] {
        FROM_FILE.with(|f| f.set(from_file));
        let mut app = drive_accessible::<App>(STEP);
        assert!(app.says("nothing"), "{from_file}");
        app.step(
            [RawEvent::OpenUrl {
                url: "Notes://Item/42?tab=info".to_owned(),
            }],
            4,
        );
        assert!(
            app.says("notes item 43 info"),
            "{from_file}: {:?}",
            app.published()
        );
        app.step(
            [RawEvent::OpenFiles {
                paths: vec!["/docs/a.note".into()],
            }],
            4,
        );
        assert!(app.says("files /docs/a.note"), "{from_file}");
    }
}
