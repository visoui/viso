//! A call's media: the peer connection, the sound and pictures this side
//! sends and those the other side does, and where the sound plays.

use viso_example_call_protocol::IceServer;
use viso_rtc::{AudioSource, Config, LocalAudio, Peer, RemoteAudio};

use crate::client::Capture;

/// The name the other side's pictures show under, for `Video` views of
/// `live:remote`.
#[cfg(feature = "video")]
pub(crate) const REMOTE: &str = "remote";

/// A call's peer connection and its tracks. Dropping it closes the call,
/// telling the other side.
pub(crate) struct Media {
    pub(crate) peer: Peer,
    mic: LocalAudio,
    heard: Option<RemoteAudio>,
    #[cfg(feature = "video")]
    video: Option<video::Video>,
    #[cfg(feature = "video")]
    seen: Option<video::Seen>,
    #[cfg(not(target_arch = "wasm32"))]
    _tone: Option<synthetic::Generator>,
}

impl Media {
    /// A peer connection through `ice`, sending the microphone's sound
    /// and, where `video`, the camera's pictures; or a tone and a test
    /// pattern, as `capture` says.
    pub(crate) fn start(
        ice: &[IceServer],
        video: bool,
        capture: Capture,
    ) -> viso_rtc::Result<Media> {
        let peer = Peer::new(config(ice))?;
        let source = match capture {
            Capture::Devices => AudioSource::Microphone,
            Capture::Synthetic => AudioSource::Samples,
        };
        let mic = peer.add_audio(source)?;
        #[cfg(not(target_arch = "wasm32"))]
        let tone = (capture == Capture::Synthetic).then(|| synthetic::tone(mic.clone()));
        #[cfg(feature = "video")]
        let video = if video {
            Some(video::Video::start(&peer, capture)?)
        } else {
            None
        };
        #[cfg(not(feature = "video"))]
        let _ = video;
        Ok(Media {
            peer,
            mic,
            heard: None,
            #[cfg(feature = "video")]
            video,
            #[cfg(feature = "video")]
            seen: None,
            #[cfg(not(target_arch = "wasm32"))]
            _tone: tone,
        })
    }

    /// Mutes this side's sound, or lets it go.
    pub(crate) fn set_muted(&self, muted: bool) {
        self.mic.set_muted(muted);
    }

    /// Holds the call, or takes it back: neither side heard meanwhile.
    pub(crate) fn set_held(&self, held: bool, muted: bool) {
        self.mic.set_muted(held || muted);
        if let Some(heard) = &self.heard {
            heard.set_muted(held);
        }
    }

    /// Sends the camera's pictures, or not; the track stays in the call.
    pub(crate) fn set_camera(&self, on: bool) {
        #[cfg(feature = "video")]
        if let Some(video) = &self.video {
            video.track.set_muted(!on);
        }
        #[cfg(not(feature = "video"))]
        let _ = on;
    }

    /// Sends no pictures at all: the other side takes none.
    pub(crate) fn drop_camera(&mut self) {
        #[cfg(feature = "video")]
        if let Some(video) = self.video.take() {
            video.track.set_paused(true);
        }
    }

    /// The other side's sound, playing.
    pub(crate) fn hear(&mut self, audio: RemoteAudio) {
        self.heard = Some(audio);
    }

    /// The other side's pictures, shown under [`REMOTE`]; whether this
    /// build shows pictures.
    pub(crate) fn see(&mut self, video: viso_rtc::RemoteVideo) -> bool {
        #[cfg(feature = "video")]
        {
            self.seen = Some(video::Seen::show(video));
            true
        }
        #[cfg(not(feature = "video"))]
        {
            let _ = video;
            false
        }
    }

    /// Whether the other side's pictures still come.
    pub(crate) fn seeing(&self) -> bool {
        #[cfg(feature = "video")]
        return self
            .seen
            .as_ref()
            .is_some_and(|seen| !seen.video.is_ended());
        #[cfg(not(feature = "video"))]
        false
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.peer.close();
    }
}

/// The call's setup: the servers the signaling server named.
fn config(ice: &[IceServer]) -> Config {
    let mut config = Config::new();
    for server in ice {
        let Some((first, rest)) = server.urls.split_first() else {
            continue;
        };
        let mut ice_server = viso_rtc::IceServer::new(first.clone());
        for url in rest {
            ice_server = ice_server.url(url.clone());
        }
        if let (Some(user), Some(credential)) = (&server.username, &server.credential) {
            ice_server = ice_server.credentials(user.clone(), credential.clone());
        }
        config = config.ice_server(ice_server);
    }
    config
}

#[cfg(feature = "video")]
mod video {
    use viso_rtc::{CameraFeed, LocalVideo, Peer, RemoteVideo, Showing, VideoInput};

    use super::REMOTE;
    use crate::client::Capture;

    /// The pictures this side sends: the camera's, or a test pattern.
    pub(super) struct Video {
        pub(super) track: LocalVideo,
        _feed: Option<CameraFeed>,
        #[cfg(not(target_arch = "wasm32"))]
        _pattern: Option<super::synthetic::Generator>,
    }

    impl Video {
        pub(super) fn start(peer: &Peer, capture: Capture) -> viso_rtc::Result<Video> {
            let track = peer.add_video(VideoInput::Pictures)?;
            let feed = (capture == Capture::Devices).then(|| track.send_camera());
            #[cfg(not(target_arch = "wasm32"))]
            let pattern =
                (capture == Capture::Synthetic).then(|| super::synthetic::pattern(track.clone()));
            Ok(Video {
                track,
                _feed: feed,
                #[cfg(not(target_arch = "wasm32"))]
                _pattern: pattern,
            })
        }
    }

    /// The other side's pictures, and their name held.
    pub(super) struct Seen {
        pub(super) video: RemoteVideo,
        _showing: Showing,
    }

    impl Seen {
        pub(super) fn show(video: RemoteVideo) -> Seen {
            let showing = video.show_as(REMOTE);
            Seen {
                video,
                _showing: showing,
            }
        }
    }
}

/// Media the app makes in place of the devices': a quiet tone with a
/// chime each second, and a moving test pattern.
#[cfg(not(target_arch = "wasm32"))]
mod synthetic {
    use std::f32::consts::TAU;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use viso_rtc::LocalAudio;

    /// The rate the tone is made at, and a block of it: 10 ms.
    const RATE: u32 = 48_000;
    const BLOCK: usize = RATE as usize / 100;

    /// A thread making media until dropped.
    pub(super) struct Generator {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Generator {
        /// Runs `each` every `period` on a thread of its own, with the
        /// count of runs so far, until dropped.
        fn every(
            name: &str,
            period: Duration,
            mut each: impl FnMut(u64) + Send + 'static,
        ) -> Generator {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let thread = std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    let start = Instant::now();
                    let mut n = 0u64;
                    while !stopped.load(Ordering::Relaxed) {
                        each(n);
                        n += 1;
                        let due = start + period * u32::try_from(n).unwrap_or(u32::MAX);
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                })
                .ok();
            Generator { stop, thread }
        }
    }

    impl Drop for Generator {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// A low hum with a chime the first eighth of each second, into
    /// `audio`.
    pub(super) fn tone(audio: LocalAudio) -> Generator {
        let second = RATE as usize;
        let mut block = vec![0.0f32; BLOCK];
        Generator::every("call-tone", Duration::from_millis(10), move |n| {
            for (i, sample) in block.iter_mut().enumerate() {
                let at = n as usize * BLOCK + i;
                // Within the second: whole hertz start each one in phase.
                let t = (at % second) as f32 / RATE as f32;
                let chime = if at % second < second / 8 {
                    0.25 * (TAU * 880.0 * t).sin()
                } else {
                    0.0
                };
                *sample = 0.04 * (TAU * 220.0 * t).sin() + chime;
            }
            audio.push(&block, RATE);
        })
    }

    #[cfg(feature = "video")]
    pub(super) fn pattern(video: viso_rtc::LocalVideo) -> Generator {
        use viso_rtc::{Pixels, VideoFrame};

        const W: usize = 640;
        const H: usize = 360;
        const FPS: u32 = 15;
        let mut bgra = vec![0u8; W * H * 4];
        Generator::every("call-pattern", Duration::from_secs(1) / FPS, move |n| {
            // Diagonal bands drifting, and a bar sweeping across once
            // every two seconds.
            let bar = (n as usize * W / (2 * FPS as usize)) % W;
            for (y, row) in bgra.as_chunks_mut::<{ W * 4 }>().0.iter_mut().enumerate() {
                for (x, texel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let band = ((x + y + n as usize * 4) / 40 % 6) as u8;
                    let lit = x.abs_diff(bar) < 12;
                    let level = if lit { 255 } else { 60 + band * 25 };
                    *texel = [level, level / 2 + 40, 255 - level / 2, 255];
                }
            }
            video.push(VideoFrame {
                width: W as u32,
                height: H as u32,
                pixels: Pixels::Bgra {
                    data: &bgra,
                    stride: W * 4,
                },
                time: Duration::from_secs(1) / FPS * u32::try_from(n).unwrap_or(u32::MAX),
            });
        })
    }
}

/// Where a call's sound plays, on a phone: the earpiece, the loudspeaker
/// or a headset. Elsewhere the system's default devices serve, and there
/// is no choice.
pub(crate) mod route {
    use viso_audio::RouteKind;

    /// Whether the device offers the loudspeaker and something else.
    pub(crate) fn choice() -> bool {
        let routes = viso_audio::routes();
        routes.iter().any(|r| r.kind == RouteKind::Speaker)
            && routes.iter().any(|r| r.kind != RouteKind::Speaker)
    }

    /// Whether the sound plays on the loudspeaker.
    pub(crate) fn on_speaker() -> bool {
        viso_audio::route().is_some_and(|r| r.kind == RouteKind::Speaker)
    }

    /// Plays the call on the loudspeaker, or else on a headset where one
    /// is connected, the earpiece where not.
    pub(crate) fn use_speaker(on: bool) {
        let routes = viso_audio::routes();
        let wanted: &[RouteKind] = if on {
            &[RouteKind::Speaker]
        } else {
            &[RouteKind::Bluetooth, RouteKind::Wired, RouteKind::Earpiece]
        };
        let pick = wanted
            .iter()
            .find_map(|kind| routes.iter().find(|r| r.kind == *kind));
        if let Some(route) = pick {
            let _ = viso_audio::set_route(route);
        }
    }
}
