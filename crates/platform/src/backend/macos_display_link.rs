//! A `CVDisplayLink` on a window's screen, beating the window's frames where
//! its view vends no display link of its own (before macOS 14).
//!
//! CoreVideo calls the output callback on a thread of its own, once a refresh
//! while the link runs. The callback stores when the refresh's frame will be
//! shown and signals a run loop source on the main run loop, in the common
//! modes, so it also fires inside a live resize's tracking loop. The source's
//! perform, on the main thread, hands the beat to the window. Beats coalesce:
//! the callback signals only once the main thread has taken the last one, so a
//! busy main thread never piles them up. Nothing on either side allocates.
//!
//! The link stops when a beat finds no frame waiting and starts again when a
//! redraw is asked for, and follows the window to another screen.

use std::cell::Cell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use objc2_app_kit::NSScreen;
use objc2_foundation::{NSNumber, NSString};

use super::{Shared, WindowId, window_beat};

type CVDisplayLinkRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CFStringRef = *const c_void;
type CVReturn = i32;
type CGDirectDisplayID = u32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CVSMPTETime {
    subframes: i16,
    subframe_divisor: i16,
    counter: u32,
    kind: u32,
    flags: u32,
    hours: i16,
    minutes: i16,
    seconds: i16,
    frames: i16,
}

/// A refresh as CoreVideo stamps it: `host_time` on the host clock, the
/// period in `video_time_scale` units.
#[repr(C)]
#[derive(Clone, Copy)]
struct CVTimeStamp {
    version: u32,
    video_time_scale: i32,
    video_time: i64,
    host_time: u64,
    rate_scalar: f64,
    video_refresh_period: i64,
    smpte_time: CVSMPTETime,
    flags: u64,
    reserved: u64,
}

type OutputCallback = extern "C" fn(
    CVDisplayLinkRef,
    *const CVTimeStamp,
    *const CVTimeStamp,
    u64,
    *mut u64,
    *mut c_void,
) -> CVReturn;

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVDisplayLinkCreateWithCGDisplay(
        display: CGDirectDisplayID,
        out: *mut CVDisplayLinkRef,
    ) -> CVReturn;
    fn CVDisplayLinkCreateWithActiveCGDisplays(out: *mut CVDisplayLinkRef) -> CVReturn;
    fn CVDisplayLinkSetOutputCallback(
        link: CVDisplayLinkRef,
        callback: Option<OutputCallback>,
        context: *mut c_void,
    ) -> CVReturn;
    fn CVDisplayLinkSetCurrentCGDisplay(
        link: CVDisplayLinkRef,
        display: CGDirectDisplayID,
    ) -> CVReturn;
    fn CVDisplayLinkStart(link: CVDisplayLinkRef) -> CVReturn;
    fn CVDisplayLinkStop(link: CVDisplayLinkRef) -> CVReturn;
    fn CVDisplayLinkRelease(link: CVDisplayLinkRef);
    fn CVGetCurrentHostTime() -> u64;
    fn CVGetHostClockFrequency() -> f64;
}

#[repr(C)]
struct CFRunLoopSourceContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> CFStringRef>,
    equal: Option<extern "C" fn(*const c_void, *const c_void) -> u8>,
    hash: Option<extern "C" fn(*const c_void) -> usize>,
    schedule: Option<extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
    cancel: Option<extern "C" fn(*mut c_void, CFRunLoopRef, CFStringRef)>,
    perform: Option<extern "C" fn(*mut c_void)>,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFStringRef;
    fn CFRunLoopGetMain() -> CFRunLoopRef;
    fn CFRunLoopSourceCreate(
        allocator: *const c_void,
        order: isize,
        context: *mut CFRunLoopSourceContext,
    ) -> CFRunLoopSourceRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
    fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
    fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    fn CFRelease(cf: *const c_void);
}

const CV_SUCCESS: CVReturn = 0;

/// What CoreVideo's thread writes and the main thread reads: the latest
/// refresh's output time and period, and whether a beat waits to be taken.
struct Ticks {
    /// The run loop source the callback signals, and the main run loop it
    /// wakes; both set before the link first starts and kept until it is
    /// stopped for good.
    source: Cell<CFRunLoopSourceRef>,
    main_loop: CFRunLoopRef,
    /// A beat was stored and not yet taken.
    fired: AtomicBool,
    /// When the refresh's frame will be shown, on the host clock.
    host_time: AtomicU64,
    /// The refresh period in seconds, as `f64` bits.
    period: AtomicU64,
}

/// The link, its source and the window they beat. The Rc's address is the
/// source's `info`, `ticks` the callback's context.
struct Beat {
    ticks: Ticks,
    link: Cell<CVDisplayLinkRef>,
    running: Cell<bool>,
    /// Beats in a row nothing waited on.
    idle: Cell<u8>,
    window: WindowId,
    shared: Shared,
}

/// A window's `CVDisplayLink`. Clones share it; it stops for good at
/// [`invalidate`](Self::invalidate) or when the last clone drops.
#[derive(Clone)]
pub(super) struct ScreenLink(Rc<Beat>);

impl ScreenLink {
    /// A stopped link on `screen`'s display (any active display when there
    /// is none) beating `window`; `None` when CoreVideo makes none.
    pub(super) fn new(
        screen: Option<&NSScreen>,
        window: WindowId,
        shared: &Shared,
    ) -> Option<ScreenLink> {
        // SAFETY: reading the main run loop has no preconditions.
        let main_loop = unsafe { CFRunLoopGetMain() };
        let beat = Rc::new(Beat {
            ticks: Ticks {
                source: Cell::new(std::ptr::null_mut()),
                main_loop,
                fired: AtomicBool::new(false),
                host_time: AtomicU64::new(0),
                period: AtomicU64::new(0),
            },
            link: Cell::new(std::ptr::null_mut()),
            running: Cell::new(false),
            idle: Cell::new(0),
            window,
            shared: shared.clone(),
        });
        let this = ScreenLink(beat);
        let mut context = CFRunLoopSourceContext {
            version: 0,
            info: Rc::as_ptr(&this.0).cast_mut().cast(),
            retain: None,
            release: None,
            copy_description: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform),
        };
        // SAFETY: the context is fully initialized and copied by the call;
        // `info` stays valid until the source is invalidated, which
        // `invalidate` does before the `Beat` it names is freed.
        let source = unsafe { CFRunLoopSourceCreate(std::ptr::null(), 0, &mut context) };
        if source.is_null() {
            return None;
        }
        this.0.ticks.source.set(source);
        // SAFETY: `source` is a live source and the main run loop accepts
        // sources from the main thread, where this runs.
        unsafe { CFRunLoopAddSource(main_loop, source, kCFRunLoopCommonModes) };
        let mut link: CVDisplayLinkRef = std::ptr::null_mut();
        // SAFETY: `link` is a live out-pointer for the created link.
        let on_screen = screen.and_then(display_of).is_some_and(|display| unsafe {
            CVDisplayLinkCreateWithCGDisplay(display, &mut link) == CV_SUCCESS
        });
        // SAFETY: as above.
        if !on_screen && unsafe { CVDisplayLinkCreateWithActiveCGDisplays(&mut link) } != CV_SUCCESS
        {
            return None;
        }
        if link.is_null() {
            return None;
        }
        this.0.link.set(link);
        // SAFETY: the context is `ticks`, which lives in the `Beat` until
        // `invalidate` has stopped the link; `CVDisplayLinkStop` returns
        // only once no callback runs, so none reads it after.
        let set = unsafe {
            CVDisplayLinkSetOutputCallback(
                link,
                Some(output),
                (&raw const this.0.ticks).cast_mut().cast(),
            )
        };
        (set == CV_SUCCESS).then_some(this)
    }

    /// Beat again, at the next refresh, if stopped.
    pub(super) fn resume(&self) {
        let beat = &self.0;
        let link = beat.link.get();
        if beat.running.get() || link.is_null() {
            return;
        }
        // A beat stored before the link last stopped is stale: the next one
        // the link stamps is the frame's.
        beat.ticks.fired.store(false, Ordering::Release);
        beat.idle.set(0);
        // SAFETY: `link` is the live link this owns.
        if unsafe { CVDisplayLinkStart(link) } == CV_SUCCESS {
            beat.running.set(true);
        }
    }

    /// Follow the window onto `screen`'s display.
    pub(super) fn set_screen(&self, screen: &NSScreen) {
        let link = self.0.link.get();
        if let (Some(display), false) = (display_of(screen), link.is_null()) {
            // SAFETY: `link` is the live link this owns; CoreVideo retargets
            // a running link at its next refresh.
            unsafe { CVDisplayLinkSetCurrentCGDisplay(link, display) };
        }
    }

    /// Stop beating for good, releasing the link and the source.
    pub(super) fn invalidate(&self) {
        self.0.invalidate();
    }
}

impl Beat {
    fn stop(&self) {
        let link = self.link.get();
        if self.running.replace(false) && !link.is_null() {
            // SAFETY: `link` is the live link this owns. The call returns once
            // CoreVideo's thread runs no callback, which never waits on the
            // main thread, so it cannot deadlock.
            unsafe { CVDisplayLinkStop(link) };
        }
    }

    fn invalidate(&self) {
        self.stop();
        let link = self.link.replace(std::ptr::null_mut());
        if !link.is_null() {
            // SAFETY: the link is stopped, so no callback reads `ticks`; this
            // releases the one reference its creation returned.
            unsafe { CVDisplayLinkRelease(link) };
        }
        let source = self.ticks.source.replace(std::ptr::null_mut());
        if !source.is_null() {
            // SAFETY: on the main thread, where the source's perform runs, so
            // none is running past this point but the caller's own; the run
            // loop keeps its own reference while it performs. This releases
            // the one reference its creation returned.
            unsafe {
                CFRunLoopSourceInvalidate(source);
                CFRelease(source);
            }
        }
    }
}

impl Drop for Beat {
    fn drop(&mut self) {
        self.invalidate();
    }
}

/// The CoreGraphics display `screen` shows.
fn display_of(screen: &NSScreen) -> Option<CGDirectDisplayID> {
    let key = NSString::from_str("NSScreenNumber");
    let number = screen.deviceDescription().objectForKey(&key)?;
    let id = number.downcast::<NSNumber>().ok()?.unsignedIntValue();
    (id != 0).then_some(id)
}

/// CoreVideo's callback, on its own thread: store the refresh and signal the
/// main thread, unless a beat already waits there.
extern "C" fn output(
    _link: CVDisplayLinkRef,
    _now: *const CVTimeStamp,
    out: *const CVTimeStamp,
    _flags_in: u64,
    _flags_out: *mut u64,
    context: *mut c_void,
) -> CVReturn {
    // SAFETY: `context` is the `Ticks` set with the callback, alive until the
    // link is stopped (see `ScreenLink::new`); its fields read here are atomics
    // or written only before the link first starts. `out` is CoreVideo's
    // timestamp for this call.
    let (ticks, out) = unsafe { (&*context.cast::<Ticks>(), &*out) };
    let period = match out.video_time_scale {
        scale if scale > 0 => out.video_refresh_period as f64 / f64::from(scale),
        _ => 0.0,
    };
    ticks.host_time.store(out.host_time, Ordering::Relaxed);
    ticks.period.store(period.to_bits(), Ordering::Relaxed);
    if !ticks.fired.swap(true, Ordering::AcqRel) {
        let source = ticks.source.get();
        // SAFETY: the source lives until the link is stopped; signalling a
        // source and waking a run loop are safe from any thread.
        unsafe {
            CFRunLoopSourceSignal(source);
            CFRunLoopWakeUp(ticks.main_loop);
        }
    }
    CV_SUCCESS
}

/// The source's perform, on the main thread: hand the stored beat to the
/// window, and stop the link if it waited on none.
extern "C" fn perform(info: *mut c_void) {
    let info = info.cast_const().cast::<Beat>();
    // SAFETY: `info` is the address of the `Rc<Beat>` the source was made
    // for, which stays alive while the source can perform (it is invalidated
    // before the `Beat` is freed). Taking a reference of our own keeps the
    // `Beat` alive if the frame this beat runs closes the window.
    let beat = unsafe {
        Rc::increment_strong_count(info);
        Rc::from_raw(info)
    };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !beat.running.get() || !beat.ticks.fired.swap(false, Ordering::AcqRel) {
            return;
        }
        let host_time = beat.ticks.host_time.load(Ordering::Relaxed);
        let period = f64::from_bits(beat.ticks.period.load(Ordering::Relaxed));
        let waited = window_beat(&beat.shared, beat.window, || {
            // SAFETY: reading the host clock has no preconditions.
            let (now, frequency) = unsafe { (CVGetCurrentHostTime(), CVGetHostClockFrequency()) };
            let ahead = (host_time as f64 - now as f64) / frequency.max(1.0);
            crate::FrameTiming::ahead(ahead, period)
        });
        if waited {
            beat.idle.set(0);
        } else if super::spare_beat_spent(&beat.idle) {
            beat.stop();
        }
    }));
}
