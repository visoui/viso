//! Live pictures provided under a name: an extension provides a source,
//! a call's track or a shared screen, and a view plays it by its name
//! ([`VideoSource::Live`](super::VideoSource)), whichever comes first.
//!
//! A player opened before its name is provided waits for it; one whose name
//! is provided again plays the newer source, as a call's track does when the
//! next call begins.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::{Frame, LiveSource, VideoError, VideoEvent};

/// What opens a source provided under a name, each time a player plays it.
type Opener = Arc<dyn Fn() -> Result<Box<dyn LiveSource>, VideoError> + Send + Sync>;

/// A name's provision, for [`withdraw_live`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiveId(u64);

/// The sources provided, by name, each with its provision.
static PROVIDED: Mutex<Vec<(String, LiveId, Opener)>> = Mutex::new(Vec::new());

/// Counts provisions and withdrawals, for players to see a change without
/// taking the lock.
static CHANGES: AtomicU64 = AtomicU64::new(0);

fn provided() -> MutexGuard<'static, Vec<(String, LiveId, Opener)>> {
    PROVIDED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Provides `open` under `name`, for views to play as
/// [`VideoSource::Live`](super::VideoSource): each player of the name opens
/// its own source with it. Replaces what was provided under the name.
pub fn provide_live(
    name: impl Into<String>,
    open: impl Fn() -> Result<Box<dyn LiveSource>, VideoError> + Send + Sync + 'static,
) -> LiveId {
    let name = name.into();
    let id = LiveId(CHANGES.fetch_add(1, Ordering::Relaxed) + 1);
    let mut provided = provided();
    provided.retain(|(n, _, _)| *n != name);
    provided.push((name, id, Arc::new(open)));
    drop(provided);
    CHANGES.fetch_add(1, Ordering::Release);
    id
}

/// Takes back provision `id`, where it is still the one under its name.
/// Players of it play on until their source ends.
pub fn withdraw_live(id: LiveId) {
    let mut provided = provided();
    let before = provided.len();
    provided.retain(|(_, i, _)| *i != id);
    if provided.len() != before {
        CHANGES.fetch_add(1, Ordering::Release);
    }
}

/// The provision under `name`, if there is one.
fn find(name: &str) -> Option<(LiveId, Opener)> {
    provided()
        .iter()
        .find(|(n, _, _)| n == name)
        .map(|(_, id, open)| (*id, open.clone()))
}

/// A player's source of a name: the one provided under it last.
pub(crate) struct Named {
    name: String,
    /// The changes seen when it last looked.
    seen: u64,
    source: Option<(LiveId, Box<dyn LiveSource>)>,
    playing: bool,
    /// An opening that failed, to tell once.
    failed: Option<VideoError>,
}

impl Named {
    pub(crate) fn new(name: &str) -> Named {
        let mut named = Named {
            name: name.to_owned(),
            seen: u64::MAX,
            source: None,
            playing: false,
            failed: None,
        };
        named.look();
        named
    }

    /// Opens the source under its name where that changed since it last
    /// looked.
    fn look(&mut self) {
        let changes = CHANGES.load(Ordering::Acquire);
        if changes == self.seen {
            return;
        }
        self.seen = changes;
        let Some((id, open)) = find(&self.name) else {
            return;
        };
        if self.source.as_ref().is_some_and(|(at, _)| *at == id) {
            return;
        }
        match open() {
            Ok(mut source) => {
                if self.playing {
                    source.play();
                }
                self.source = Some((id, source));
                self.failed = None;
            }
            Err(error) => self.failed = Some(error),
        }
    }
}

impl LiveSource for Named {
    fn poll(&mut self) -> Option<VideoEvent> {
        self.look();
        if let Some(error) = self.failed.take() {
            return Some(VideoEvent::Failed(error));
        }
        self.source.as_mut()?.1.poll()
    }

    fn frame(&mut self) -> Option<Frame<'_>> {
        self.source.as_mut()?.1.frame()
    }

    fn play(&mut self) {
        self.playing = true;
        if let Some((_, source)) = &mut self.source {
            source.play();
        }
    }

    fn pause(&mut self) {
        self.playing = false;
        if let Some((_, source)) = &mut self.source {
            source.pause();
        }
    }

    fn is_playing(&self) -> bool {
        self.playing
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::{VideoInfo, VideoPlayer, VideoSource};
    use super::*;

    /// A source of one gray picture, `shade`, of 4 × 2.
    struct Gray {
        shade: u8,
        ready: bool,
        playing: bool,
        rows: Vec<u8>,
    }

    impl LiveSource for Gray {
        fn poll(&mut self) -> Option<VideoEvent> {
            (!std::mem::replace(&mut self.ready, true)).then_some(VideoEvent::Ready(VideoInfo {
                width: 4,
                height: 2,
                duration: None,
                frame_rate: None,
                audio: false,
                seekable: false,
                facing: None,
            }))
        }

        fn frame(&mut self) -> Option<Frame<'_>> {
            self.rows = vec![self.shade; 4 * 2 * 4];
            Some(Frame::rgba(4, 2, &self.rows, 16, Duration::ZERO))
        }

        fn play(&mut self) {
            self.playing = true;
        }

        fn pause(&mut self) {
            self.playing = false;
        }

        fn is_playing(&self) -> bool {
            self.playing
        }
    }

    fn gray(shade: u8) -> impl Fn() -> Result<Box<dyn LiveSource>, VideoError> + Send + Sync {
        move || {
            Ok(Box::new(Gray {
                shade,
                ready: false,
                playing: false,
                rows: Vec::new(),
            }))
        }
    }

    fn shade(player: &mut VideoPlayer) -> Option<u8> {
        let frame = player.frame()?;
        let mut rgba = Vec::new();
        frame.copy_rgba(&mut rgba).then_some(rgba[0])
    }

    #[test]
    fn a_view_plays_what_is_provided_under_a_name_whenever_it_comes() {
        // Opened before anything is provided, it waits.
        let source = VideoSource::Live("live-test-peer".into());
        let mut player = VideoPlayer::open(&source).unwrap();
        player.play();
        assert!(player.poll().is_none());
        assert!(shade(&mut player).is_none());

        let first = provide_live("live-test-peer", gray(10));
        assert!(matches!(player.poll(), Some(VideoEvent::Ready(_))));
        assert_eq!(shade(&mut player), Some(10));
        assert!(player.is_playing());

        // Provided again, the newer source plays.
        let second = provide_live("live-test-peer", gray(20));
        assert!(matches!(player.poll(), Some(VideoEvent::Ready(_))));
        assert_eq!(shade(&mut player), Some(20));

        // The older provision is no longer the name's: taking it back does
        // nothing; taking back the newer leaves its players playing.
        withdraw_live(first);
        assert!(find("live-test-peer").is_some());
        withdraw_live(second);
        assert!(find("live-test-peer").is_none());
        assert!(player.poll().is_none());
        assert_eq!(shade(&mut player), Some(20));
    }
}
