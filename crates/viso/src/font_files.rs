//! The whole font files a web build's startup subsets wait for, fetched
//! once for every window.
//!
//! A web build embeds each packaged font file as its startup subset and
//! carries the whole file beside the page ([`PackagedFace::full`]). A window
//! that draws a glyph the subset has no outline for wants the file; it is
//! fetched once, with one request for the whole file, and every window's
//! shaper is served the same bytes, a window opened later included. Unless
//! the build turned prefetching off, every file is also fetched once the
//! first frame is drawn, so most text that was not in the static text finds
//! its glyphs already there.
//!
//! A fetch that fails is reported and tried again, waiting 1 s, then 2 s,
//! 4 s and so on up to 30 s between tries; the glyphs waiting for it draw
//! nothing meanwhile, keeping their advances.
//!
//! [`PackagedFace::full`]: viso_text::PackagedFace::full

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use viso_platform::LoopWaker;
use viso_text::PackagedFonts;

use crate::text_content::TextShaper;

/// One fetch of a whole font file.
pub(crate) type FileFetch = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>>>>;

/// Fetches whole font files: `fetch(url, attempt)` with `attempt` 0 first and
/// one more for each try after a failure, which waits before it fetches.
pub(crate) type FontFetch = Rc<dyn Fn(&'static str, u32) -> FileFetch>;

/// The wait before try `attempt` (1 for the first retry), in milliseconds.
pub(crate) fn backoff_millis(attempt: u32) -> u32 {
    1000u32
        .saturating_mul(1 << attempt.saturating_sub(1).min(5))
        .min(30_000)
}

/// The whole files of the session's startup subsets.
pub(crate) struct FontFiles {
    files: Vec<File>,
    fetch: Option<FontFetch>,
    prefetch: bool,
    /// Frames served so far: prefetching starts after the first.
    frames: u32,
    waker: Option<Waker>,
    /// Scratch for the files the windows want.
    wanted: Vec<u32>,
}

struct File {
    index: u32,
    url: &'static str,
    state: State,
    /// Tries that failed.
    failures: u32,
}

enum State {
    Idle,
    Fetching(FileFetch),
    Whole(Arc<[u8]>),
    /// Nothing can fetch it here.
    Unfetchable,
}

impl FontFiles {
    /// Files fetched with `fetch`; with none, the browser's on the web and
    /// nothing elsewhere.
    pub(crate) fn new(fetch: Option<FontFetch>) -> Self {
        Self {
            files: Vec::new(),
            fetch: fetch.or_else(platform_fetch),
            prefetch: false,
            frames: 0,
            waker: None,
            wanted: Vec::new(),
        }
    }

    /// The startup subsets of `fonts`, the session's packaged fonts.
    pub(crate) fn use_packaged(&mut self, fonts: &PackagedFonts) {
        self.files = fonts
            .startup_files()
            .map(|(index, url)| File {
                index,
                url,
                state: State::Idle,
                failures: 0,
            })
            .collect();
        self.prefetch = fonts.prefetch();
    }

    /// Start the fetches the windows' shapers want — and every other once
    /// past the first frame, when prefetching — and serve each shaper the
    /// files that arrived and it still waits for.
    pub(crate) fn serve<'t>(
        &mut self,
        texts: impl Iterator<Item = &'t mut TextShaper>,
        waker: &dyn Fn() -> LoopWaker,
    ) {
        if self.files.is_empty() {
            return;
        }
        if self.waker.is_none() {
            self.waker = Some(Waker::from(Arc::new(FetchWaker(waker()))));
        }
        let mut texts: Vec<&mut TextShaper> = texts.collect();
        for text in &mut texts {
            text.take_wanted_files(&mut self.wanted);
        }
        let prefetch = self.prefetch && self.frames > 0;
        self.frames = self.frames.saturating_add(1);
        for at in 0..self.files.len() {
            let wanted = self.wanted.contains(&self.files[at].index);
            if matches!(self.files[at].state, State::Idle) && (wanted || prefetch) {
                self.start(at);
            }
        }
        self.wanted.clear();
        self.poll();
        for file in &self.files {
            let State::Whole(bytes) = &file.state else {
                continue;
            };
            for text in &mut texts {
                if text.wants_whole_file(file.index) {
                    text.serve_whole_file(file.index, bytes);
                }
            }
        }
    }

    /// Poll the fetches in flight; `true` when one ended, so the windows
    /// are framed to take it.
    pub(crate) fn poll(&mut self) -> bool {
        let Some(waker) = self.waker.clone() else {
            return false;
        };
        let mut cx = Context::from_waker(&waker);
        let mut ended = false;
        let mut at = 0;
        while at < self.files.len() {
            let State::Fetching(fetch) = &mut self.files[at].state else {
                at += 1;
                continue;
            };
            let Poll::Ready(result) = fetch.as_mut().poll(&mut cx) else {
                at += 1;
                continue;
            };
            ended = true;
            match result {
                Ok(bytes) => {
                    self.files[at].state = State::Whole(bytes.into());
                    at += 1;
                }
                Err(why) => {
                    let file = &mut self.files[at];
                    file.failures += 1;
                    viso_platform::stdio::write(
                        viso_platform::stdio::Stream::Err,
                        format_args!(
                            "viso: cannot fetch the font file `{}` ({why}); its glyphs beyond \
                             the startup text draw blank, trying again in {} s\n",
                            file.url,
                            backoff_millis(file.failures) / 1000
                        ),
                    );
                    // Polled again at once, so its wait is under way.
                    self.start(at);
                }
            }
        }
        ended
    }

    fn start(&mut self, at: usize) {
        let file = &mut self.files[at];
        file.state = match &self.fetch {
            Some(fetch) => State::Fetching(fetch(file.url, file.failures)),
            None => {
                viso_platform::stdio::write(
                    viso_platform::stdio::Stream::Err,
                    format_args!(
                        "viso: the font file `{}` cannot be fetched on this target; its \
                         glyphs beyond the startup text draw blank\n",
                        file.url
                    ),
                );
                State::Unfetchable
            }
        };
    }
}

/// Wakes the loop for a fetch that can make progress.
struct FetchWaker(LoopWaker);

impl Wake for FetchWaker {
    fn wake(self: Arc<Self>) {
        self.0.wake();
    }
}

/// The browser's fetch, each retry after its backoff.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn platform_fetch() -> Option<FontFetch> {
    Some(Rc::new(|url, attempt| {
        Box::pin(async move {
            if attempt > 0 {
                viso_platform::browser::sleep(backoff_millis(attempt) as i32).await;
            }
            viso_platform::browser::fetch_bytes(url).await
        })
    }))
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn platform_fetch() -> Option<FontFetch> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_back_off_to_half_a_minute() {
        let waits: Vec<u32> = (1..=8).map(backoff_millis).collect();
        assert_eq!(waits, [1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
    }
}
