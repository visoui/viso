//! macOS and iOS: an `AVPlayer` whose item hands its pictures to an
//! `AVPlayerItemVideoOutput` as BGRA pixel buffers backed by IOSurfaces, which
//! a GPU samples where they lie and the CPU maps only to copy. Live
//! pictures an extension captures come the same way
//! ([`Frame::pixel_buffer`]).

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AnyThread, MainThreadMarker};
use objc2_av_foundation::{
    AVMediaCharacteristicContainsHDRVideo, AVMediaTypeAudio, AVPlayer, AVPlayerItem,
    AVPlayerItemStatus, AVPlayerItemVideoOutput, AVPlayerTimeControlStatus,
    AVVideoAllowWideColorKey, AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey,
    AVVideoColorPropertiesKey, AVVideoTransferFunction_Linear, AVVideoTransferFunctionKey,
    AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{CMTime, CMTimeFlags, kCMTimeZero};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_32BGRA, kCVPixelFormatType_64RGBAHalf,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use super::{Frame, Spilled, VideoError, VideoEvent, VideoInfo, VideoSource};

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
}

/// A picture the output handed over: a BGRA pixel buffer.
#[derive(Clone, Copy)]
pub(crate) struct Picture<'a>(&'a CVPixelBuffer);

impl std::fmt::Debug for Picture<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Picture")
    }
}

impl Picture<'_> {
    /// The IOSurface the buffer lies in, which the buffer keeps alive.
    pub(crate) fn external(&self, width: u32, height: u32) -> Option<viso_handle::ExternalImage> {
        let surface = CVPixelBufferGetIOSurface(Some(self.0))?;
        Some(viso_handle::ExternalImage::IoSurface {
            surface: objc2_core_foundation::CFRetained::as_ptr(&surface)
                .as_ptr()
                .cast(),
            width,
            height,
        })
    }

    /// Calls `f` with the buffer's rows mapped for reading and their stride;
    /// returns whether they could be mapped.
    pub(crate) fn read(&self, f: impl FnOnce(&[u8], usize)) -> bool {
        // SAFETY: the buffer is locked read-only around the read of its base
        // address and rows, which lie `stride` bytes apart for its height,
        // and unlocked after.
        unsafe {
            if CVPixelBufferLockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly) != 0 {
                return false;
            }
            let base = CVPixelBufferGetBaseAddress(self.0).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRow(self.0);
            let height = CVPixelBufferGetHeight(self.0);
            let read = NonNull::new(base).map(|base| {
                f(
                    std::slice::from_raw_parts(base.as_ptr(), stride * height),
                    stride,
                );
            });
            CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly);
            read.is_some()
        }
    }

    /// The buffer's texels: BGRA, or half floats of linear light for an HDR
    /// video, as the output was asked for.
    pub(crate) fn layout(&self) -> super::PixelLayout {
        if CVPixelBufferGetPixelFormatType(self.0) == kCVPixelFormatType_64RGBAHalf {
            super::PixelLayout::Rgba16Float
        } else {
            super::PixelLayout::Bgra8
        }
    }

    /// The brightest an HDR video's light reaches, relative to SDR white.
    pub(crate) fn peak(&self) -> Option<f32> {
        (self.layout() == super::PixelLayout::Rgba16Float).then_some(HDR_PEAK)
    }
}

/// The light an HDR video's half floats reach: AVFoundation's linear output
/// stands 1 for HDR's reference white, as SDR white does, and content is
/// taken to reach its usual peak.
const HDR_PEAK: f32 = viso_handle::hdr::HDR_PEAK_NITS / viso_handle::hdr::SDR_WHITE_NITS;

/// Where the player is in opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Loading,
    Ready,
    Failed,
}

pub(crate) type Player = Movie;

/// A movie: an `AVPlayer` of one item, its pictures through the item's
/// output.
pub(crate) struct Movie {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    output: Retained<AVPlayerItemVideoOutput>,
    /// The file bytes were written to, removed with the player.
    _spilled: Option<Spilled>,
    status: Status,
    /// Whether it was asked to play and has not ended since.
    wants_play: bool,
    rate: f32,
    looping: bool,
    /// Whether it last played to its end.
    ended: bool,
    /// Whether it last waited for data.
    waiting: bool,
    /// The picture last returned, kept until the next.
    held: Option<Retained<CVPixelBuffer>>,
    held_time: Duration,
    /// Where the last seek asked for goes, how many have been asked for,
    /// and the number of the last the player has finished (or dropped for
    /// a later one): until it has, the player is where it is going.
    target: Duration,
    seeks: u64,
    settled: Arc<AtomicU64>,
}

impl Movie {
    pub(crate) fn open(source: &VideoSource) -> Result<Movie, VideoError> {
        let mtm = MainThreadMarker::new().ok_or(VideoError::WrongThread)?;
        let (url, spilled) = match source {
            VideoSource::File(path) => (file_url(path)?, None),
            VideoSource::Url(url) => {
                let url = NSURL::URLWithString(&NSString::from_str(url))
                    .ok_or_else(|| VideoError::Open(format!("`{url}` is not a URL")))?;
                (url, None)
            }
            VideoSource::Bytes(bytes) => spill(bytes)?,
            VideoSource::Static(bytes) => spill(bytes)?,
            VideoSource::Camera(_) | VideoSource::Live(_) => return Err(VideoError::Unsupported),
        };
        // SAFETY: each call is made on the main thread with live objects,
        // as AVFoundation documents them; the dictionary's keys are the
        // CoreVideo attribute names, toll-free bridged to `NSString`.
        unsafe {
            let item = AVPlayerItem::playerItemWithURL(&url, mtm);
            let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                AVPlayerItemVideoOutput::alloc(),
                Some(&bgra_attributes()),
            );
            item.addOutput(&output);
            let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
            Ok(Movie {
                player,
                item,
                output,
                _spilled: spilled,
                status: Status::Loading,
                wants_play: false,
                rate: 1.0,
                looping: false,
                ended: false,
                waiting: false,
                held: None,
                held_time: Duration::ZERO,
                target: Duration::ZERO,
                seeks: 0,
                settled: Arc::new(AtomicU64::new(0)),
            })
        }
    }

    pub(crate) fn poll(&mut self) -> Option<VideoEvent> {
        // SAFETY: reads and writes of the player's and item's properties on
        // the thread that made them.
        unsafe {
            match self.status {
                Status::Failed => None,
                Status::Loading => match self.item.status() {
                    AVPlayerItemStatus::ReadyToPlay => {
                        self.status = Status::Ready;
                        self.show_hdr();
                        if self.wants_play {
                            self.player.setRate(self.rate);
                        } else {
                            // A paused player shows its first picture.
                            self.seek(Duration::ZERO);
                        }
                        Some(VideoEvent::Ready(self.info()))
                    }
                    AVPlayerItemStatus::Failed => {
                        self.status = Status::Failed;
                        Some(VideoEvent::Failed(VideoError::Open(self.error())))
                    }
                    _ => None,
                },
                Status::Ready => {
                    if self.item.status() == AVPlayerItemStatus::Failed {
                        self.status = Status::Failed;
                        return Some(VideoEvent::Failed(VideoError::Play(self.error())));
                    }
                    let control = self.player.timeControlStatus();
                    if self.wants_play
                        && control == AVPlayerTimeControlStatus::Paused
                        && self.at_end()
                    {
                        if self.looping {
                            self.seek(Duration::ZERO);
                            self.player.setRate(self.rate);
                            return None;
                        }
                        self.wants_play = false;
                        self.ended = true;
                        return Some(VideoEvent::Ended);
                    }
                    let waiting = self.wants_play
                        && control == AVPlayerTimeControlStatus::WaitingToPlayAtSpecifiedRate;
                    if waiting != self.waiting {
                        self.waiting = waiting;
                        return Some(VideoEvent::Waiting(waiting));
                    }
                    None
                }
            }
        }
    }

    /// An HDR video's pictures come as half floats of linear light, its
    /// highlights and wide colors kept, for a surface that shows them: its
    /// output is swapped for one that converts to that.
    fn show_hdr(&mut self) {
        // SAFETY: reads of the ready item's tracks and a swap of its output,
        // on the thread that made them; the dictionaries' keys are the
        // AVFoundation and CoreVideo names they stand for.
        unsafe {
            let Some(hdr) = AVMediaCharacteristicContainsHDRVideo else {
                return;
            };
            let tracks = self.item.tracks();
            let is_hdr = tracks
                .iter()
                .filter_map(|t| t.assetTrack())
                .any(|t| t.hasMediaCharacteristic(hdr));
            let Some(settings) = is_hdr.then(linear_settings).flatten() else {
                return;
            };
            let output = AVPlayerItemVideoOutput::initWithOutputSettings(
                AVPlayerItemVideoOutput::alloc(),
                Some(&settings),
            );
            self.item.removeOutput(&self.output);
            self.item.addOutput(&output);
            self.output = output;
        }
    }

    pub(crate) fn frame(&mut self) -> Option<Frame<'_>> {
        if self.status != Status::Ready {
            return None;
        }
        // SAFETY: the output belongs to the player's item; a pixel buffer it
        // hands over is retained by `Retained` until the next replaces it.
        unsafe {
            let now = self.item_now();
            if !self.output.hasNewPixelBufferForItemTime(now) {
                return None;
            }
            let mut shown = now;
            let buffer = self
                .output
                .copyPixelBufferForItemTime_itemTimeForDisplay(now, &mut shown)?;
            let format = CVPixelBufferGetPixelFormatType(&buffer);
            if format != kCVPixelFormatType_32BGRA && format != kCVPixelFormatType_64RGBAHalf {
                return None;
            }
            self.held_time = seconds(shown).unwrap_or(self.held_time);
            self.held = Some(buffer);
        }
        let buffer = self.held.as_deref()?;
        Some(Frame::native_picture(
            CVPixelBufferGetWidth(buffer) as u32,
            CVPixelBufferGetHeight(buffer) as u32,
            self.held_time,
            Picture(buffer),
        ))
    }

    pub(crate) fn play(&mut self) {
        if self.ended {
            self.ended = false;
            self.seek(Duration::ZERO);
        }
        self.wants_play = true;
        if self.status == Status::Ready {
            // SAFETY: a rate change of the player on its thread.
            unsafe { self.player.setRate(self.rate) };
        }
    }

    pub(crate) fn pause(&mut self) {
        self.wants_play = false;
        self.waiting = false;
        // SAFETY: a pause of the player on its thread.
        unsafe { self.player.pause() };
    }

    pub(crate) fn seek(&mut self, time: Duration) {
        self.ended = false;
        self.seeks += 1;
        self.target = time;
        let (seek, settled) = (self.seeks, Arc::clone(&self.settled));
        let done = RcBlock::new(move |_: Bool| {
            settled.fetch_max(seek, Ordering::Release);
        });
        // SAFETY: a seek of the player on its thread, exact to the frame;
        // its completion only stores to an atomic, from whichever queue.
        unsafe {
            let to = CMTime::with_seconds(time.as_secs_f64(), 600);
            self.player
                .seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                    to,
                    kCMTimeZero,
                    kCMTimeZero,
                    &done,
                );
        }
    }

    pub(crate) fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
        if self.wants_play && self.status == Status::Ready {
            // SAFETY: a rate change of the player on its thread.
            unsafe { self.player.setRate(rate) };
        }
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        // SAFETY: a volume change of the player on its thread.
        unsafe { self.player.setVolume(volume) };
    }

    pub(crate) fn set_muted(&mut self, muted: bool) {
        // SAFETY: a mute of the player on its thread.
        unsafe { self.player.setMuted(muted) };
    }

    pub(crate) fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// Where it is: where a seek goes until the player is there, then its
    /// item's clock. The clock is read from the item's timebase, which
    /// never waits; the player's own time waits on it while a stream loads.
    pub(crate) fn position(&self) -> Duration {
        if self.settled.load(Ordering::Acquire) < self.seeks {
            return self.target;
        }
        // SAFETY: a read of the item's clock through its output, on the
        // player's thread.
        seconds(unsafe { self.item_now() }).unwrap_or(self.target)
    }

    /// The item's time now, by its timebase.
    ///
    /// # Safety
    ///
    /// On the player's thread.
    unsafe fn item_now(&self) -> CMTime {
        // SAFETY: a conversion through the output's view of the item's
        // timebase, as the caller promises.
        unsafe {
            self.output
                .itemTimeForMachAbsoluteTime(mach_absolute_time() as i64)
        }
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.wants_play
    }

    /// What the item knows of its video once ready.
    ///
    /// # Safety
    ///
    /// On the item's thread, once it is ready.
    unsafe fn info(&self) -> VideoInfo {
        // SAFETY: reads of the ready item and its tracks, as the caller
        // promises.
        unsafe {
            let size = self.item.presentationSize();
            let mut frame_rate = None;
            let mut audio = false;
            for track in self.item.tracks().iter() {
                let Some(asset) = track.assetTrack() else {
                    continue;
                };
                let kind = asset.mediaType();
                if AVMediaTypeAudio.is_some_and(|a| *kind == *a) {
                    audio = true;
                } else if frame_rate.is_none() && asset.nominalFrameRate() > 0.0 {
                    frame_rate = Some(asset.nominalFrameRate());
                }
            }
            let duration = seconds(self.item.duration());
            VideoInfo {
                width: size.width.round() as u32,
                height: size.height.round() as u32,
                duration,
                frame_rate,
                audio,
                seekable: duration.is_some() && self.item.seekableTimeRanges().count() > 0,
                facing: None,
            }
        }
    }

    /// Whether the player stands at its item's end.
    ///
    /// # Safety
    ///
    /// On the player's thread.
    unsafe fn at_end(&self) -> bool {
        // SAFETY: a read of the item's duration, as the caller promises.
        match unsafe { seconds(self.item.duration()) } {
            Some(end) => self.position() + Duration::from_millis(1) >= end,
            None => false,
        }
    }

    /// The item's error, described.
    ///
    /// # Safety
    ///
    /// On the item's thread.
    unsafe fn error(&self) -> String {
        // SAFETY: a read of the item's error, as the caller promises.
        unsafe { self.item.error() }
            .map(|e| e.localizedDescription().to_string())
            .unwrap_or_else(|| "the player failed".to_owned())
    }
}

impl Drop for Movie {
    fn drop(&mut self) {
        // SAFETY: the player stops and its output leaves the item on the
        // thread that made them.
        unsafe {
            self.player.pause();
            self.item.removeOutput(&self.output);
            self.player.replaceCurrentItemWithPlayerItem(None);
        }
    }
}

/// A time in seconds; `None` for one invalid, indefinite or negative.
fn seconds(time: CMTime) -> Option<Duration> {
    if !time.flags.contains(CMTimeFlags::Valid) || time.flags.contains(CMTimeFlags::Indefinite) {
        return None;
    }
    // SAFETY: a pure conversion of a valid time.
    let s = unsafe { time.seconds() };
    (s.is_finite() && s >= 0.0).then(|| Duration::from_secs_f64(s))
}

/// `bytes` written to a file of their own, and its URL.
fn spill(bytes: &[u8]) -> Result<(Retained<NSURL>, Option<Spilled>), VideoError> {
    let spilled = Spilled::new(bytes).map_err(|e| VideoError::Open(e.to_string()))?;
    Ok((file_url(spilled.path())?, Some(spilled)))
}

fn file_url(path: &std::path::Path) -> Result<Retained<NSURL>, VideoError> {
    let path = path
        .to_str()
        .ok_or_else(|| VideoError::Open(format!("`{}` is not UTF-8", path.display())))?;
    Ok(NSURL::fileURLWithPath(&NSString::from_str(path)))
}

/// Pixel buffers in BGRA, backed by IOSurfaces Metal can sample.
fn bgra_attributes() -> Retained<NSDictionary<NSString, AnyObject>> {
    let key = |name: &'static CFString| -> &'static NSString {
        // SAFETY: CoreVideo's attribute names are constant `CFString`s,
        // toll-free bridged to `NSString`.
        unsafe { &*(name as *const CFString).cast::<NSString>() }
    };
    let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
    let metal = NSNumber::new_bool(true);
    let surface = NSDictionary::<NSString, AnyObject>::new();
    // SAFETY: the statics are CoreVideo's, alive for the program.
    let keys = unsafe {
        [
            key(kCVPixelBufferPixelFormatTypeKey),
            key(kCVPixelBufferMetalCompatibilityKey),
            key(kCVPixelBufferIOSurfacePropertiesKey),
        ]
    };
    let values: [&AnyObject; 3] = [&format, &metal, &surface];
    NSDictionary::from_slices(&keys, &values)
}

/// Pixel buffers of half floats, linear light in sRGB's primaries past
/// `[0, 1]` (AVFoundation's extended linear), backed by IOSurfaces Metal can
/// sample; `None` where the system has no linear transfer to convert to.
fn linear_settings() -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
    let key = |name: &'static CFString| -> &'static NSString {
        // SAFETY: CoreVideo's attribute names are constant `CFString`s,
        // toll-free bridged to `NSString`.
        unsafe { &*(name as *const CFString).cast::<NSString>() }
    };
    // SAFETY: the statics are AVFoundation's, alive for the program; each
    // is `None` on a system without it.
    let (linear, primaries, matrix, keys) = unsafe {
        (
            AVVideoTransferFunction_Linear?,
            AVVideoColorPrimaries_ITU_R_709_2?,
            AVVideoYCbCrMatrix_ITU_R_709_2?,
            [
                AVVideoColorPrimariesKey?,
                AVVideoTransferFunctionKey?,
                AVVideoYCbCrMatrixKey?,
            ],
        )
    };
    let values: [&AnyObject; 3] = [primaries, linear, matrix];
    let color = NSDictionary::from_slices(&keys, &values);
    let format = NSNumber::new_u32(kCVPixelFormatType_64RGBAHalf);
    let yes = NSNumber::new_bool(true);
    let surface = NSDictionary::<NSString, AnyObject>::new();
    // SAFETY: as above.
    let keys = unsafe {
        [
            key(kCVPixelBufferPixelFormatTypeKey),
            key(kCVPixelBufferMetalCompatibilityKey),
            key(kCVPixelBufferIOSurfacePropertiesKey),
            AVVideoAllowWideColorKey?,
            AVVideoColorPropertiesKey?,
        ]
    };
    let values: [&AnyObject; 5] = [&format, &yes, &surface, &yes, &color];
    Some(NSDictionary::from_slices(&keys, &values))
}

impl<'a> Frame<'a> {
    /// The picture in `buffer`, a BGRA pixel buffer backed by an IOSurface
    /// (`kCVPixelBufferIOSurfacePropertiesKey`), shown at `time`: sampled in
    /// place, mapped only to be copied. It is valid while `buffer` is.
    pub fn pixel_buffer(buffer: &'a CVPixelBuffer, time: Duration) -> Frame<'a> {
        Frame::native_picture(
            CVPixelBufferGetWidth(buffer) as u32,
            CVPixelBufferGetHeight(buffer) as u32,
            time,
            Picture(buffer),
        )
    }
}
