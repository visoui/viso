//! `Player`: a video the platform's own player plays, under the framework's
//! controls, as a widget `.vs` views name.
//!
//! It is the framework's [`video`] with its controls — play and pause, the
//! scrubber, the time, mute and volume, full screen, the double tap that
//! skips ten seconds and the keys that steer them — plus what a video page
//! asks of it besides: `url` opens a path or URL (`builtin:clip` the clip
//! the app carries), `skip` moves ten seconds per step it counts up or
//! down, `rate`, `looping` and `muted` say how it plays, and it reports
//! where it is (`progress`), how long it plays (`duration_changed`), that
//! it plays or pauses (`playing_changed`, which a `bind playing` writes
//! back), that it ended, and that it failed.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use viso::native::{RustWidget, StateCells, Value, WidgetEvent, WidgetEvents, WidgetProperty};
use viso::ui::video_controls::VideoControlsStyle;
use viso::ui::{
    BuildCx, Component, NodeId, Notice, NoticeKinds, Playback, Rgba, Sizing, StateStore,
    StructureCx, VideoSource,
};
use viso::widgets::{label, video};

/// Its own properties, by place.
pub static PROPERTIES: [WidgetProperty; 8] = [
    WidgetProperty::new("url", "String"),
    WidgetProperty::new("playing", "Bool").two_way(),
    WidgetProperty::new("looping", "Bool"),
    WidgetProperty::new("muted", "Bool"),
    WidgetProperty::new("volume", "F32"),
    WidgetProperty::new("rate", "F32"),
    WidgetProperty::new("skip", "I64"),
    WidgetProperty::new("label", "String").localizable(),
];
const URL: usize = 0;
const PLAYING: usize = 1;
const LOOPING: usize = 2;
const MUTED: usize = 3;
const VOLUME: usize = 4;
const RATE: usize = 5;
const SKIP: usize = 6;
const LABEL: usize = 7;

/// Its own events, by place.
pub static EVENTS: [WidgetEvent; 5] = [
    WidgetEvent::new("playing_changed", "Bool"),
    WidgetEvent::new("progress", "F64"),
    WidgetEvent::new("duration_changed", "F64"),
    WidgetEvent::new("ended", "F64"),
    WidgetEvent::new("failed", "String"),
];
const PLAYING_CHANGED: usize = 0;
const PROGRESS: usize = 1;
const DURATION_CHANGED: usize = 2;
const ENDED: usize = 3;
const FAILED: usize = 4;

/// How far one step of `skip` moves.
const SKIP_SECONDS: f64 = 10.0;

/// The `url` naming the clip the app carries.
const BUILTIN: &str = "builtin:clip";

/// The played stretch of the scrubber and the volume, in the page's pink.
const PINK: Rgba = Rgba {
    r: 0.984,
    g: 0.447,
    b: 0.6,
    a: 1.0,
};

/// A player's state between the values its view sets.
#[derive(Default)]
pub struct Player {
    /// The box its view laid out, which it builds the video in.
    node: Option<NodeId>,
    /// The video's picture, once a `url` opened one.
    picture: Option<NodeId>,
    events: Option<WidgetEvents>,
    url: String,
    label: String,
    playback: Playback,
    /// The last `skip` its view set; the first is where counting starts.
    skip: Option<i64>,
}

impl Player {
    /// Builds the video for its `url` in place of the one before, as asked
    /// to play.
    fn show(&mut self, cx: &mut StructureCx<'_>) {
        let Some(node) = self.node else { return };
        let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
        let mut scratch = Vec::new();
        for kid in kids {
            cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
        }
        self.picture = None;
        if self.url.trim().is_empty() {
            return;
        }
        let p = self.playback;
        let mut b =
            BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
        let handle = video(source_of(&self.url))
            .size(Sizing::fill())
            .playing(p.playing)
            .looping(p.looping)
            .muted(p.muted)
            .volume(p.volume)
            .rate(p.rate)
            .label(self.label.clone())
            .error(Failure)
            .controls(true)
            .controls_style(VideoControlsStyle {
                fill: PINK,
                ..VideoControlsStyle::default()
            })
            .build(&mut b);
        self.picture = handle.node(&b);
        let (Some(picture), Some(events)) = (self.picture, self.events.clone()) else {
            return;
        };
        let url = self.url.clone();
        let duration = Rc::new(Cell::new(-1.0_f64));
        cx.store.watch(
            picture,
            NoticeKinds::VIDEO | NoticeKinds::ASSET,
            Box::new(move |notice: &Notice, states: &mut StateStore| {
                report(&events, &duration, &url, notice, states);
            }),
        );
    }

    /// Asks the video to play as `playback` says, past what its own
    /// controls changed.
    fn steer(&self, cx: &mut StructureCx<'_>, change: impl FnOnce(&mut Playback)) {
        let Some(picture) = self.picture else { return };
        let mut now = cx.store.playback(picture).unwrap_or(self.playback);
        change(&mut now);
        cx.store.set_playback(picture, now);
    }

    /// Moves `steps` skips from where it plays, within the video.
    fn skip_by(&self, cx: &mut StructureCx<'_>, steps: i64) {
        let Some(picture) = self.picture else { return };
        let status = cx.store.video_status(picture).unwrap_or_default();
        let mut to = (status.position.as_secs_f64() + steps as f64 * SKIP_SECONDS).max(0.0);
        if let Some(length) = status.duration {
            to = to.min(length.as_secs_f64());
        }
        cx.store.seek_video(picture, Duration::from_secs_f64(to));
    }
}

impl RustWidget for Player {
    fn build(&mut self, _cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let flag = || value.as_int().is_some_and(|n| n != 0);
        let float = || value.as_float().unwrap_or_default() as f32;
        match property {
            URL => {
                let url = value.as_str().unwrap_or_default().to_owned();
                if url != self.url {
                    self.url = url;
                    self.show(cx);
                }
            }
            PLAYING => {
                self.playback.playing = flag();
                let playing = self.playback.playing;
                self.steer(cx, |p| p.playing = playing);
            }
            LOOPING => {
                self.playback.looping = flag();
                let looping = self.playback.looping;
                self.steer(cx, |p| p.looping = looping);
            }
            MUTED => {
                self.playback.muted = flag();
                let muted = self.playback.muted;
                self.steer(cx, |p| p.muted = muted);
            }
            VOLUME => {
                self.playback.volume = float().clamp(0.0, 1.0);
                let volume = self.playback.volume;
                self.steer(cx, |p| p.volume = volume);
            }
            RATE => {
                self.playback.rate = float().clamp(0.25, 4.0);
                let rate = self.playback.rate;
                self.steer(cx, |p| p.rate = rate);
            }
            SKIP => {
                let count = value.as_int().unwrap_or_default();
                if let Some(before) = self.skip
                    && count != before
                {
                    self.skip_by(cx, count - before);
                }
                self.skip = Some(count);
            }
            LABEL => self.label = value.as_str().unwrap_or_default().to_owned(),
            _ => {}
        }
    }
}

/// Tells the view what the player reported.
fn report(
    events: &WidgetEvents,
    duration: &Cell<f64>,
    url: &str,
    notice: &Notice,
    states: &mut StateStore,
) {
    let cells: &mut dyn StateCells = states;
    match *notice {
        Notice::Video(status) => {
            let length = status.duration.map_or(0.0, |d| d.as_secs_f64());
            if (length - duration.get()).abs() > 0.05 {
                duration.set(length);
                events.fire(cells, DURATION_CHANGED, Value::Float(length));
            }
            let position = status.position.as_secs_f64();
            events.fire(cells, PROGRESS, Value::Float(position));
        }
        Notice::VideoPlaying(playing) => {
            events.fire(cells, PLAYING_CHANGED, Value::Int(i64::from(playing)));
        }
        Notice::VideoEnded => {
            events.fire(cells, ENDED, Value::Float(duration.get().max(0.0)));
        }
        Notice::AssetFailed => {
            events.fire(cells, FAILED, Value::str(url));
        }
        _ => {}
    }
}

/// What `url` names: the clip the app carries, a stream or file the
/// platform's player fetches, or a file.
fn source_of(url: &str) -> VideoSource {
    let url = url.trim();
    if url == BUILTIN {
        return viso::asset!("clip.mp4").into();
    }
    if url.contains("://") {
        return VideoSource::url(url);
    }
    VideoSource::file(url)
}

/// What shows once a video fails to open.
struct Failure;

impl Component for Failure {
    fn build(&self, cx: &mut BuildCx<'_>) {
        Component::build(
            &label("This video can't be played here")
                .font_size(15.0)
                .color(Rgba::new(1.0, 1.0, 1.0, 0.8)),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_names_its_source() {
        assert!(matches!(source_of("builtin:clip"), VideoSource::Bytes(_)));
        assert!(matches!(
            source_of(" https://example.com/a.m3u8 "),
            VideoSource::Url(_)
        ));
        assert!(matches!(
            source_of("content://media/external/video/42"),
            VideoSource::Url(_)
        ));
        assert!(matches!(source_of("/tmp/clip.mp4"), VideoSource::File(_)));
    }
}
