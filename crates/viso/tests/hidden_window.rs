//! A window no one can see keeps running its frames but draws none of them,
//! and the first frame it shows again draws it whole: the same pixels a
//! window that was never hidden shows.

#![cfg(feature = "headless")]

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use viso::__test_support::{drive_scripted, probe_frames};
use viso::platform::{RawEvent, WindowId};
use viso::prelude::*;

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);
const FONT: &[u8] = include_bytes!("../fixtures/DejaVuSans-subset.ttf");

/// A line of text.
struct Shown;

impl Application for Shown {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(FONT);
        Shown
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        label("Out of sight").build(cx);
    }
}

/// How many frames `script` submits, and the pixels it leaves.
fn drive(script: Vec<RawEvent>) -> (u32, Option<(u32, u32, Vec<u8>)>) {
    let submits = Rc::new(Cell::new(0u32));
    let count = Rc::clone(&submits);
    probe_frames(Some(Box::new(move |_, _| count.set(count.get() + 1))));
    let app = drive_scripted::<Shown>(script, STEP);
    probe_frames(None);
    (submits.get(), app.pixels())
}

fn redraws(n: usize) -> Vec<RawEvent> {
    vec![RawEvent::RedrawRequested { window: WIN }; n]
}

#[test]
fn a_hidden_window_draws_nothing_and_draws_whole_when_shown() {
    let (_, shown) = drive(redraws(8));
    let shown = shown.expect("the window draws");

    let mut hidden = redraws(2);
    hidden.push(RawEvent::WindowVisible {
        window: WIN,
        visible: false,
    });
    hidden.extend(redraws(6));
    let (while_hidden, _) = drive(hidden.clone());

    let mut back = hidden;
    back.push(RawEvent::WindowVisible {
        window: WIN,
        visible: true,
    });
    back.extend(redraws(2));
    let (with_return, pixels) = drive(back);

    assert!(
        with_return > while_hidden,
        "the frames after it shows again are drawn ({while_hidden} then {with_return})"
    );
    assert_eq!(
        pixels.expect("the window draws again"),
        shown,
        "it shows what a window never hidden shows"
    );
}

#[test]
fn hidden_frames_submit_nothing() {
    let (before, _) = drive(redraws(2));
    let mut script = redraws(2);
    script.push(RawEvent::WindowVisible {
        window: WIN,
        visible: false,
    });
    script.extend(redraws(20));
    let (after, _) = drive(script);
    assert_eq!(
        after, before,
        "no frame is drawn while no one can see the window"
    );
}
