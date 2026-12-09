//! The JNI half of the Android backend.
//!
//! `JNI_OnLoad` caches the VM and registers the `VisoActivity` natives. The
//! natives run on the UI thread and only translate their arguments into
//! [`Msg`]s for the loop thread, except for the two handshakes the activity
//! must wait on: a surface being destroyed and the activity finishing.
//! [`nativeStart`](native_start) runs the app's `main` on a fresh loop thread
//! when no run goes on: at the first launch, and at a launch into a process
//! an earlier run left reusable. An activity recreated while a run goes on
//! only replaces the activity the loop calls back into.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{BufRead, BufReader};
use std::os::fd::FromRawFd;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use jni_sys::{
    JNI_ERR, JNI_OK, JNI_VERSION_1_6, JNIEnv, JNINativeMethod, JavaVM, jboolean, jbyteArray,
    jclass, jfloat, jfloatArray, jint, jintArray, jlong, jmethodID, jobject, jobjectArray, jstring,
    jvalue,
};

use super::ndk;
use super::{Msg, Surface, Touch, send, send_and_wait};
use crate::control::InputKind;

/// Call a `JNIEnv` function.
macro_rules! env_call {
    ($env:expr, $f:ident $(, $arg:expr)* $(,)?) => {
        ((**$env).v1_6.$f)($env $(, $arg)*)
    };
}

/// A JNI global reference or method id. Both are valid on every thread for
/// as long as the VM runs (global references until deleted).
#[derive(Clone, Copy)]
struct Global<T>(T);

// SAFETY: see `Global`: global references and method ids are not tied to
// the thread that made them.
unsafe impl<T> Send for Global<T> {}
// SAFETY: as above; the handles are immutable values.
unsafe impl<T> Sync for Global<T> {}

/// The `VisoActivity` methods the loop calls.
struct Methods {
    set_soft_keyboard: Global<jmethodID>,
    set_text_input: Global<jmethodID>,
    set_fill_fields: Global<jmethodID>,
    set_surrounding: Global<jmethodID>,
    set_edit_menu: Global<jmethodID>,
    set_loupe: Global<jmethodID>,
    set_pointer_icon: Global<jmethodID>,
    set_pointer_image: Global<jmethodID>,
    set_pointer_capture: Global<jmethodID>,
    set_fullscreen: Global<jmethodID>,
    set_clipboard: Global<jmethodID>,
    request_clipboard: Global<jmethodID>,
    set_title_text: Global<jmethodID>,
    finish: Global<jmethodID>,
    host_view: Global<jmethodID>,
    start_gamepads: Global<jmethodID>,
    rumble_gamepad: Global<jmethodID>,
    report_drawn: Global<jmethodID>,
    write_back: Global<jmethodID>,
    #[cfg(feature = "app-shortcuts")]
    set_shortcuts: Global<jmethodID>,
}

struct Java {
    vm: Global<*mut JavaVM>,
    methods: Methods,
    /// The live activity, a global reference; replaced when the system
    /// recreates the activity, null once it is destroyed.
    activity: Mutex<Global<jobject>>,
    /// Bumped each time `activity` is replaced or let go.
    generation: AtomicU64,
}

static JAVA: OnceLock<Java> = OnceLock::new();

/// The launch parameters of the run going on, from the `nativeStart` that
/// started it.
pub(super) struct Launch {
    pub density: f64,
    pub appearance: i32,
    pub font_scale: f32,
    pub locale: String,
    /// The launch intent's string extras, by name.
    pub vars: Vec<(String, String)>,
    /// Which run of the process it is, from 1: a first is a cold start,
    /// a later one a warm start.
    pub run: u32,
    /// When its activity started it.
    pub started: Instant,
}

static LAUNCH: Mutex<Option<Launch>> = Mutex::new(None);

/// The runs the process has started.
static RUNS: AtomicU32 = AtomicU32::new(0);

/// The loop thread of the run going on, or of the run that ended last.
static LOOP_THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `f` of the launch parameters of the run going on, once one started.
pub(super) fn with_launch<R>(f: impl FnOnce(&Launch) -> R) -> Option<R> {
    lock(&LAUNCH).as_ref().map(f)
}

/// The calling thread's `JNIEnv`, if it is attached to the VM.
fn env() -> Option<*mut JNIEnv> {
    let java = JAVA.get()?;
    let vm = java.vm.0;
    let mut env: *mut c_void = ptr::null_mut();
    // SAFETY: `vm` is the VM `JNI_OnLoad` received, valid for the process;
    // `GetEnv` only writes the out-pointer.
    let status = unsafe { ((**vm).v1_4.GetEnv)(vm, &mut env, JNI_VERSION_1_6) };
    (status == JNI_OK).then_some(env.cast())
}

/// Clear a pending Java exception after a call, logging it.
///
/// # Safety
/// `env` must be the calling thread's attached environment.
unsafe fn check(env: *mut JNIEnv) -> bool {
    // SAFETY: the caller's contract.
    unsafe {
        if env_call!(env, ExceptionCheck) {
            env_call!(env, ExceptionDescribe);
            env_call!(env, ExceptionClear);
            return false;
        }
    }
    true
}

/// Call a `void` method of the activity from the (attached) loop thread.
///
/// The activity is reached through [`with_activity`]'s local reference: a
/// recreated activity deletes the old global one on the UI thread, which
/// may happen while this thread calls.
fn call_void(method: impl FnOnce(&Methods) -> Global<jmethodID>, args: &[jvalue]) {
    let Some(java) = JAVA.get() else {
        return;
    };
    let id = method(&java.methods).0;
    with_activity(|env, activity| {
        // SAFETY: `activity` is a live local reference to a `VisoActivity`,
        // `id` one of its methods, and `args` matches that method's
        // signature (each caller below passes the arguments its Java
        // declaration takes).
        unsafe {
            env_call!(env, CallVoidMethodA, activity, id, args.as_ptr());
            check(env);
        }
    });
}

/// Call `f` on the (attached) loop thread with its environment and the
/// activity's host view, a local reference deleted afterwards.
pub(super) fn with_host_view<R>(f: impl FnOnce(*mut JNIEnv, jobject) -> R) -> Option<R> {
    let java = JAVA.get()?;
    with_activity(|env, activity| {
        // SAFETY: `activity` is a live local reference to a `VisoActivity`
        // and `host_view` its no-argument `hostView` method; the returned
        // local reference is deleted once `f` is done with it.
        unsafe {
            let view = env_call!(
                env,
                CallObjectMethodA,
                activity,
                java.methods.host_view.0,
                ptr::null()
            );
            if !check(env) || view.is_null() {
                return None;
            }
            let result = f(env, view);
            env_call!(env, DeleteLocalRef, view);
            Some(result)
        }
    })
    .flatten()
}

/// Call `f` on a thread attached to the VM with its environment and the
/// live `VisoActivity`, a local reference deleted afterwards. `None` when the
/// thread is not attached or no activity exists yet.
///
/// The activity outlives `f`'s calls into it; `f` must not keep the
/// reference past its return.
pub fn with_activity<R>(f: impl FnOnce(*mut JNIEnv, jobject) -> R) -> Option<R> {
    let (java, env) = (JAVA.get()?, env()?);
    // SAFETY: `env` is this thread's environment; the global reference is
    // live while the lock is held, and the local one made from it keeps the
    // activity alive until it is deleted after `f`.
    unsafe {
        let activity = {
            let slot = java.activity.lock().unwrap_or_else(|e| e.into_inner());
            if slot.0.is_null() {
                return None;
            }
            env_call!(env, NewLocalRef, slot.0)
        };
        if activity.is_null() {
            return None;
        }
        let result = f(env, activity);
        env_call!(env, DeleteLocalRef, activity);
        Some(result)
    }
}

/// A Java string from `text`, as a local reference, or null.
///
/// # Safety
/// `env` must be the calling thread's attached environment.
unsafe fn new_string(env: *mut JNIEnv, text: &str) -> jstring {
    let units: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: the caller's contract; `NewString` copies `units`.
    unsafe { env_call!(env, NewString, units.as_ptr(), units.len() as jint) }
}

/// A Rust string from a Java one (null is `None`).
///
/// # Safety
/// `env` must be the calling thread's attached environment and `s` a live
/// string reference or null.
unsafe fn read_string(env: *mut JNIEnv, s: jstring) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: the caller's contract; the region read stays within the
    // string's length.
    unsafe {
        let len = env_call!(env, GetStringLength, s);
        let mut units = vec![0u16; len.max(0) as usize];
        env_call!(env, GetStringRegion, s, 0, len, units.as_mut_ptr());
        Some(String::from_utf16_lossy(&units))
    }
}

/// The `(name, value)` pairs of the `String[]` `pairs`, which alternates
/// them; an empty list for null.
///
/// # Safety
///
/// `env` is the calling thread's `JNIEnv` and `pairs` a live `String[]` or
/// null.
unsafe fn read_pairs(env: *mut JNIEnv, pairs: jobjectArray) -> Vec<(String, String)> {
    // SAFETY: the caller's contract.
    let mut strings = unsafe { read_strings(env, pairs) }.into_iter();
    let mut vars = Vec::with_capacity(strings.len() / 2);
    while let (Some(name), Some(value)) = (strings.next(), strings.next()) {
        vars.push((name, value));
    }
    vars
}

/// The strings of the `String[]` `array`, a null one empty; an empty list
/// for null.
///
/// # Safety
///
/// `env` is the calling thread's `JNIEnv` and `array` a live `String[]` or
/// null.
unsafe fn read_strings(env: *mut JNIEnv, array: jobjectArray) -> Vec<String> {
    if array.is_null() {
        return Vec::new();
    }
    // SAFETY: the caller's contract; each element read is within the array
    // and its local reference is deleted once read.
    unsafe {
        let len = env_call!(env, GetArrayLength, array);
        let mut strings = Vec::with_capacity(len.max(0) as usize);
        for i in 0..len {
            let element = env_call!(env, GetObjectArrayElement, array, i);
            strings.push(read_string(env, element).unwrap_or_default());
            if !element.is_null() {
                env_call!(env, DeleteLocalRef, element);
            }
        }
        strings
    }
}

/// The launch intent's string extra `name`.
pub(crate) fn launch_var(name: &str) -> Option<String> {
    with_launch(|launch| {
        launch
            .vars
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.clone())
    })
    .flatten()
}

pub(super) fn set_soft_keyboard(show: bool) {
    call_void(|m| m.set_soft_keyboard, &[jvalue { z: show }]);
}

pub(super) fn set_text_input(
    caret: Option<[f32; 4]>,
    secure: bool,
    kind: InputKind,
    multiline: bool,
) {
    let [x, y, w, h] = caret.unwrap_or_default();
    // The `VisoView.KIND_*` constants.
    let kind = match kind {
        InputKind::Text => 0,
        InputKind::Digits => 1,
        InputKind::Integer => 2,
        InputKind::Decimal => 3,
        InputKind::Phone => 4,
        InputKind::Email => 5,
        InputKind::Url => 6,
        InputKind::Search => 7,
    };
    call_void(
        |m| m.set_text_input,
        &[
            jvalue { z: caret.is_some() },
            jvalue { z: secure },
            jvalue { i: kind },
            jvalue { z: multiline },
            jvalue { f: x },
            jvalue { f: y },
            jvalue { f: w },
            jvalue { f: h },
        ],
    );
}

/// Show the view the fields a fill service sees, by their virtual `ids`,
/// in its pixels at `density`.
pub(super) fn set_fill_fields(fields: &[crate::FillField], ids: &[i32], density: f64) {
    let Some(env) = env() else {
        return;
    };
    // An index into `VisoView.FILL_HINTS` each.
    let hints: Vec<jint> = fields
        .iter()
        .map(|f| {
            crate::Autofill::ALL
                .iter()
                .position(|&h| h == f.autofill)
                .map_or(-1, |at| at as jint)
        })
        .collect();
    // `VisoView.FILL_SECURE` and `FILL_FOCUSED`.
    let flags: Vec<jint> = fields
        .iter()
        .map(|f| jint::from(f.secure) | jint::from(f.focused) << 1)
        .collect();
    let px = |v: f64| (v * density).round() as jint;
    let bounds: Vec<jint> = fields
        .iter()
        .flat_map(|f| {
            let r = f.area;
            [px(r.x), px(r.y), px(r.width), px(r.height)]
        })
        .collect();
    // SAFETY: `env` is this thread's environment. Each local reference is
    // made here and deleted after the call; each array is sized for what is
    // copied into it.
    unsafe {
        let ids = new_ints(env, ids);
        let (hints, flags, bounds) = (
            new_ints(env, &hints),
            new_ints(env, &flags),
            new_ints(env, &bounds),
        );
        let texts = new_strings(env, fields.iter().map(|f| f.text.as_str()));
        let locals = [ids, hints, flags, bounds, texts];
        if check(env) && locals.iter().all(|l| !l.is_null()) {
            call_void(
                |m| m.set_fill_fields,
                &[
                    jvalue { l: ids },
                    jvalue { l: hints },
                    jvalue { l: flags },
                    jvalue { l: bounds },
                    jvalue { l: texts },
                ],
            );
        }
        for local in locals {
            if !local.is_null() {
                env_call!(env, DeleteLocalRef, local);
            }
        }
    }
}

/// Show the input method the text around the focused field's caret, its
/// selection and composition as UTF-16 offsets into it, or with `None` none.
pub(super) fn set_surrounding(text: Option<&crate::SurroundingText>) {
    let empty = crate::SurroundingText::default();
    let shown = text.unwrap_or(&empty);
    let units = |at: usize| {
        shown.text[..at.min(shown.text.len())]
            .encode_utf16()
            .count() as jint
    };
    let (c0, c1) = shown
        .composition
        .map_or((-1, -1), |(a, b)| (units(a), units(b)));
    with_string(&shown.text, |s| {
        call_void(
            |m| m.set_surrounding,
            &[
                jvalue { z: text.is_some() },
                jvalue { l: s },
                jvalue {
                    j: shown.offset as jlong,
                },
                jvalue {
                    i: units(shown.anchor),
                },
                jvalue {
                    i: units(shown.focus),
                },
                jvalue { i: c0 },
                jvalue { i: c1 },
            ],
        )
    });
}

/// Show the edit menu beside `at` (pixels: x, y, width, height) with the
/// `VisoView.MENU_*` `items`, or with `None` close it.
pub(super) fn set_edit_menu(menu: Option<([f32; 4], i32)>) {
    let ([x, y, w, h], items) = menu.unwrap_or_default();
    call_void(
        |m| m.set_edit_menu,
        &[
            jvalue { z: menu.is_some() },
            jvalue { f: x },
            jvalue { f: y },
            jvalue { f: w },
            jvalue { f: h },
            jvalue { i: items },
        ],
    );
}

/// Show the magnifier around `at` (pixels), or with `None` put it away.
pub(super) fn set_loupe(at: Option<[f32; 2]>) {
    let [x, y] = at.unwrap_or_default();
    call_void(
        |m| m.set_loupe,
        &[jvalue { z: at.is_some() }, jvalue { f: x }, jvalue { f: y }],
    );
}

pub(super) fn set_pointer_icon(icon: i32) {
    call_void(|m| m.set_pointer_icon, &[jvalue { i: icon }]);
}

/// Capture the mouse for relative motion, or let it go.
pub(super) fn set_pointer_capture(capture: bool) {
    call_void(|m| m.set_pointer_capture, &[jvalue { z: capture }]);
}

/// Show image cursor `id`, making its icon first from `image` — straight
/// ARGB pixels, their size and hotspot in pixels — when the activity has
/// none yet.
pub(super) fn set_pointer_image(id: i32, image: Option<(&[i32], u32, u32, [u32; 2])>) {
    let Some(env) = env() else {
        return;
    };
    let (pixels, w, h, [x, y]) = image.unwrap_or((&[], 0, 0, [0, 0]));
    let mut array: jintArray = ptr::null_mut();
    if image.is_some() {
        let Ok(len) = jint::try_from(pixels.len()) else {
            return;
        };
        // SAFETY: `env` is this thread's environment; the new array holds
        // `len` ints, exactly the region copied into it from `pixels`.
        unsafe {
            array = env_call!(env, NewIntArray, len);
            if !check(env) || array.is_null() {
                return;
            }
            env_call!(env, SetIntArrayRegion, array, 0, len, pixels.as_ptr());
        }
    }
    call_void(
        |m| m.set_pointer_image,
        &[
            jvalue { i: id },
            jvalue { l: array },
            jvalue { i: w as jint },
            jvalue { i: h as jint },
            jvalue { f: x as jfloat },
            jvalue { f: y as jfloat },
        ],
    );
    if !array.is_null() {
        // SAFETY: `array` is a local reference this function made.
        unsafe { env_call!(env, DeleteLocalRef, array) };
    }
}

/// Make `shortcuts` the launcher's menu for the app. Their subtitles are
/// left out: a shortcut's longer label stands in for its title where there
/// is room.
#[cfg(feature = "app-shortcuts")]
pub(super) fn set_shortcuts(shortcuts: &[crate::AppShortcut]) {
    let Some(env) = env() else {
        return;
    };
    let mut sizes = Vec::with_capacity(shortcuts.len() * 2);
    let mut argb = Vec::new();
    for shortcut in shortcuts {
        match &shortcut.icon {
            Some(icon) => {
                sizes.extend([icon.width() as jint, icon.height() as jint]);
                argb.extend(
                    icon.rgba()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&[r, g, b, a]| i32::from_be_bytes([a, r, g, b])),
                );
            }
            None => sizes.extend([0, 0]),
        }
    }
    // SAFETY: `env` is this thread's environment. Each local reference is
    // made here and deleted after the call; each array is sized for what is
    // copied into it.
    unsafe {
        let ids = new_strings(env, shortcuts.iter().map(|s| s.id.as_str()));
        let titles = new_strings(env, shortcuts.iter().map(|s| s.title.as_str()));
        let (sizes, argb) = (new_ints(env, &sizes), new_ints(env, &argb));
        let locals = [ids, titles, sizes, argb];
        if check(env) && locals.iter().all(|l| !l.is_null()) {
            call_void(
                |m| m.set_shortcuts,
                &[
                    jvalue { l: ids },
                    jvalue { l: titles },
                    jvalue { l: sizes },
                    jvalue { l: argb },
                ],
            );
        }
        for local in locals {
            if !local.is_null() {
                env_call!(env, DeleteLocalRef, local);
            }
        }
    }
}

/// A `String[]` of `texts`, as a local reference, or null.
///
/// # Safety
/// `env` must be the calling thread's attached environment.
unsafe fn new_strings<'a>(
    env: *mut JNIEnv,
    texts: impl ExactSizeIterator<Item = &'a str>,
) -> jobjectArray {
    let Ok(len) = jint::try_from(texts.len()) else {
        return ptr::null_mut();
    };
    // SAFETY: the caller's contract; each element set is within the array,
    // and its local reference is deleted once set.
    unsafe {
        let class = env_call!(env, FindClass, c"java/lang/String".as_ptr());
        if !check(env) || class.is_null() {
            return ptr::null_mut();
        }
        let array = env_call!(env, NewObjectArray, len, class, ptr::null_mut());
        env_call!(env, DeleteLocalRef, class);
        if !check(env) || array.is_null() {
            return ptr::null_mut();
        }
        for (i, text) in (0..len).zip(texts) {
            let s = new_string(env, text);
            env_call!(env, SetObjectArrayElement, array, i, s);
            if !s.is_null() {
                env_call!(env, DeleteLocalRef, s);
            }
        }
        array
    }
}

/// An `int[]` of `values`, as a local reference, or null.
///
/// # Safety
/// `env` must be the calling thread's attached environment.
unsafe fn new_ints(env: *mut JNIEnv, values: &[jint]) -> jintArray {
    let Ok(len) = jint::try_from(values.len()) else {
        return ptr::null_mut();
    };
    // SAFETY: the caller's contract; the new array holds `len` ints, exactly
    // the region copied into it.
    unsafe {
        let array = env_call!(env, NewIntArray, len);
        if check(env) && !array.is_null() {
            env_call!(env, SetIntArrayRegion, array, 0, len, values.as_ptr());
        }
        array
    }
}

pub(super) fn set_fullscreen(on: bool) {
    call_void(|m| m.set_fullscreen, &[jvalue { z: on }]);
}

pub(super) fn set_title(title: &str) {
    with_string(title, |s| {
        call_void(|m| m.set_title_text, &[jvalue { l: s }])
    });
}

/// Put one item of `text`, `html` and a `png` file, each optional, on the
/// clipboard under `label`, from any attached thread. The shell stores the
/// file on the calling thread.
pub(super) fn set_clipboard(
    text: Option<&str>,
    html: Option<&str>,
    png: Option<&[u8]>,
    label: &str,
) {
    let Some(env) = env() else { return };
    // SAFETY: `env` is this thread's environment. Each local reference is
    // made here, null where there is no part, and deleted after the call;
    // the byte array is sized for `png` before its region is filled.
    unsafe {
        let string = |text: Option<&str>| text.map_or(ptr::null_mut(), |t| new_string(env, t));
        let (text, html, label) = (string(text), string(html), new_string(env, label));
        let png = match png.and_then(|b| Some((b, jint::try_from(b.len()).ok()?))) {
            Some((bytes, len)) => {
                let array = env_call!(env, NewByteArray, len);
                if !array.is_null() {
                    env_call!(
                        env,
                        SetByteArrayRegion,
                        array,
                        0,
                        len,
                        bytes.as_ptr().cast()
                    );
                }
                array
            }
            None => ptr::null_mut(),
        };
        if check(env) && !label.is_null() {
            call_void(
                |m| m.set_clipboard,
                &[
                    jvalue { l: text },
                    jvalue { l: html },
                    jvalue { l: png },
                    jvalue { l: label },
                ],
            );
        }
        for local in [text, html, png, label] {
            if !local.is_null() {
                env_call!(env, DeleteLocalRef, local);
            }
        }
    }
}

/// Ask the shell to read the clipboard, image file and all if `image`, and
/// answer paste `id` through `nativePaste`; `false` if it could not be
/// asked.
pub(super) fn request_clipboard(image: bool, id: i64) -> bool {
    let Some(java) = JAVA.get() else {
        return false;
    };
    with_activity(|env, activity| {
        // SAFETY: as in `call_void`; `requestClipboard(boolean, long)` takes
        // these two arguments.
        unsafe {
            env_call!(
                env,
                CallVoidMethodA,
                activity,
                java.methods.request_clipboard.0,
                [jvalue { z: image }, jvalue { j: id }].as_ptr()
            );
            check(env)
        }
    })
    .unwrap_or(false)
}

pub(super) fn finish() {
    call_void(|m| m.finish, &[]);
}

/// The run drew its first frame: logs how long after its activity started
/// that was, and whether the run is the process's first (a cold start) or a
/// later one (warm), and tells the activity it is fully drawn, which the
/// system times from the launch intent (`Fully drawn` in logcat).
pub(super) fn report_drawn() {
    if let Some((run, took)) = with_launch(|l| (l.run, l.started.elapsed())) {
        let start = if run > 1 { "warm" } else { "cold" };
        log_info(&format!(
            "first frame {:.1} ms after the activity started ({start} start, run {run})",
            took.as_secs_f64() * 1e3
        ));
    }
    call_void(|m| m.report_drawn, &[]);
}

/// Asks the activity to report the gamepads.
pub(super) fn start_gamepads() {
    call_void(|m| m.start_gamepads, &[]);
}

/// Shakes input device `id`; whether it has a motor.
pub(super) fn rumble_gamepad(id: i32, strong: f32, weak: f32, ms: i32) -> bool {
    let Some(java) = JAVA.get() else {
        return false;
    };
    let args = [
        jvalue { i: id },
        jvalue { f: strong },
        jvalue { f: weak },
        jvalue { i: ms },
    ];
    with_activity(|env, activity| {
        // SAFETY: as in `call_void`; `rumbleGamepad(int, float, float, int)`
        // returns a boolean.
        unsafe {
            let shook = env_call!(
                env,
                CallBooleanMethodA,
                activity,
                java.methods.rumble_gamepad.0,
                args.as_ptr()
            );
            check(env) && shook
        }
    })
    .unwrap_or(false)
}

/// Write the copy at `path` of a document the app was handed back over the
/// document, through the app that lent it, on the calling (attached, not
/// main) thread. A path that is no such copy is the app's own file: there
/// is nothing to write back.
pub(super) fn write_back(path: &std::path::Path) -> Result<(), String> {
    let java = JAVA.get().ok_or("no Java VM")?;
    let path = path.to_string_lossy();
    with_activity(|env, activity| {
        // SAFETY: as in `call_void`; `writeBack(String)` returns a string or
        // null. Each local reference is deleted once read.
        unsafe {
            let text = new_string(env, &path);
            if !check(env) || text.is_null() {
                return Err("cannot make the path a Java string".to_owned());
            }
            let args = [jvalue { l: text }];
            let why = env_call!(
                env,
                CallObjectMethodA,
                activity,
                java.methods.write_back.0,
                args.as_ptr()
            );
            let thrown = !check(env);
            env_call!(env, DeleteLocalRef, text);
            if thrown {
                return Err("writing it back threw".to_owned());
            }
            let said = read_string(env, why);
            if !why.is_null() {
                env_call!(env, DeleteLocalRef, why);
            }
            said.map_or(Ok(()), Err)
        }
    })
    .unwrap_or_else(|| Err("no activity to write it back through".to_owned()))
}

/// Run `f` with `text` as a Java string local reference.
fn with_string(text: &str, f: impl FnOnce(jobject)) {
    let Some(env) = env() else { return };
    // SAFETY: `env` is this thread's environment; the local reference is
    // deleted once `f` is done with it.
    unsafe {
        let s = new_string(env, text);
        if !check(env) || s.is_null() {
            return;
        }
        f(s);
        env_call!(env, DeleteLocalRef, s);
    }
}

/// Attach the calling thread to the VM under `name`, for its life.
pub(super) fn attach_current_thread(name: &CStr) -> bool {
    let Some(java) = JAVA.get() else { return false };
    let vm = java.vm.0;
    #[repr(C)]
    struct AttachArgs {
        version: jint,
        name: *const c_char,
        group: jobject,
    }
    let mut args = AttachArgs {
        version: JNI_VERSION_1_6,
        name: name.as_ptr(),
        group: ptr::null_mut(),
    };
    let mut env: *mut c_void = ptr::null_mut();
    // SAFETY: `vm` is live for the process; `args` is a
    // `JavaVMAttachArgs` that outlives the call.
    unsafe { ((**vm).v1_4.AttachCurrentThread)(vm, &mut env, (&raw mut args).cast()) == JNI_OK }
}

pub(super) fn detach_current_thread() {
    if let Some(java) = JAVA.get() {
        let vm = java.vm.0;
        // SAFETY: called by a thread this module attached, as it ends, after
        // its last JNI call.
        unsafe { ((**vm).v1_4.DetachCurrentThread)(vm) };
    }
}

/// Fires once the logcat reader forwarded the last of stdout and stderr.
static LOG_DRAINED: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>> =
    std::sync::Mutex::new(None);

/// Ends the process with `code` once stdout and stderr reached logcat,
/// without the exit handlers: the activity's threads still run and would
/// race the handlers' teardown.
pub(super) fn exit(code: c_int) -> ! {
    // SAFETY: `/dev/null` replaces descriptors 1 and 2, closing the pipe's
    // last write ends, so the reader sees its end once it read the rest.
    unsafe {
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        if null >= 0 {
            libc::dup2(null, 1);
            libc::dup2(null, 2);
            libc::close(null);
        }
    }
    if let Some(drained) = LOG_DRAINED.lock().ok().and_then(|mut d| d.take()) {
        let _ = drained.recv_timeout(Duration::from_secs(1));
    }
    // SAFETY: ends the process at once; nothing runs after it.
    unsafe { libc::_exit(code) }
}

/// Route stdout and stderr to logcat, so panics and prints are visible:
/// once for the process, whatever runs it hosts.
fn redirect_output_to_logcat() {
    static REDIRECTED: Once = Once::new();
    REDIRECTED.call_once(redirect_output);
}

fn redirect_output() {
    let mut fds = [0 as c_int; 2];
    // SAFETY: `pipe` fills `fds`; `dup2` replaces descriptors 1 and 2,
    // which the process owns, with the pipe's write end.
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return;
        }
        libc::dup2(fds[1], 1);
        libc::dup2(fds[1], 2);
        libc::close(fds[1]);
    }
    // SAFETY: `fds[0]` is the pipe's read end, owned from here by the file.
    let reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let (drained, done) = std::sync::mpsc::channel();
    if let Ok(mut slot) = LOG_DRAINED.lock() {
        *slot = Some(done);
    }
    let _ = std::thread::Builder::new()
        .name("viso-log".into())
        .spawn(move || {
            let tag = c"viso";
            for line in BufReader::new(reader).split(b'\n').map_while(Result::ok) {
                let Ok(text) = CString::new(line) else {
                    continue;
                };
                // SAFETY: both strings are NUL-terminated and live for the
                // call.
                unsafe {
                    ndk::__android_log_write(ndk::ANDROID_LOG_INFO, tag.as_ptr(), text.as_ptr())
                };
            }
            let _ = drained.send(());
        });
}

/// Write a warning to logcat directly (usable before the redirect).
pub(super) fn log_warning(text: &str) {
    log(ndk::ANDROID_LOG_WARN, text);
}

/// Write a line of information to logcat directly.
fn log_info(text: &str) {
    log(ndk::ANDROID_LOG_INFO, text);
}

fn log(priority: c_int, text: &str) {
    if let Ok(text) = CString::new(text) {
        // SAFETY: both strings are NUL-terminated and live for the call.
        unsafe { ndk::__android_log_write(priority, c"viso".as_ptr(), text.as_ptr()) };
    }
}

/// The entry point the VM calls when `System.loadLibrary` loads the app.
///
/// # Safety
/// Called by the VM with a valid `JavaVM`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut JavaVM, _reserved: *mut c_void) -> jint {
    let mut env: *mut c_void = ptr::null_mut();
    // SAFETY: the VM calls this on a thread attached to it.
    if unsafe { ((**vm).v1_4.GetEnv)(vm, &mut env, JNI_VERSION_1_6) } != JNI_OK {
        return JNI_ERR;
    }
    let env: *mut JNIEnv = env.cast();
    // SAFETY: `env` is this thread's environment; `FindClass` runs from
    // `System.loadLibrary`, so it resolves through the app's class loader.
    // The method names and signatures match `VisoActivity.java`.
    unsafe {
        let class = env_call!(env, FindClass, c"dev/viso/VisoActivity".as_ptr());
        if !check(env) || class.is_null() {
            log_warning("dev.viso.VisoActivity not found");
            return JNI_ERR;
        }
        let method = |name: &CStr, sig: &CStr| {
            Global(env_call!(
                env,
                GetMethodID,
                class,
                name.as_ptr(),
                sig.as_ptr()
            ))
        };
        let methods = Methods {
            set_soft_keyboard: method(c"setSoftKeyboard", c"(Z)V"),
            set_text_input: method(c"setTextInput", c"(ZZIZFFFF)V"),
            set_fill_fields: method(c"setFillFields", c"([I[I[I[I[Ljava/lang/String;)V"),
            set_surrounding: method(c"setSurrounding", c"(ZLjava/lang/String;JIIII)V"),
            set_edit_menu: method(c"setEditMenu", c"(ZFFFFI)V"),
            set_loupe: method(c"setLoupe", c"(ZFF)V"),
            set_pointer_icon: method(c"setPointerIcon", c"(I)V"),
            set_pointer_image: method(c"setPointerImage", c"(I[IIIFF)V"),
            set_pointer_capture: method(c"setPointerCapture", c"(Z)V"),
            set_fullscreen: method(c"setFullscreen", c"(Z)V"),
            set_clipboard: method(
                c"setClipboard",
                c"(Ljava/lang/String;Ljava/lang/String;[BLjava/lang/String;)V",
            ),
            request_clipboard: method(c"requestClipboard", c"(ZJ)V"),
            set_title_text: method(c"setTitleText", c"(Ljava/lang/String;)V"),
            finish: method(c"finishFromNative", c"()V"),
            host_view: method(c"hostView", c"()Landroid/view/View;"),
            start_gamepads: method(c"startGamepads", c"()V"),
            rumble_gamepad: method(c"rumbleGamepad", c"(IFFI)Z"),
            report_drawn: method(c"reportDrawn", c"()V"),
            write_back: method(c"writeBack", c"(Ljava/lang/String;)Ljava/lang/String;"),
            #[cfg(feature = "app-shortcuts")]
            set_shortcuts: method(
                c"setShortcuts",
                c"([Ljava/lang/String;[Ljava/lang/String;[I[I)V",
            ),
        };
        if !check(env) {
            return JNI_ERR;
        }
        if !register_natives(env, class) {
            return JNI_ERR;
        }
        env_call!(env, DeleteLocalRef, class);
        let _ = JAVA.set(Java {
            vm: Global(vm),
            methods,
            activity: Mutex::new(Global(ptr::null_mut())),
            generation: AtomicU64::new(0),
        });
    }
    JNI_VERSION_1_6
}

/// # Safety
/// `env` must be the calling thread's environment and `class` the
/// `VisoActivity` class.
unsafe fn register_natives(env: *mut JNIEnv, class: jclass) -> bool {
    let natives: [(&CStr, &CStr, *mut c_void); 32] = [
        (
            c"nativeStart",
            c"(Ldev/viso/VisoActivity;FIFLjava/lang/String;[Ljava/lang/String;)V",
            native_start as *mut c_void,
        ),
        (c"nativeDestroy", c"()V", native_destroy as *mut c_void),
        (
            c"nativeActivityGone",
            c"(Ldev/viso/VisoActivity;)V",
            native_activity_gone as *mut c_void,
        ),
        (
            c"nativeSurfaceChanged",
            c"(Landroid/view/Surface;II)V",
            native_surface_changed as *mut c_void,
        ),
        (
            c"nativeSurfaceDestroyed",
            c"()V",
            native_surface_destroyed as *mut c_void,
        ),
        (c"nativeRedraw", c"()V", native_redraw as *mut c_void),
        (c"nativeLifecycle", c"(Z)V", native_lifecycle as *mut c_void),
        (c"nativeFocus", c"(Z)V", native_focus as *mut c_void),
        (c"nativeInsets", c"(IIIII)V", native_insets as *mut c_void),
        (
            c"nativeConfig",
            c"(FIFLjava/lang/String;)V",
            native_config as *mut c_void,
        ),
        (c"nativeCutouts", c"([I)V", native_cutouts as *mut c_void),
        (c"nativeLowMemory", c"()V", native_low_memory as *mut c_void),
        (
            c"nativeTouch",
            c"(II[I[F[III)V",
            native_touch as *mut c_void,
        ),
        (c"nativeScroll", c"(FFFFI)V", native_scroll as *mut c_void),
        (c"nativeMotion", c"(FF)V", native_motion as *mut c_void),
        (
            c"nativePointerCapture",
            c"(Z)V",
            native_pointer_capture as *mut c_void,
        ),
        (
            c"nativeKey",
            c"(IZZIILjava/lang/String;)V",
            native_key as *mut c_void,
        ),
        (
            c"nativePreedit",
            c"(Ljava/lang/String;I[III)V",
            native_preedit as *mut c_void,
        ),
        (
            c"nativeCommit",
            c"(Ljava/lang/String;)V",
            native_commit as *mut c_void,
        ),
        (c"nativeEdit", c"(I)V", native_edit as *mut c_void),
        (
            c"nativeImeEdit",
            c"(IJJLjava/lang/String;I)V",
            native_ime_edit as *mut c_void,
        ),
        (
            c"nativeFill",
            c"([I[Ljava/lang/String;)V",
            native_fill as *mut c_void,
        ),
        (
            c"nativeOpenUrl",
            c"(Ljava/lang/String;)V",
            native_open_url as *mut c_void,
        ),
        (
            c"nativeOpenFiles",
            c"([Ljava/lang/String;)V",
            native_open_files as *mut c_void,
        ),
        (
            c"nativeShortcut",
            c"(Ljava/lang/String;)V",
            native_shortcut as *mut c_void,
        ),
        (
            c"nativePadAdded",
            c"(ILjava/lang/String;Z)V",
            native_pad_added as *mut c_void,
        ),
        (
            c"nativePadRemoved",
            c"(I)V",
            native_pad_removed as *mut c_void,
        ),
        (c"nativePadKey", c"(IIZ)V", native_pad_key as *mut c_void),
        (
            c"nativePadMotion",
            c"(IFFFFFFFFFF)V",
            native_pad_motion as *mut c_void,
        ),
        (c"nativeDrag", c"(IFFIZ)I", native_drag as *mut c_void),
        (
            c"nativeDrop",
            c"(FFLjava/lang/String;Ljava/lang/String;[Ljava/lang/String;)V",
            native_drop as *mut c_void,
        ),
        (
            c"nativePaste",
            c"(JZLjava/lang/String;Ljava/lang/String;[B)V",
            native_paste as *mut c_void,
        ),
    ];
    let methods: Vec<JNINativeMethod> = natives
        .iter()
        .map(|(name, sig, f)| JNINativeMethod {
            name: name.as_ptr().cast_mut(),
            signature: sig.as_ptr().cast_mut(),
            fnPtr: *f,
        })
        .collect();
    // SAFETY: the caller's contract; each function pointer has the
    // `(JNIEnv*, jclass, args…)` signature its descriptor declares.
    unsafe {
        env_call!(
            env,
            RegisterNatives,
            class,
            methods.as_ptr(),
            methods.len() as jint
        ) == JNI_OK
            && check(env)
    }
}

// The natives. Each runs on the UI thread with a valid `env`.

extern "system" fn native_start(
    env: *mut JNIEnv,
    _class: jclass,
    activity: jobject,
    density: jfloat,
    appearance: jint,
    font_scale: jfloat,
    locale: jstring,
    extras: jobjectArray,
) {
    let Some(java) = JAVA.get() else { return };
    let started = Instant::now();
    // SAFETY: `locale` is a live string or null.
    let locale = unsafe { read_string(env, locale) }.unwrap_or_default();
    // SAFETY: `extras` is a live `String[]` of names and values, or null.
    let vars = unsafe { read_pairs(env, extras) };
    // SAFETY: `activity` is a live local reference; the global reference
    // made from it replaces (and deletes) the previous activity's, under the
    // lock every reader takes.
    unsafe {
        let global = env_call!(env, NewGlobalRef, activity);
        let mut slot = java.activity.lock().unwrap_or_else(|e| e.into_inner());
        if !slot.0.is_null() {
            env_call!(env, DeleteGlobalRef, slot.0);
        }
        slot.0 = global;
        java.generation.fetch_add(1, Ordering::AcqRel);
    }
    // SAFETY: as above; `activity` is a live `Context`.
    unsafe { set_application_context(env, java, activity) };
    let recreated = vec![
        Msg::Config {
            density: f64::from(density),
            appearance,
            font_scale,
            locale: locale.clone(),
        },
        Msg::Recreated,
    ];
    if super::continue_run(recreated) {
        return;
    }
    // No run goes on: this activity starts one, in a process an earlier run
    // may have left. That run's thread has only its last calls to make; it
    // is joined so none of them overlaps the new run.
    if let Some(ended) = lock(&LOOP_THREAD).take() {
        let _ = ended.join();
    }
    let run = RUNS.fetch_add(1, Ordering::AcqRel) + 1;
    *lock(&LAUNCH) = Some(Launch {
        density: f64::from(density),
        appearance,
        font_scale,
        locale,
        vars,
        run,
        started,
    });
    redirect_output_to_logcat();
    match std::thread::Builder::new()
        .name("viso-main".into())
        .stack_size(8 << 20)
        .spawn(super::loop_thread)
    {
        Ok(thread) => *lock(&LOOP_THREAD) = Some(thread),
        Err(_) => log_warning("could not start the app thread"),
    }
}

/// The app ends with its activity: the loop closes the window, `main`
/// returns and tears down (the GPU device, the persisted state, the JNI
/// attachment, the framework's per-run state). When the run left the
/// process reusable, the process stays for the next launch, a warm start.
/// Otherwise, or when `main` does not return in time, the process ends here,
/// without the exit handlers that would race a thread still tearing down,
/// and this does not return.
extern "system" fn native_destroy(_env: *mut JNIEnv, _class: jclass) {
    send_and_wait(Msg::Destroy, Duration::from_secs(2));
    if !super::wait_done(Duration::from_secs(3)) {
        log_warning("the app did not finish its teardown in time");
        exit(0);
    }
    if !super::reusable() {
        exit(0);
    }
}

/// `activity` is destroyed: the slot lets it go now, not at the next start,
/// unless a recreated activity already took the slot.
extern "system" fn native_activity_gone(env: *mut JNIEnv, _class: jclass, activity: jobject) {
    let Some(java) = JAVA.get() else { return };
    let mut slot = java.activity.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: `env` is this thread's environment, `activity` a live local
    // reference and the slot a live global one, deleted under the lock.
    unsafe {
        if !slot.0.is_null() && env_call!(env, IsSameObject, slot.0, activity) {
            env_call!(env, DeleteGlobalRef, slot.0);
            slot.0 = ptr::null_mut();
            java.generation.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// Hand `ndk-context` the VM and the Application context of `activity`, the
/// first time: a global reference kept for the process and never released,
/// so a library on any thread may copy the raw context and keep it. The
/// Activity, which recreation replaces, is reached through
/// [`viso_android_activity`] instead.
///
/// # Safety
/// `env` is the calling thread's environment and `activity` a live
/// `Context`.
unsafe fn set_application_context(env: *mut JNIEnv, java: &Java, activity: jobject) {
    static SET: OnceLock<()> = OnceLock::new();
    if SET.get().is_some() {
        return;
    }
    // SAFETY: the caller's contract; the method is `Context`'s.
    unsafe {
        let class = env_call!(env, GetObjectClass, activity);
        let method = env_call!(
            env,
            GetMethodID,
            class,
            c"getApplicationContext".as_ptr(),
            c"()Landroid/content/Context;".as_ptr()
        );
        env_call!(env, DeleteLocalRef, class);
        if !check(env) || method.is_null() {
            return;
        }
        let app = env_call!(env, CallObjectMethodA, activity, method, ptr::null());
        if !check(env) || app.is_null() {
            return;
        }
        let global = env_call!(env, NewGlobalRef, app);
        env_call!(env, DeleteLocalRef, app);
        if SET.set(()).is_ok() {
            ndk_context::initialize_android_context(java.vm.0.cast(), global.cast());
        }
    }
}

/// A local reference of the calling thread to the activity shown now, or
/// null: what a library outside the framework calls to reach the Activity
/// (`viso_android_env::with_activity`). The reference keeps the activity
/// alive for the caller even if it is replaced meanwhile.
///
/// # Safety
/// `env` is the calling thread's attached `JNIEnv`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn viso_android_activity(env: *mut JNIEnv) -> jobject {
    let Some(java) = JAVA.get() else {
        return ptr::null_mut();
    };
    if env.is_null() {
        return ptr::null_mut();
    }
    let slot = java.activity.lock().unwrap_or_else(|e| e.into_inner());
    if slot.0.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the caller's contract; the global reference is live while the
    // lock is held.
    unsafe { env_call!(env, NewLocalRef, slot.0) }
}

/// How many times the activity has been replaced or let go: a library
/// caching something of one activity drops it when this moves.
#[unsafe(no_mangle)]
pub extern "C" fn viso_android_activity_generation() -> u64 {
    JAVA.get()
        .map_or(0, |java| java.generation.load(Ordering::Acquire))
}

extern "system" fn native_surface_changed(
    env: *mut JNIEnv,
    _class: jclass,
    surface: jobject,
    width: jint,
    height: jint,
) {
    // SAFETY: `surface` is a live `android.view.Surface`; the returned
    // window carries a reference the loop thread releases.
    let window = unsafe { ndk::ANativeWindow_fromSurface(env, surface) };
    if window.is_null() {
        return;
    }
    let size = (width.max(0) as u32, height.max(0) as u32);
    let serial = super::surface_serial();
    send(Msg::Surface(Surface {
        window,
        size,
        serial,
    }));
}

/// The surface goes once the loop has given up its swapchain. Past the
/// deadline the surface is marked lost first, so the loop never presents to
/// it: the queued loss is still handled, and the window it holds a
/// reference to stays valid memory, refusing the frames.
extern "system" fn native_surface_destroyed(_env: *mut JNIEnv, _class: jclass) {
    super::surface_lost();
    if !send_and_wait(Msg::SurfaceDestroyed, Duration::from_secs(2)) {
        log_warning("the surface went before the loop let it go");
    }
}

extern "system" fn native_redraw(_env: *mut JNIEnv, _class: jclass) {
    send(Msg::Redraw);
}

/// The activity starts or stops. A stop waits until the app heard it and
/// made its persisted state durable: the last save point the system
/// guarantees.
extern "system" fn native_lifecycle(_env: *mut JNIEnv, _class: jclass, visible: jboolean) {
    if visible {
        send(Msg::Visible(true));
    } else if !send_and_wait(Msg::Visible(false), Duration::from_secs(2)) {
        log_warning("the app did not finish suspending in time");
    }
}

extern "system" fn native_focus(_env: *mut JNIEnv, _class: jclass, focused: jboolean) {
    send(Msg::Focus(focused));
}

extern "system" fn native_insets(
    _env: *mut JNIEnv,
    _class: jclass,
    top: jint,
    left: jint,
    bottom: jint,
    right: jint,
    ime: jint,
) {
    send(Msg::LogicalInsets {
        bars: [top, left, bottom, right],
        ime,
    });
}

extern "system" fn native_config(
    env: *mut JNIEnv,
    _class: jclass,
    density: jfloat,
    appearance: jint,
    font_scale: jfloat,
    locale: jstring,
) {
    // SAFETY: `locale` is a live string or null.
    let locale = unsafe { read_string(env, locale) }.unwrap_or_default();
    send(Msg::Config {
        density: f64::from(density),
        appearance,
        font_scale,
        locale,
    });
}

extern "system" fn native_cutouts(env: *mut JNIEnv, _class: jclass, rects: jintArray) {
    // SAFETY: `rects` is a live `int[]`; the region read stays within the
    // length the VM reports.
    let values = unsafe {
        let len = env_call!(env, GetArrayLength, rects).max(0);
        let mut values = vec![0; len as usize];
        env_call!(env, GetIntArrayRegion, rects, 0, len, values.as_mut_ptr());
        if !check(env) {
            return;
        }
        values
    };
    let rects = values.as_chunks::<4>().0.to_vec();
    send(Msg::Cutouts(rects));
}

extern "system" fn native_low_memory(_env: *mut JNIEnv, _class: jclass) {
    send(Msg::LowMemory);
}

extern "system" fn native_touch(
    env: *mut JNIEnv,
    _class: jclass,
    action: jint,
    action_index: jint,
    ids: jintArray,
    samples: jfloatArray,
    tools: jintArray,
    buttons: jint,
    meta: jint,
) {
    // SAFETY: the arrays are live Java arrays of the lengths read here; each
    // region read stays within them (`samples` holds three floats a
    // pointer).
    let touch = unsafe {
        let count = env_call!(env, GetArrayLength, ids).max(0);
        if env_call!(env, GetArrayLength, samples) < count * 3
            || env_call!(env, GetArrayLength, tools) < count
        {
            return;
        }
        let n = count as usize;
        let mut touch = Touch {
            action,
            action_index: action_index.max(0) as usize,
            ids: vec![0; n],
            samples: vec![0.0; n * 3],
            tools: vec![0; n],
            buttons,
            meta,
        };
        env_call!(
            env,
            GetIntArrayRegion,
            ids,
            0,
            count,
            touch.ids.as_mut_ptr()
        );
        env_call!(
            env,
            GetFloatArrayRegion,
            samples,
            0,
            count * 3,
            touch.samples.as_mut_ptr()
        );
        env_call!(
            env,
            GetIntArrayRegion,
            tools,
            0,
            count,
            touch.tools.as_mut_ptr()
        );
        touch
    };
    send(Msg::Touch(touch));
}

extern "system" fn native_scroll(
    _env: *mut JNIEnv,
    _class: jclass,
    x: jfloat,
    y: jfloat,
    dx: jfloat,
    dy: jfloat,
    meta: jint,
) {
    send(Msg::Scroll {
        at: [x, y],
        delta: [dx, dy],
        meta,
    });
}

extern "system" fn native_motion(_env: *mut JNIEnv, _class: jclass, dx: jfloat, dy: jfloat) {
    send(Msg::Motion([dx, dy]));
}

extern "system" fn native_pointer_capture(_env: *mut JNIEnv, _class: jclass, captured: jboolean) {
    send(Msg::PointerCapture(captured));
}

extern "system" fn native_key(
    env: *mut JNIEnv,
    _class: jclass,
    code: jint,
    pressed: jboolean,
    repeat: jboolean,
    meta: jint,
    base: jint,
    text: jstring,
) {
    // SAFETY: `text` is a live string or null.
    let text = unsafe { read_string(env, text) };
    send(Msg::Key {
        code,
        pressed,
        repeat,
        meta,
        base,
        text,
    });
}

extern "system" fn native_pad_added(
    env: *mut JNIEnv,
    _class: jclass,
    id: jint,
    name: jstring,
    rumble: jboolean,
) {
    // SAFETY: `name` is a live string or null.
    let name = unsafe { read_string(env, name) }.unwrap_or_default();
    send(Msg::PadAdded { id, name, rumble });
}

extern "system" fn native_pad_removed(_env: *mut JNIEnv, _class: jclass, id: jint) {
    send(Msg::PadRemoved(id));
}

extern "system" fn native_pad_key(
    _env: *mut JNIEnv,
    _class: jclass,
    id: jint,
    code: jint,
    pressed: jboolean,
) {
    send(Msg::PadKey { id, code, pressed });
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_pad_motion(
    _env: *mut JNIEnv,
    _class: jclass,
    id: jint,
    x: jfloat,
    y: jfloat,
    z: jfloat,
    rz: jfloat,
    hat_x: jfloat,
    hat_y: jfloat,
    left: jfloat,
    right: jfloat,
    brake: jfloat,
    gas: jfloat,
) {
    send(Msg::PadMotion {
        id,
        axes: [x, y, z, rz, hat_x, hat_y, left, right, brake, gas],
    });
}

extern "system" fn native_preedit(
    env: *mut JNIEnv,
    _class: jclass,
    text: jstring,
    caret: jint,
    clauses: jintArray,
    selected_start: jint,
    selected_end: jint,
) {
    // SAFETY: `text` is a live string or null.
    let text = unsafe { read_string(env, text) }.unwrap_or_default();
    // SAFETY: `clauses` is a live `int[]`; the region read stays within the
    // length the VM reports.
    let bounds = unsafe {
        let len = env_call!(env, GetArrayLength, clauses).max(0);
        let mut values = vec![0; len as usize];
        env_call!(env, GetIntArrayRegion, clauses, 0, len, values.as_mut_ptr());
        if !check(env) {
            return;
        }
        values
    };
    let unit = |v: jint| v.max(0) as usize;
    let clauses = bounds
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[a, b]| (unit(a), unit(b)))
        .collect();
    let selected = (selected_start >= 0).then(|| (unit(selected_start), unit(selected_end)));
    send(Msg::Preedit {
        text,
        caret_utf16: unit(caret),
        clauses,
        selected,
    });
}

extern "system" fn native_commit(env: *mut JNIEnv, _class: jclass, text: jstring) {
    // SAFETY: `text` is a live string or null.
    if let Some(text) = unsafe { read_string(env, text) } {
        send(Msg::Commit(text));
    }
}

/// An input method's edit of the text around the caret: replace (0),
/// recompose (1) or select (2), at byte offsets of the field's text.
extern "system" fn native_ime_edit(
    env: *mut JNIEnv,
    _class: jclass,
    kind: jint,
    start: jlong,
    end: jlong,
    text: jstring,
    caret: jint,
) {
    // SAFETY: `text` is a live string or null.
    let text = unsafe { read_string(env, text) }.unwrap_or_default();
    let at = |v: jlong| usize::try_from(v).unwrap_or(0);
    let edit = match kind {
        0 => crate::ImeEdit::Replace {
            range: at(start)..at(end),
            text,
        },
        1 => crate::ImeEdit::Recompose {
            range: at(start)..at(end),
            text,
            caret: usize::try_from(caret).unwrap_or(0),
        },
        _ => crate::ImeEdit::Select {
            anchor: at(start),
            focus: at(end),
        },
    };
    send(Msg::ImeEdit(edit));
}

extern "system" fn native_fill(
    env: *mut JNIEnv,
    _class: jclass,
    ids: jintArray,
    texts: jobjectArray,
) {
    // SAFETY: `ids` is a live `int[]`, `texts` a live `String[]`; the region
    // read stays within the length the VM reports.
    let (ids, texts) = unsafe {
        let len = env_call!(env, GetArrayLength, ids).max(0);
        let mut values = vec![0; len as usize];
        env_call!(env, GetIntArrayRegion, ids, 0, len, values.as_mut_ptr());
        if !check(env) {
            return;
        }
        (values, read_strings(env, texts))
    };
    send(Msg::Fill(ids.into_iter().zip(texts).collect()));
}

extern "system" fn native_edit(_env: *mut JNIEnv, _class: jclass, action: jint) {
    send(Msg::Edit(action));
}

extern "system" fn native_open_url(env: *mut JNIEnv, _class: jclass, url: jstring) {
    // SAFETY: `url` is a live string or null.
    if let Some(url) = unsafe { read_string(env, url) } {
        send(Msg::OpenUrl(url));
    }
}

extern "system" fn native_shortcut(env: *mut JNIEnv, _class: jclass, id: jstring) {
    // SAFETY: `id` is a live string or null.
    if let Some(id) = unsafe { read_string(env, id) } {
        send(Msg::Shortcut(id));
    }
}

extern "system" fn native_open_files(env: *mut JNIEnv, _class: jclass, paths: jobjectArray) {
    // SAFETY: `paths` is a live `String[]` or null.
    let paths: Vec<std::path::PathBuf> = unsafe { read_strings(env, paths) }
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(Into::into)
        .collect();
    if !paths.is_empty() {
        send(Msg::OpenFiles(paths));
    }
}

extern "system" fn native_drag(
    _env: *mut JNIEnv,
    _class: jclass,
    phase: jint,
    x: jfloat,
    y: jfloat,
    kinds: jint,
    answer: jboolean,
) -> jint {
    let msg = Msg::Drag {
        leave: phase == 1,
        at: [x, y],
        kinds,
    };
    if answer {
        send_and_wait(msg, Duration::from_millis(500));
    } else {
        send(msg);
    }
    super::drop_answer()
}

extern "system" fn native_drop(
    env: *mut JNIEnv,
    _class: jclass,
    x: jfloat,
    y: jfloat,
    text: jstring,
    link: jstring,
    files: jobjectArray,
) {
    // SAFETY: each is a live string, a live `String[]`, or null.
    let (text, link, files) = unsafe {
        (
            read_string(env, text),
            read_string(env, link),
            read_strings(env, files),
        )
    };
    send(Msg::Drop {
        at: [x, y],
        text,
        link,
        files: files.into_iter().map(Into::into).collect(),
    });
}

/// The shell read the clipboard for paste `id`, on a thread of its own.
extern "system" fn native_paste(
    env: *mut JNIEnv,
    _class: jclass,
    id: jlong,
    own: jboolean,
    text: jstring,
    html: jstring,
    image: jbyteArray,
) {
    // SAFETY: each is a live string, a live `byte[]`, or null.
    let (text, html, image) = unsafe {
        (
            read_string(env, text),
            read_string(env, html),
            read_bytes(env, image),
        )
    };
    send(Msg::Paste {
        id,
        own,
        data: crate::ClipboardData {
            text,
            html,
            image: image.map(crate::ClipboardImage::encoded),
        },
    });
}

/// The bytes of the `byte[]` `array`; `None` for null.
///
/// # Safety
///
/// `env` is the calling thread's `JNIEnv` and `array` a live `byte[]` or
/// null.
unsafe fn read_bytes(env: *mut JNIEnv, array: jbyteArray) -> Option<Vec<u8>> {
    if array.is_null() {
        return None;
    }
    // SAFETY: the caller's contract; the region read is the array's length.
    unsafe {
        let len = env_call!(env, GetArrayLength, array);
        let mut bytes = vec![0u8; len.max(0) as usize];
        env_call!(
            env,
            GetByteArrayRegion,
            array,
            0,
            len,
            bytes.as_mut_ptr().cast()
        );
        check(env).then_some(bytes)
    }
}
