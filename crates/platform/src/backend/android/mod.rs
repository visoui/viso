//! Native Android backend (JNI + NDK).
//!
//! The process is started by `dev.viso.VisoActivity` (`crates/platform/
//! android/java`), which loads the app's shared library. The activity's UI
//! thread only forwards: every callback becomes a [`Msg`] in a process-wide
//! inbox and wakes the loop thread's `ALooper`. A loop thread is spawned by
//! the `nativeStart` that finds no run going on, attaches to the VM and calls
//! the app's `main`, so [`PlatformApp::run`] owns its loop like on the
//! desktop:
//! - frames come from `AChoreographer`, posted only while a redraw is pending
//!   and a surface exists; [`ControlFlow::Poll`] asks for one, so a frame the
//!   runtime holds pending is beaten even when nothing else asked;
//! - [`ControlFlow::WaitUntil`] and [`ControlFlow::Wait`] sleep in
//!   `ALooper_pollOnce`, which the inbox and the choreographer both wake;
//! - the surface is lent to the app between `surfaceChanged` and
//!   `surfaceDestroyed`. The activity waits in `surfaceDestroyed` until the
//!   loop has delivered [`RawEvent::SurfaceDestroyed`], so the GPU swapchain
//!   is gone before the system reclaims the window.
//!
//! The app has a single full-screen window, opened once the first surface
//! exists (that is when [`RawEvent::AppLaunched`] is delivered). When the
//! activity finishes the loop delivers `CloseRequested` and `WindowClosed`
//! and returns from `run`; when the app's `main` returns first, the activity
//! is finished for it.
//!
//! A run is the life of one loop thread, from `main`'s call to its return.
//! When the run said it left the process as it found it ([`run_ended`]),
//! the process outlives the activity, and the next launch starts a fresh
//! loop thread and `main` in it: a warm start. Its thread-locals are the new
//! thread's, and the inbox, the launch parameters and the activity slot are
//! set afresh.

mod access;
mod clipboard;
mod jni;
mod ndk;

pub(crate) use jni::launch_var;
pub use jni::with_activity;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_long, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use super::android_translate as translate;
use super::utf16::byte_offset;
use crate::accessibility::AccessRequest;
use crate::clipboard::{ClipboardReply, PasteReply};
use crate::control::{
    ControlFlow, EditMenuAction, InputKind, LogicalRect, PlatformError, TextEntry, WindowConfig,
    WindowId,
};
use crate::event::{
    AcceptCell, Appearance, ClipboardShortcut, ColorScheme, CursorIcon, DisplayFeature,
    DisplayFeatureKind, LogicalInsets, PointerButtons, PointerKind, RawEvent, RawImePreedit,
    RawKey, RawPointer, RawScroll, RawText, clipboard_shortcut,
};
use crate::handler::AppHandler;
use crate::locale;
use crate::menu::Menu;
use crate::{Instant, PlatformApp, RawWindowHandle, Window};

/// The only window's id.
const WINDOW: WindowId = WindowId(1);

// Cross-thread inbox.

/// A surface the activity lends the loop: an `ANativeWindow` reference the
/// value owns and releases on drop.
pub(super) struct Surface {
    window: *mut ndk::ANativeWindow,
    size: (u32, u32),
    /// Which surface the activity handed over, counting from 1.
    serial: u64,
}

/// The serial of the last surface the activity handed over.
static SURFACES: AtomicU64 = AtomicU64::new(0);
/// The serial of the last surface the activity said is destroyed: no frame
/// is drawn to it or to an earlier one, whether or not the loop has heard.
static LOST: AtomicU64 = AtomicU64::new(0);

/// The next surface's serial.
pub(super) fn surface_serial() -> u64 {
    SURFACES.fetch_add(1, Ordering::AcqRel) + 1
}

/// The surface handed over last is destroyed: frames to it stop at once.
pub(super) fn surface_lost() {
    LOST.store(SURFACES.load(Ordering::Acquire), Ordering::Release);
}

// SAFETY: `ANativeWindow` references are thread-safe reference counts; the
// value is only ever used by one thread at a time.
unsafe impl Send for Surface {}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: `window` carries the reference `ANativeWindow_fromSurface`
        // took for this value, released exactly once here.
        unsafe { ndk::ANativeWindow_release(self.window) };
    }
}

/// One `MotionEvent` sample batch: per pointer its id, `[x, y, pressure]`
/// in pixels, and tool type.
pub(super) struct Touch {
    pub action: i32,
    pub action_index: usize,
    pub ids: Vec<i32>,
    pub samples: Vec<f32>,
    pub tools: Vec<i32>,
    pub buttons: i32,
    pub meta: i32,
}

/// What the activity tells the loop.
pub(super) enum Msg {
    Surface(Surface),
    SurfaceDestroyed,
    Redraw,
    Visible(bool),
    Focus(bool),
    /// System bars + cutout, and the keyboard's height, in pixels.
    LogicalInsets {
        bars: [i32; 4],
        ime: i32,
    },
    Config {
        density: f64,
        appearance: i32,
        font_scale: f32,
        locale: String,
    },
    /// The display cutouts' bounding rects, `[left, top, right, bottom]` in
    /// px.
    Cutouts(Vec<[i32; 4]>),
    LowMemory,
    Touch(Touch),
    /// A captured mouse's motion, in pixels.
    Motion([f32; 2]),
    /// The mouse was captured for relative motion, or let go.
    PointerCapture(bool),
    /// Mouse wheel / touchpad scroll at `at`, in pixels.
    Scroll {
        at: [f32; 2],
        delta: [f32; 2],
        meta: i32,
    },
    Key {
        code: i32,
        pressed: bool,
        repeat: bool,
        meta: i32,
        /// `KeyEvent.getUnicodeChar(0)`: what the key types unmodified.
        base: i32,
        text: Option<String>,
    },
    /// A composition, its caret, clauses and the clause being converted,
    /// UTF-16 within the text.
    Preedit {
        text: String,
        caret_utf16: usize,
        clauses: Vec<(usize, usize)>,
        selected: Option<(usize, usize)>,
    },
    Commit(String),
    /// An input method's edit of the text around the caret.
    ImeEdit(crate::ImeEdit),
    /// A fill service filled the fields of these virtual ids.
    Fill(Vec<(i32, String)>),
    /// A context-menu edit: copy 0, cut 1, paste 2.
    Edit(i32),
    /// A drag from another app moved over the view at `at`, in pixels,
    /// offering `kinds` (text 1, link 2, files 4), or left it.
    Drag {
        leave: bool,
        at: [f32; 2],
        kinds: i32,
    },
    /// The drag was let go at `at`, in pixels, holding these.
    Drop {
        at: [f32; 2],
        text: Option<String>,
        link: Option<String>,
        files: Vec<std::path::PathBuf>,
    },
    /// The shell read the clipboard for paste `id`: the app's own copy
    /// (`own`), or `data`.
    Paste {
        id: i64,
        own: bool,
        data: crate::ClipboardData,
    },
    /// An assistive technology's request.
    Access(AccessRequest),
    /// The activity was started, or started again, to view this URL.
    OpenUrl(String),
    /// The activity was started, or started again, to open these files:
    /// copies in the app's cache.
    OpenFiles(Vec<std::path::PathBuf>),
    /// The activity was started, or started again, for this shortcut.
    Shortcut(String),
    /// The system recreated the activity: a new host view.
    Recreated,
    Destroy,
    /// A [`LoopWaker`](crate::LoopWaker) kick.
    Wake,
    /// Gamepad `id` (an input device id) connected or changed.
    PadAdded {
        id: i32,
        name: String,
        rumble: bool,
    },
    PadRemoved(i32),
    PadKey {
        id: i32,
        code: i32,
        pressed: bool,
    },
    PadMotion {
        id: i32,
        axes: crate::gamepad::android::Axes,
    },
}

/// The loop thread's looper, set once it has one.
#[derive(Clone, Copy)]
struct Looper(*mut ndk::ALooper);

// SAFETY: `ALooper_wake` is documented as callable from any thread; that is
// the only use other threads make of the pointer.
unsafe impl Send for Looper {}

struct Inbox {
    msgs: VecDeque<(Msg, Option<u64>)>,
    looper: Option<Looper>,
    /// The last ticket handed to a waiting sender, and the last the loop
    /// finished.
    issued: u64,
    handled: u64,
    /// A run has started in the process.
    started: bool,
    /// The run's loop thread has ended; nothing reads the inbox until the
    /// next run starts.
    done: bool,
}

static INBOX: Mutex<Inbox> = Mutex::new(Inbox {
    msgs: VecDeque::new(),
    looper: None,
    issued: 0,
    handled: 0,
    started: false,
    done: false,
});
static HANDLED: Condvar = Condvar::new();

/// The run that ended last left the process as it found it, so the process
/// may outlive the activity and host the next run.
static REUSABLE: AtomicBool = AtomicBool::new(false);

fn inbox() -> MutexGuard<'static, Inbox> {
    INBOX.lock().unwrap_or_else(|e| e.into_inner())
}

fn wake(inbox: &Inbox) {
    if let Some(Looper(looper)) = inbox.looper {
        // SAFETY: see `Looper`; the looper was acquired and is never
        // released.
        unsafe { ndk::ALooper_wake(looper) };
    }
}

/// Queue `event`, a URL or files to open, or keep it for the launch when
/// the app has not launched yet.
fn open(event: RawEvent) {
    if LOOP.with(|l| l.launched.get()) {
        push(event);
    } else {
        LOOP.with(|l| l.early_opens.borrow_mut().push(event));
    }
}

/// Queue `msg` for the loop thread.
pub(super) fn send(msg: Msg) {
    let mut inbox = inbox();
    if inbox.done {
        return;
    }
    inbox.msgs.push_back((msg, None));
    wake(&inbox);
}

/// Queue `msg` and wait (at most `timeout`) until the loop has handled it
/// and delivered what it raised; whether it did in time (or the loop has
/// ended).
pub(super) fn send_and_wait(msg: Msg, timeout: Duration) -> bool {
    let mut inbox = inbox();
    if inbox.done {
        return true;
    }
    inbox.issued += 1;
    let ticket = inbox.issued;
    inbox.msgs.push_back((msg, Some(ticket)));
    wake(&inbox);
    let (inbox, _) = HANDLED
        .wait_timeout_while(inbox, timeout, |i| i.handled < ticket && !i.done)
        .unwrap_or_else(|e| e.into_inner());
    inbox.handled >= ticket || inbox.done
}

/// Wait (at most `timeout`) until the loop thread has ended: the app's
/// `main` returned, so its teardown ran. Whether it did in time.
pub(super) fn wait_done(timeout: Duration) -> bool {
    let inbox = inbox();
    let (inbox, _) = HANDLED
        .wait_timeout_while(inbox, timeout, |i| !i.done)
        .unwrap_or_else(|e| e.into_inner());
    inbox.done
}

/// Queue `recreated`, what a recreated activity tells the run going on,
/// and say `true`; or, with no run going on, ready the inbox for a fresh one
/// and say `false`. One decision under the inbox's lock, so a run that ends
/// meanwhile is either handed the messages (and drops them) or not counted.
pub(super) fn continue_run(recreated: Vec<Msg>) -> bool {
    let mut inbox = inbox();
    if inbox.started && !inbox.done {
        inbox
            .msgs
            .extend(recreated.into_iter().map(|msg| (msg, None)));
        wake(&inbox);
        return true;
    }
    inbox.started = true;
    inbox.done = false;
    inbox.msgs.clear();
    inbox.looper = None;
    inbox.handled = inbox.issued;
    REUSABLE.store(false, Ordering::Release);
    DROP_ANSWER.store(0, Ordering::Release);
    false
}

/// The app's run ended, leaving the process as it found it: finishing the
/// activity keeps the process for the next launch.
pub(crate) fn run_ended() {
    REUSABLE.store(true, Ordering::Release);
}

/// Whether the run that ended last left the process reusable.
pub(super) fn reusable() -> bool {
    REUSABLE.load(Ordering::Acquire)
}

fn receive() -> Option<(Msg, Option<u64>)> {
    inbox().msgs.pop_front()
}

fn acknowledge(ticket: u64) {
    let mut inbox = inbox();
    inbox.handled = inbox.handled.max(ticket);
    HANDLED.notify_all();
}

// The loop thread.

/// The app's `main`, as the C runtime would call it.
type Main = unsafe extern "C" fn(c_int, *const *const c_char) -> c_int;

/// Find `main` in the app's own library. `RTLD_DEFAULT` would find the
/// zygote's.
fn find_main() -> Option<Main> {
    // SAFETY: `dladdr` fills `info` for an address inside a loaded library
    // (this function's own); `dlopen` with `RTLD_NOLOAD` only returns a
    // handle to that already-loaded library, and `dlsym` a symbol of it.
    // The symbol named `main` is the C entry point rustc generates for the
    // app binary, which has the `Main` signature.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(jni::JNI_OnLoad as *const c_void, &mut info) == 0
            || info.dli_fname.is_null()
        {
            return None;
        }
        let library = libc::dlopen(info.dli_fname, libc::RTLD_NOLOAD | libc::RTLD_NOW);
        if library.is_null() {
            return None;
        }
        let main = libc::dlsym(library, c"main".as_ptr());
        (!main.is_null()).then(|| std::mem::transmute::<*mut c_void, Main>(main))
    }
}

/// The body of the loop thread of one run, which `nativeStart` spawns.
pub(super) fn loop_thread() {
    let mut looper = ptr::null_mut();
    if jni::attach_current_thread(c"viso-main") {
        // SAFETY: this thread has no looper yet; the one prepared here is
        // acquired so the inbox may keep a pointer to it until the run ends.
        looper = unsafe {
            let looper = ndk::ALooper_prepare(ndk::ALOOPER_PREPARE_ALLOW_NON_CALLBACKS);
            ndk::ALooper_acquire(looper);
            looper
        };
        LOOP.with(|l| l.looper.set(looper));
        {
            let mut inbox = inbox();
            inbox.looper = Some(Looper(looper));
            wake(&inbox);
        }
        // The descriptors tasks wait on wake this run's looper.
        crate::source::attach_to_loop();
        match find_main() {
            Some(main) => {
                let argv: [*const c_char; 2] = [c"viso".as_ptr(), ptr::null()];
                // SAFETY: `main` is the app's C entry point; `argv` is a
                // NULL-terminated array of NUL-terminated strings that
                // outlives the call.
                let code = unsafe { main(1, argv.as_ptr()) };
                if code != 0 {
                    // The app failed (a panic returns 101): the process ends
                    // with its code, as a desktop app's does, not through the
                    // activity's clean finish.
                    jni::exit(code);
                }
            }
            None => jni::log_warning("the app library exports no `main`"),
        }
    }
    let leftover = {
        let mut inbox = inbox();
        inbox.done = true;
        inbox.looper = None;
        HANDLED.notify_all();
        std::mem::take(&mut inbox.msgs)
    };
    // Surfaces still queued are released here, outside the lock.
    drop(leftover);
    if !LOOP.with(|l| l.finishing.get()) {
        jni::finish();
    }
    // What the loop state holds of the VM and the window goes while the
    // thread is still attached, not with the thread-locals after it.
    LOOP.with(|l| {
        drop(l.access.borrow_mut().take());
        drop(l.arrival.borrow_mut().take());
        drop(l.surface.borrow_mut().take());
        drop(l.retired.borrow_mut().take());
        l.events.borrow_mut().clear();
        l.looper.set(ptr::null_mut());
    });
    if !looper.is_null() {
        // SAFETY: the reference acquired above; no other thread reaches the
        // looper once the inbox let go of it.
        unsafe { ndk::ALooper_release(looper) };
    }
    jni::detach_current_thread();
}

// Loop-thread state.

/// Loop state, owned by the loop thread. Each field is borrowed briefly and
/// never across a handler call.
struct Loop {
    events: RefCell<VecDeque<RawEvent>>,
    looper: Cell<*mut ndk::ALooper>,
    choreographer: Cell<*mut ndk::AChoreographer>,
    post_frame64: Cell<Option<ndk::PostFrameCallback64>>,
    /// A choreographer callback is outstanding.
    frame_posted: Cell<bool>,
    /// A redraw is due at the next frame.
    redraw: Cell<bool>,
    /// The vsync time of the last choreographer frame, on the monotonic
    /// clock, and the interval measured between vsyncs.
    vsync: Cell<(i64, i64)>,
    /// When the frame of the beat last delivered will be shown.
    timing: Cell<Option<crate::FrameTiming>>,
    surface: RefCell<Option<Surface>>,
    /// A surface taken away, released once its loss has been delivered.
    retired: RefCell<Option<Surface>>,
    /// The last surface size reported.
    size: Cell<(u32, u32)>,
    window_open: Cell<bool>,
    launched: Cell<bool>,
    density: Cell<f64>,
    appearance: Cell<Appearance>,
    locale: RefCell<String>,
    /// The display cutouts, `[left, top, right, bottom]` in px.
    cutouts: RefCell<Vec<[i32; 4]>>,
    bars: Cell<[i32; 4]>,
    ime: Cell<i32>,
    visible: Cell<bool>,
    focused: Cell<bool>,
    /// The mouse buttons last reported.
    mouse: Cell<PointerButtons>,
    /// The pointer icon shown: a `PointerIcon.TYPE_*`, or an image
    /// cursor's index one's-complemented.
    cursor: Cell<i32>,
    /// The image cursors the activity holds an icon of, by index.
    images: RefCell<Vec<bool>>,
    /// The system bars are hidden.
    fullscreen: Cell<bool>,
    /// The activity is finishing: `run` returns once the queue drains.
    finishing: Cell<bool>,
    /// The accessibility adapter on the host view, while the window is open.
    access: RefCell<Option<accesskit_android::InjectingAdapter>>,
    /// The app's answer to the drag from another app over the view.
    arrival: RefCell<Option<crate::DropReply>>,
    /// The URLs and files to open that came before launch, delivered right
    /// after it.
    early_opens: RefCell<Vec<RawEvent>>,
    /// The gamepads the activity reports, once asked for.
    pads: RefCell<crate::gamepad::android::Feed>,
    pads_started: Cell<bool>,
    /// The run has drawn its first frame.
    drawn: Cell<bool>,
    /// The fields the fill service sees.
    form: RefCell<Form>,
}

/// The app's fields as the fill service sees them, each a virtual child of
/// the host view by an id of its own: an `int`, and never one a field had
/// before, so the service tells a new field from one gone.
#[derive(Default)]
struct Form {
    fields: Vec<crate::FillField>,
    /// The virtual id of each of `fields`.
    ids: Vec<i32>,
    last: i32,
}

impl Form {
    /// Takes `fields` in place of those it held.
    fn take(&mut self, fields: &[crate::FillField]) {
        let ids = fields
            .iter()
            .map(|field| {
                self.fields
                    .iter()
                    .position(|held| held.id == field.id)
                    .map_or_else(
                        || {
                            self.last = self.last.checked_add(1).unwrap_or(1);
                            self.last
                        },
                        |at| self.ids[at],
                    )
            })
            .collect();
        self.ids = ids;
        self.fields = fields.to_vec();
    }

    /// Shows the activity's view the fields, in its pixels at `density`.
    fn show(&self, density: f64) {
        jni::set_fill_fields(&self.fields, &self.ids, density);
    }

    /// The app's id for the field of virtual id `id`.
    fn field(&self, id: i32) -> Option<u64> {
        let at = self.ids.iter().position(|&held| held == id)?;
        Some(self.fields[at].id)
    }
}

/// The app's last answer to a drag from another app, for the UI thread: 0
/// for none, else 1 + the action.
static DROP_ANSWER: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The app's last answer to the drag over the view, as `nativeDrag` returns
/// it.
pub(super) fn drop_answer() -> i32 {
    DROP_ANSWER.load(std::sync::atomic::Ordering::Acquire)
}

/// Keeps the app's answer to the drag for the UI thread, once the app has
/// heard the step.
fn note_drop_answer() {
    let answer = LOOP.with(|l| l.arrival.borrow().as_ref().and_then(|r| r.get()));
    let answer = match answer {
        None => 0,
        Some(crate::DropAction::Move) => 1,
        Some(crate::DropAction::Copy) => 2,
        Some(crate::DropAction::Link) => 3,
    };
    DROP_ANSWER.store(answer, std::sync::atomic::Ordering::Release);
}

thread_local! {
    static LOOP: Loop = Loop {
        events: RefCell::new(VecDeque::new()),
        looper: Cell::new(ptr::null_mut()),
        choreographer: Cell::new(ptr::null_mut()),
        post_frame64: Cell::new(None),
        frame_posted: Cell::new(false),
        redraw: Cell::new(false),
        vsync: Cell::new((0, 16_666_667)),
        timing: Cell::new(None),
        surface: RefCell::new(None),
        retired: RefCell::new(None),
        size: Cell::new((0, 0)),
        window_open: Cell::new(false),
        launched: Cell::new(false),
        density: Cell::new(1.0),
        appearance: Cell::new(Appearance::default()),
        locale: RefCell::new(String::new()),
        cutouts: RefCell::new(Vec::new()),
        bars: Cell::new([0; 4]),
        ime: Cell::new(0),
        visible: Cell::new(true),
        focused: Cell::new(true),
        mouse: Cell::new(PointerButtons::NONE),
        cursor: Cell::new(translate::pointer_icon(CursorIcon::Default)),
        images: RefCell::new(Vec::new()),
        fullscreen: Cell::new(false),
        finishing: Cell::new(false),
        access: RefCell::new(None),
        arrival: RefCell::new(None),
        early_opens: RefCell::new(Vec::new()),
        pads: RefCell::new(crate::gamepad::android::Feed::default()),
        pads_started: Cell::new(false),
        drawn: Cell::new(false),
        form: RefCell::new(Form::default()),
    };
}

fn push(event: RawEvent) {
    LOOP.with(|l| l.events.borrow_mut().push_back(event));
}

/// Push `event` only while the window is open.
fn push_to_window(event: RawEvent) {
    if LOOP.with(|l| l.window_open.get()) {
        push(event);
    }
}

fn appearance_of(bits: i32, font_scale: f32) -> Appearance {
    Appearance {
        color_scheme: if bits & 1 != 0 {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        },
        high_contrast: bits & 2 != 0,
        reduce_motion: bits & 4 != 0,
        // Android has no transparency setting.
        reduce_transparency: false,
        low_power: bits & 8 != 0,
        text_scale: if font_scale.is_finite() && font_scale > 0.0 {
            font_scale
        } else {
            1.0
        },
        overlay_scroll_bars: true,
        accent: None,
        // `ViewConfiguration.getDoubleTapTimeout()`, a platform constant.
        double_click: Some(core::time::Duration::from_millis(300)),
    }
}

/// The display cutouts as display features, in dp.
fn display_features() -> Vec<DisplayFeature> {
    LOOP.with(|l| {
        let density = l.density.get().max(f64::MIN_POSITIVE);
        l.cutouts
            .borrow()
            .iter()
            .map(|&[left, top, right, bottom]| DisplayFeature {
                kind: DisplayFeatureKind::Cutout,
                bounds: LogicalRect::new(
                    f64::from(left) / density,
                    f64::from(top) / density,
                    f64::from(right - left) / density,
                    f64::from(bottom - top) / density,
                ),
            })
            .collect()
    })
}

fn safe_area() -> LogicalInsets {
    LOOP.with(|l| translate::insets(l.bars.get(), l.density.get()))
}

fn keyboard_height() -> f64 {
    LOOP.with(|l| f64::from(l.ime.get().max(0)) / l.density.get().max(f64::MIN_POSITIVE))
}

/// Ask for a frame at the next vsync.
fn request_frame() {
    LOOP.with(|l| l.redraw.set(true));
    post_frame();
}

/// Post a choreographer callback if a redraw is due, there is a surface to
/// draw into, and none is outstanding.
fn post_frame() {
    LOOP.with(|l| {
        let due = l.redraw.get() && l.surface.borrow().is_some() && !l.frame_posted.get();
        let choreographer = l.choreographer.get();
        if !due || choreographer.is_null() {
            return;
        }
        l.frame_posted.set(true);
        // SAFETY: `choreographer` belongs to this thread's looper; the
        // callbacks take no data and run on this thread.
        unsafe {
            match l.post_frame64.get() {
                Some(post) => post(choreographer, on_frame64, ptr::null_mut()),
                None => {
                    ndk::AChoreographer_postFrameCallback(choreographer, on_frame, ptr::null_mut())
                }
            }
        }
    });
}

fn frame(vsync_nanos: i64) {
    LOOP.with(|l| {
        l.frame_posted.set(false);
        // The interval between consecutive vsyncs; a gap (an idle spell)
        // keeps the last one.
        let (last, interval) = l.vsync.get();
        let gap = vsync_nanos - last;
        let interval = if last > 0 && (4_000_000..=50_000_000).contains(&gap) {
            (interval * 3 + gap) / 4
        } else {
            interval
        };
        l.vsync.set((vsync_nanos, interval));
        let lost = LOST.load(Ordering::Acquire);
        let ready =
            l.window_open.get() && l.surface.borrow().as_ref().is_some_and(|s| s.serial > lost);
        if ready && l.redraw.replace(false) {
            // The frame drawn at this vsync shows at the next one.
            let present = vsync_nanos + interval;
            let ahead = (present - monotonic_nanos()) as f64 / 1e9;
            l.timing.set(Some(crate::FrameTiming::ahead(
                ahead,
                interval as f64 / 1e9,
            )));
            push(RawEvent::RedrawRequested { window: WINDOW });
        }
    });
}

/// `CLOCK_MONOTONIC` in nanoseconds: the clock Choreographer's frame times
/// and `Instant` both read.
#[allow(
    clippy::useless_conversion,
    reason = "`time_t` and `c_long` are 32 bits on 32-bit Android"
)]
fn monotonic_nanos() -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out-pointer; CLOCK_MONOTONIC always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    i64::from(ts.tv_sec) * 1_000_000_000 + i64::from(ts.tv_nsec)
}

#[allow(
    clippy::useless_conversion,
    reason = "`c_long` is 32 bits on 32-bit Android"
)]
unsafe extern "C" fn on_frame(frame_time_nanos: c_long, _data: *mut c_void) {
    frame(i64::from(frame_time_nanos));
}

unsafe extern "C" fn on_frame64(frame_time_nanos: i64, _data: *mut c_void) {
    frame(frame_time_nanos);
}

/// Queue the copy handshake for the window.
fn copy(cut: bool) {
    push_to_window(RawEvent::CopyRequested {
        window: WINDOW,
        cut,
        reply: ClipboardReply::new(),
    });
}

/// Queue the paste handshake for the window.
fn paste() {
    push_to_window(RawEvent::PasteRequested {
        window: WINDOW,
        reply: PasteReply::new(),
    });
}

/// Turn one message into raw events.
fn apply(msg: Msg) {
    match msg {
        Msg::Surface(surface) => apply_surface(surface),
        Msg::SurfaceDestroyed => {
            let old = LOOP.with(|l| l.surface.borrow_mut().take());
            if let Some(old) = old {
                push_to_window(RawEvent::SurfaceDestroyed { window: WINDOW });
                LOOP.with(|l| *l.retired.borrow_mut() = Some(old));
            }
        }
        Msg::Redraw => request_frame(),
        Msg::Visible(visible) => {
            let changed = LOOP.with(|l| l.visible.replace(visible)) != visible;
            if changed && LOOP.with(|l| l.launched.get()) {
                push(if visible {
                    RawEvent::Resumed
                } else {
                    RawEvent::Suspended
                });
            }
        }
        Msg::Focus(focused) => {
            if LOOP.with(|l| l.focused.replace(focused)) != focused {
                push_to_window(RawEvent::WindowFocused {
                    window: WINDOW,
                    focused,
                });
            }
        }
        Msg::LogicalInsets { bars, ime } => {
            let (old_bars, old_ime) = LOOP.with(|l| (l.bars.replace(bars), l.ime.replace(ime)));
            if old_bars != bars {
                push_to_window(RawEvent::SafeAreaChanged {
                    window: WINDOW,
                    insets: safe_area(),
                });
            }
            if old_ime != ime {
                push_to_window(RawEvent::KeyboardInsetChanged {
                    window: WINDOW,
                    height: keyboard_height(),
                });
            }
        }
        Msg::Config {
            density,
            appearance,
            font_scale,
            locale,
        } => {
            let appearance = appearance_of(appearance, font_scale);
            let launched = LOOP.with(|l| l.launched.get());
            if LOOP.with(|l| l.appearance.replace(appearance)) != appearance && launched {
                push(RawEvent::AppearanceChanged(appearance));
            }
            let locale = locale::bcp47(&locale);
            if LOOP.with(|l| l.locale.replace(locale.clone())) != locale && launched {
                push(RawEvent::LocaleChanged { locale });
            }
            if LOOP.with(|l| l.density.replace(density)) != density {
                push_to_window(RawEvent::DisplayFeaturesChanged {
                    window: WINDOW,
                    features: display_features(),
                });
                let (width, height) = LOOP.with(|l| l.size.get());
                push_to_window(RawEvent::ScaleFactorChanged {
                    window: WINDOW,
                    scale: density,
                    width,
                    height,
                });
                push_to_window(RawEvent::SafeAreaChanged {
                    window: WINDOW,
                    insets: safe_area(),
                });
                push_to_window(RawEvent::KeyboardInsetChanged {
                    window: WINDOW,
                    height: keyboard_height(),
                });
            }
        }
        Msg::Cutouts(rects) => {
            if LOOP.with(|l| l.cutouts.replace(rects.clone())) != rects {
                push_to_window(RawEvent::DisplayFeaturesChanged {
                    window: WINDOW,
                    features: display_features(),
                });
            }
        }
        Msg::Wake => push(RawEvent::Wakeup),
        // A pad's change wakes the runtime to poll for it.
        Msg::PadAdded { id, name, rumble } => {
            LOOP.with(|l| l.pads.borrow_mut().added(id, &name, rumble));
            push(RawEvent::Wakeup);
        }
        Msg::PadRemoved(id) => {
            LOOP.with(|l| l.pads.borrow_mut().removed(id));
            push(RawEvent::Wakeup);
        }
        Msg::PadKey { id, code, pressed } => {
            if LOOP.with(|l| l.pads.borrow_mut().key(id, code, pressed)) {
                push(RawEvent::Wakeup);
            }
        }
        Msg::PadMotion { id, axes } => {
            if LOOP.with(|l| l.pads.borrow_mut().motion(id, axes)) {
                push(RawEvent::Wakeup);
            }
        }
        Msg::LowMemory => {
            if LOOP.with(|l| l.launched.get()) {
                push(RawEvent::LowMemory);
            }
        }
        Msg::OpenUrl(url) => open(RawEvent::OpenUrl { url }),
        Msg::OpenFiles(paths) => open(RawEvent::OpenFiles { paths }),
        Msg::Shortcut(id) => open(RawEvent::AppShortcut { id }),
        Msg::Touch(touch) => apply_touch(&touch),
        Msg::Motion([dx, dy]) => LOOP.with(|l| {
            if l.window_open.get() {
                let d = l.density.get();
                crate::event::queue_motion(
                    &mut l.events.borrow_mut(),
                    WINDOW,
                    f64::from(dx) / d,
                    f64::from(dy) / d,
                );
            }
        }),
        Msg::PointerCapture(locked) => push_to_window(RawEvent::PointerLockChanged {
            window: WINDOW,
            locked,
        }),
        Msg::Scroll { at, delta, meta } => {
            let d = LOOP.with(|l| l.density.get());
            push_to_window(RawEvent::Scroll(RawScroll {
                window: WINDOW,
                x: f64::from(at[0]) / d,
                y: f64::from(at[1]) / d,
                delta_x: f64::from(delta[0]) / d,
                delta_y: f64::from(delta[1]) / d,
                modifiers: translate::modifiers(meta),
                phase: crate::ScrollPhase::None,
            }));
        }
        Msg::Key {
            code,
            pressed,
            repeat,
            meta,
            base,
            text,
        } => {
            if !LOOP.with(|l| l.window_open.get()) {
                return;
            }
            let key = RawKey {
                window: WINDOW,
                code: translate::key_code(code),
                logical: translate::logical_key(base),
                pressed,
                repeat,
                modifiers: translate::modifiers(meta),
            };
            push(RawEvent::Key(key));
            if !pressed {
                return;
            }
            match clipboard_shortcut(key.shortcut_key(), key.modifiers) {
                Some(ClipboardShortcut::Copy) => copy(false),
                Some(ClipboardShortcut::Cut) => copy(true),
                Some(ClipboardShortcut::Paste) => paste(),
                None => {
                    if let Some(text) = text.filter(|_| !translate::is_shortcut(meta)) {
                        push(RawEvent::Text(RawText {
                            window: WINDOW,
                            text,
                        }));
                    }
                }
            }
        }
        Msg::Preedit {
            text,
            caret_utf16,
            clauses,
            selected,
        } => {
            let caret = byte_offset(&text, caret_utf16);
            // One clause spanning everything says nothing a bare
            // composition doesn't.
            let clauses = if clauses.len() > 1 {
                clauses
            } else {
                Vec::new()
            };
            let clauses = crate::PreeditClauses::from_utf16(&text, &clauses, selected);
            push_to_window(RawEvent::ImePreedit(RawImePreedit {
                window: WINDOW,
                text,
                caret,
                clauses,
            }));
        }
        Msg::Commit(text) => push_to_window(RawEvent::Text(RawText {
            window: WINDOW,
            text,
        })),
        Msg::ImeEdit(edit) => push_to_window(RawEvent::ImeEdit(crate::RawImeEdit {
            window: WINDOW,
            edit,
        })),
        Msg::Fill(fills) => {
            let fills: Vec<crate::FilledField> = LOOP.with(|l| {
                let form = l.form.borrow();
                fills
                    .into_iter()
                    .filter_map(|(id, text)| {
                        Some(crate::FilledField {
                            id: form.field(id)?,
                            text,
                        })
                    })
                    .collect()
            });
            if !fills.is_empty() {
                push_to_window(RawEvent::Autofill {
                    window: WINDOW,
                    fills,
                });
            }
        }
        Msg::Edit(0) => copy(false),
        Msg::Edit(1) => copy(true),
        Msg::Edit(2) => paste(),
        Msg::Edit(3) => push_to_window(RawEvent::EditMenu {
            window: WINDOW,
            action: EditMenuAction::SelectAll,
        }),
        Msg::Edit(4) => push_to_window(RawEvent::EditMenu {
            window: WINDOW,
            action: EditMenuAction::Closed,
        }),
        Msg::Edit(_) => {}
        Msg::Drag { leave, at, kinds } => {
            let reply = LOOP.with(|l| {
                let mut arrival = l.arrival.borrow_mut();
                if leave {
                    arrival.take()
                } else {
                    Some(arrival.get_or_insert_with(crate::DropReply::new).clone())
                }
            });
            let Some(reply) = reply else {
                return;
            };
            let d = LOOP.with(|l| l.density.get());
            push_to_window(RawEvent::Drop(crate::RawDrop {
                window: WINDOW,
                phase: if leave {
                    crate::DropPhase::Leave
                } else {
                    crate::DropPhase::Over
                },
                x: f64::from(at[0]) / d,
                y: f64::from(at[1]) / d,
                offer: crate::DropOffer {
                    kinds: crate::DropKinds {
                        text: kinds & 1 != 0,
                        uri: kinds & 2 != 0,
                        files: kinds & 4 != 0,
                    },
                    ..crate::DropOffer::default()
                },
                reply,
            }));
        }
        Msg::Drop {
            at,
            text,
            link,
            files,
        } => {
            let reply = LOOP
                .with(|l| l.arrival.borrow_mut().take())
                .unwrap_or_default();
            let d = LOOP.with(|l| l.density.get());
            let text = text.or_else(|| link.clone());
            push_to_window(RawEvent::Drop(crate::RawDrop {
                window: WINDOW,
                phase: crate::DropPhase::Drop,
                x: f64::from(at[0]) / d,
                y: f64::from(at[1]) / d,
                offer: crate::DropOffer {
                    kinds: crate::DropKinds {
                        text: text.is_some(),
                        uri: link.is_some(),
                        files: !files.is_empty(),
                    },
                    text,
                    uri: link,
                    files,
                },
                reply,
            }));
        }
        Msg::Access(request) => push_to_window(RawEvent::Accessibility {
            window: WINDOW,
            request,
        }),
        Msg::Paste { id, own, data } => clipboard::answered(id, own, data),
        Msg::Recreated => {
            // The new activity shows the default pointer and holds none of
            // the image icons the old one made.
            LOOP.with(|l| {
                l.cursor.set(translate::pointer_icon(CursorIcon::Default));
                l.images.borrow_mut().clear();
            });
            if LOOP.with(|l| l.window_open.get()) {
                attach_access();
            }
            // The new view knows none of the fields.
            LOOP.with(|l| l.form.borrow().show(l.density.get()));
        }
        Msg::Destroy => {
            LOOP.with(|l| l.finishing.set(true));
            drop(LOOP.with(|l| l.access.borrow_mut().take()));
            if LOOP.with(|l| l.window_open.replace(false)) {
                push(RawEvent::CloseRequested {
                    window: WINDOW,
                    accept: AcceptCell::new(),
                });
                push(RawEvent::WindowClosed { window: WINDOW });
            }
        }
    }
}

/// Put a fresh accessibility adapter on the current host view, replacing
/// (and detaching) any earlier one.
fn attach_access() {
    drop(LOOP.with(|l| l.access.borrow_mut().take()));
    let adapter = access::attach();
    LOOP.with(|l| *l.access.borrow_mut() = adapter);
}

fn apply_surface(surface: Surface) {
    let (size, serial) = (surface.size, surface.serial);
    let same = LOOP.with(|l| {
        l.surface
            .borrow()
            .as_ref()
            .is_some_and(|s| s.window == surface.window)
    });
    if same {
        // A resize of the surface already lent; drop the extra reference.
        drop(surface);
        LOOP.with(|l| {
            if let Some(s) = l.surface.borrow_mut().as_mut() {
                s.size = size;
                s.serial = serial;
            }
        });
    } else {
        let old = LOOP.with(|l| l.surface.borrow_mut().replace(surface));
        if let Some(old) = old {
            push_to_window(RawEvent::SurfaceDestroyed { window: WINDOW });
            LOOP.with(|l| *l.retired.borrow_mut() = Some(old));
        }
        if !LOOP.with(|l| l.launched.replace(true)) {
            LOOP.with(|l| l.size.set(size));
            push(RawEvent::AppLaunched);
            for event in LOOP.with(|l| l.early_opens.take()) {
                push(event);
            }
            return;
        }
        push_to_window(RawEvent::SurfaceCreated { window: WINDOW });
    }
    if LOOP.with(|l| l.size.replace(size)) != size {
        push_to_window(RawEvent::Resized {
            window: WINDOW,
            width: size.0,
            height: size.1,
        });
    }
    post_frame();
}

fn apply_touch(touch: &Touch) {
    if !LOOP.with(|l| l.window_open.get()) {
        return;
    }
    let density = LOOP.with(|l| l.density.get());
    let now = translate::buttons(touch.buttons);
    let reported = LOOP.with(|l| l.mouse.get());
    let modifiers = translate::modifiers(touch.meta);
    let mut saw_mouse = false;
    for (i, (&id, &tool)) in touch.ids.iter().zip(&touch.tools).enumerate() {
        let kind = translate::pointer_kind(tool);
        let Some(phase) =
            translate::phase(touch.action, touch.action_index, i, kind, reported, now)
        else {
            continue;
        };
        let sample = &touch.samples[i * 3..i * 3 + 3];
        let (buttons, pressure) = if kind == PointerKind::Mouse {
            saw_mouse = true;
            (now, if now.is_empty() { 0.0 } else { 0.5 })
        } else if translate::touching(touch.action, kind, phase) {
            (
                PointerButtons(PointerButtons::PRIMARY.0 | now.0),
                sample[2].clamp(0.0, 1.0),
            )
        } else {
            (PointerButtons::NONE, 0.0)
        };
        push(RawEvent::Pointer(RawPointer {
            window: WINDOW,
            pointer: translate::pointer_id(kind, id),
            kind,
            x: f64::from(sample[0]) / density,
            y: f64::from(sample[1]) / density,
            pressure,
            buttons,
            modifiers,
            phase,
        }));
    }
    if saw_mouse {
        LOOP.with(|l| l.mouse.set(now));
    }
}

/// Hand one event to the handler, completing the clipboard handshakes:
/// what a `CopyRequested` reply holds is copied, and a `PasteRequested`
/// reads the kinds its reply names.
fn deliver(
    app: &mut dyn PlatformApp,
    handler: &mut dyn AppHandler,
    event: RawEvent,
) -> ControlFlow {
    enum After {
        Copy(ClipboardReply),
        Paste(WindowId, PasteReply),
    }
    let after = match &event {
        RawEvent::CopyRequested { reply, .. } => Some(After::Copy(reply.clone())),
        RawEvent::PasteRequested { window, reply } => Some(After::Paste(*window, reply.clone())),
        _ => None,
    };
    let redraw = matches!(event, RawEvent::RedrawRequested { .. });
    let flow = handler.handle(app, event);
    if redraw && !LOOP.with(|l| l.drawn.replace(true)) {
        jni::report_drawn();
    }
    match after {
        Some(After::Copy(reply)) => {
            if let Some(data) = reply.take() {
                clipboard::write(data);
            }
        }
        Some(After::Paste(window, reply)) => {
            let kinds = reply.get();
            if kinds.any() {
                clipboard::request(window, kinds, None);
            }
        }
        None => {}
    }
    flow
}

/// Deliver every queued event; the last answer, or `flow` if none.
fn deliver_all(
    app: &mut dyn PlatformApp,
    handler: &mut dyn AppHandler,
    mut flow: ControlFlow,
) -> ControlFlow {
    while let Some(event) = LOOP.with(|l| l.events.borrow_mut().pop_front()) {
        flow = deliver(app, handler, event);
        if flow == ControlFlow::Exit {
            break;
        }
    }
    flow
}

/// The `ALooper_pollOnce` timeout for `deadline`, rounded up so the wake
/// never comes early.
fn timeout_millis(deadline: Instant, now: Instant) -> c_int {
    let wait = deadline.saturating_duration_since(now);
    let millis = wait.as_nanos().div_ceil(1_000_000);
    millis.min(c_int::MAX as u128) as c_int
}

/// The native Android application. Created by the app's `main` on the loop
/// thread.
pub struct AndroidApp {
    window: Option<AndroidWindow>,
}

impl AndroidApp {
    pub fn new() -> Result<Self, PlatformError> {
        if LOOP.with(|l| l.looper.get().is_null()) {
            return Err(PlatformError::Backend(
                "AndroidApp must be created on the thread VisoActivity starts".into(),
            ));
        }
        let Some((density, appearance, font_scale, locale)) = jni::with_launch(|launch| {
            (
                launch.density,
                launch.appearance,
                launch.font_scale,
                locale::bcp47(&launch.locale),
            )
        }) else {
            return Err(PlatformError::Backend("no activity started the app".into()));
        };
        // SAFETY: this thread has a looper, which the choreographer
        // requires. `dlsym` looks up an optional libandroid entry point
        // (API 29) whose signature `PostFrameCallback64` matches the NDK
        // header.
        let (choreographer, post64) = unsafe {
            let post = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"AChoreographer_postFrameCallback64".as_ptr(),
            );
            (
                ndk::AChoreographer_getInstance(),
                (!post.is_null())
                    .then(|| std::mem::transmute::<*mut c_void, ndk::PostFrameCallback64>(post)),
            )
        };
        LOOP.with(|l| {
            l.choreographer.set(choreographer);
            l.post_frame64.set(post64);
            l.density.set(density);
            l.appearance.set(appearance_of(appearance, font_scale));
            *l.locale.borrow_mut() = locale;
        });
        Ok(Self { window: None })
    }
}

impl PlatformApp for AndroidApp {
    fn frame_timing(&self) -> Option<crate::FrameTiming> {
        LOOP.with(|l| l.timing.get())
    }

    fn create_window(&mut self, config: WindowConfig) -> Result<WindowId, PlatformError> {
        if self.window.is_some() {
            return Err(PlatformError::WindowCreation(
                "Android apps have a single window".into(),
            ));
        }
        LOOP.with(|l| l.window_open.set(true));
        attach_access();
        jni::set_title(&config.title);
        push(RawEvent::SafeAreaChanged {
            window: WINDOW,
            insets: safe_area(),
        });
        push(RawEvent::KeyboardInsetChanged {
            window: WINDOW,
            height: keyboard_height(),
        });
        if !LOOP.with(|l| l.focused.get()) {
            push(RawEvent::WindowFocused {
                window: WINDOW,
                focused: false,
            });
        }
        self.window = Some(AndroidWindow);
        Ok(WINDOW)
    }

    fn run(&mut self, handler: &mut dyn AppHandler) {
        let mut flow = ControlFlow::Wait;
        loop {
            if LOOP.with(|l| !l.events.borrow().is_empty()) {
                flow = deliver_all(self, handler, flow);
                if flow == ControlFlow::Exit {
                    break;
                }
                continue;
            }
            if let Some((msg, ticket)) = receive() {
                apply(msg);
                flow = deliver_all(self, handler, flow);
                // The loss is delivered: the swapchain is gone, the window
                // may go.
                drop(LOOP.with(|l| l.retired.borrow_mut().take()));
                note_drop_answer();
                if let Some(ticket) = ticket {
                    acknowledge(ticket);
                }
                if flow == ControlFlow::Exit || LOOP.with(|l| l.finishing.get()) {
                    break;
                }
                continue;
            }
            let timeout = match flow {
                ControlFlow::Exit => break,
                // A frame is pending: the next vsync beats it, whether or not
                // anything else asked for one.
                ControlFlow::Poll => {
                    flow = ControlFlow::Wait;
                    request_frame();
                    0
                }
                ControlFlow::Wait => -1,
                ControlFlow::WaitUntil(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        push(RawEvent::Wakeup);
                        continue;
                    }
                    timeout_millis(deadline, now)
                }
            };
            // SAFETY: this thread has a looper; the out-pointers are
            // optional and passed as null.
            let polled = unsafe {
                ndk::ALooper_pollOnce(timeout, ptr::null_mut(), ptr::null_mut(), ptr::null_mut())
            };
            if polled == ndk::ALOOPER_POLL_ERROR {
                jni::log_warning("ALooper_pollOnce failed");
                break;
            }
        }
    }

    fn window(&self, id: WindowId) -> Option<&dyn Window> {
        self.window
            .as_ref()
            .filter(|_| id == WINDOW)
            .map(|w| w as &dyn Window)
    }

    fn request_redraw(&mut self, window: WindowId) {
        if window == WINDOW {
            request_frame();
        }
    }

    fn set_menu(&mut self, _menu: &Menu) {}

    fn close_window(&mut self, window: WindowId) {
        if window != WINDOW || self.window.take().is_none() {
            return;
        }
        LOOP.with(|l| {
            l.window_open.set(false);
            l.finishing.set(true);
        });
        drop(LOOP.with(|l| l.access.borrow_mut().take()));
        jni::finish();
        push(RawEvent::WindowClosed { window });
    }

    #[cfg(feature = "app-shortcuts")]
    fn set_app_shortcuts(&mut self, shortcuts: &[crate::AppShortcut]) {
        jni::set_shortcuts(shortcuts);
    }

    fn set_clipboard(&mut self, data: crate::ClipboardData) {
        clipboard::write(data);
    }

    fn request_paste(&mut self, window: WindowId, kinds: crate::ClipboardKinds, token: u32) {
        clipboard::request(window, kinds, Some(token));
    }

    fn set_fullscreen(&mut self, window: WindowId, fullscreen: bool) {
        if window == WINDOW && LOOP.with(|l| l.fullscreen.replace(fullscreen)) != fullscreen {
            jni::set_fullscreen(fullscreen);
            push(RawEvent::FullscreenChanged { window, fullscreen });
        }
    }

    fn set_pointer_lock(&mut self, window: WindowId, lock: bool) {
        if window == WINDOW {
            jni::set_pointer_capture(lock);
        }
    }

    fn set_cursor(&mut self, window: WindowId, icon: CursorIcon) {
        let key = match icon {
            CursorIcon::Custom(custom) => !(custom.index() as i32),
            _ => translate::pointer_icon(icon),
        };
        if window != WINDOW || LOOP.with(|l| l.cursor.replace(key)) == key {
            return;
        }
        let CursorIcon::Custom(custom) = icon else {
            jni::set_pointer_icon(key);
            return;
        };
        // The activity keeps each icon it made; only the first showing
        // sends the pixels.
        let known = LOOP.with(|l| {
            let mut images = l.images.borrow_mut();
            let at = custom.index();
            if images.len() <= at {
                images.resize(at + 1, false);
            }
            std::mem::replace(&mut images[at], true)
        });
        if known {
            jni::set_pointer_image(custom.index() as i32, None);
            return;
        }
        let density = LOOP.with(|l| l.density.get());
        let image = custom.image();
        let shown = image.at_scale(density);
        let argb: Vec<i32> = shown
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| i32::from_be_bytes([p[3], p[0], p[1], p[2]]))
            .collect();
        jni::set_pointer_image(
            custom.index() as i32,
            Some((&argb, shown.width, shown.height, shown.hotspot)),
        );
    }

    fn set_text_entry(&mut self, window: WindowId, entry: Option<TextEntry>) {
        if window != WINDOW {
            return;
        }
        let d = LOOP.with(|l| l.density.get());
        let caret = entry.map(|e| e.caret);
        jni::set_text_input(
            caret.map(|r| [r.x, r.y, r.width, r.height].map(|v| (v * d) as f32)),
            entry.is_some_and(|e| e.secure),
            entry.map_or(InputKind::Text, |e| e.kind),
            entry.is_some_and(|e| e.multiline),
        );
    }

    fn save_document(
        &mut self,
        path: std::path::PathBuf,
        bytes: Vec<u8>,
        done: crate::DocumentDone<()>,
    ) {
        // The app opened a copy: it goes back over the document it was made
        // from, through the app that lent it.
        let back = |path: std::path::PathBuf| {
            if !jni::attach_current_thread(c"viso-document") {
                return Err("cannot reach the Java VM".to_owned());
            }
            let written = jni::write_back(&path);
            jni::detach_current_thread();
            written
        };
        crate::document::write_file(path, bytes, back, done);
    }

    fn set_fill_fields(&mut self, window: WindowId, fields: &[crate::FillField]) {
        if window != WINDOW {
            return;
        }
        LOOP.with(|l| {
            let mut form = l.form.borrow_mut();
            form.take(fields);
            form.show(l.density.get());
        });
    }

    fn set_surrounding_text(&mut self, window: WindowId, text: Option<&crate::SurroundingText>) {
        if window == WINDOW {
            jni::set_surrounding(text);
        }
    }

    fn show_soft_keyboard(&mut self, window: WindowId, show: bool) {
        if window == WINDOW {
            jni::set_soft_keyboard(show);
        }
    }

    fn set_edit_menu(&mut self, window: WindowId, menu: Option<crate::EditMenu>) {
        if window != WINDOW {
            return;
        }
        let d = LOOP.with(|l| l.density.get());
        jni::set_edit_menu(menu.map(|m| {
            let at = [m.at.x, m.at.y, m.at.width, m.at.height].map(|v| (v * d) as f32);
            // The `VisoView.MENU_*` bits.
            let items = i32::from(m.cut)
                | i32::from(m.copy) << 1
                | i32::from(m.paste) << 2
                | i32::from(m.select_all) << 3;
            (at, items)
        }));
    }

    fn set_loupe(&mut self, window: WindowId, loupe: Option<crate::Loupe>) {
        if window != WINDOW {
            return;
        }
        let d = LOOP.with(|l| l.density.get());
        // The finger's column on the caret's line, as the system's text
        // fields magnify it.
        jni::set_loupe(loupe.map(|l| {
            let y = l.caret.y + l.caret.height * 0.5;
            [(l.x * d) as f32, (y * d) as f32]
        }));
    }

    fn appearance(&self) -> Appearance {
        LOOP.with(|l| l.appearance.get())
    }

    fn locale(&self) -> String {
        LOOP.with(|l| l.locale.borrow().clone())
    }

    fn display_features(&self, window: WindowId) -> Vec<DisplayFeature> {
        if window == WINDOW {
            display_features()
        } else {
            Vec::new()
        }
    }

    fn update_accessibility(&mut self, window: WindowId, delta: crate::SemanticsDelta) {
        if window != WINDOW {
            return;
        }
        // The adapter posts its events to the UI thread rather than calling
        // back into the loop, so nothing re-enters the borrow.
        LOOP.with(|l| {
            if let Some(adapter) = l.access.borrow_mut().as_mut() {
                access::update(adapter, delta);
            }
        });
    }

    fn framed_windows(&self) -> bool {
        false
    }

    fn capabilities(&self) -> crate::PlatformCaps {
        // A mouse's pointer takes image icons (API 24) and is captured for
        // relative motion (API 26).
        crate::PlatformCaps {
            custom_cursors: true,
            pointer_lock: true,
            // A fill service sees the form as the view's virtual children
            // (API 26).
            fill_form: true,
            ..crate::PlatformCaps::MOBILE
        }
    }

    fn loop_waker(&self) -> crate::LoopWaker {
        crate::LoopWaker::new(|| send(Msg::Wake))
    }

    fn poll_gamepads(&mut self, events: &mut Vec<crate::GamepadEvent>) {
        LOOP.with(|l| {
            if !l.pads_started.replace(true) {
                jni::start_gamepads();
            }
            l.pads.borrow_mut().poll(events);
        });
    }

    fn rumble_gamepad(&mut self, id: crate::GamepadId, rumble: crate::Rumble) -> bool {
        let Some(device) = LOOP.with(|l| l.pads.borrow().device(id)) else {
            return false;
        };
        let rumble = rumble.clamped();
        let ms = rumble.duration.as_millis().min(i32::MAX as u128) as i32;
        jni::rumble_gamepad(device, rumble.strong, rumble.weak, ms)
    }
}

/// The activity's window; its state lives in the loop thread's [`Loop`].
pub struct AndroidWindow;

impl Window for AndroidWindow {
    fn id(&self) -> WindowId {
        WINDOW
    }

    fn request_redraw(&self) {
        request_frame();
    }

    fn set_title(&self, title: &str) {
        jni::set_title(title);
    }

    fn scale_factor(&self) -> f64 {
        LOOP.with(|l| l.density.get())
    }

    fn inner_size(&self) -> (u32, u32) {
        LOOP.with(|l| l.size.get())
    }

    fn raw_handle(&self) -> RawWindowHandle {
        let window = LOOP.with(|l| {
            l.surface
                .borrow()
                .as_ref()
                .map_or(ptr::null_mut(), |s| s.window)
        });
        RawWindowHandle::AndroidNdk {
            a_native_window: window.cast(),
        }
    }
}
