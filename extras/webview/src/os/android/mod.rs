//! Android: an `android.webkit.WebView`, driven through the
//! `dev.viso.webview.VisoWebView` Java class this crate carries, inside a
//! clipping layout added to the activity's content over the Viso surface.
//!
//! The class is compiled into a dex at build time and loaded through an
//! `InMemoryDexClassLoader` under the app's class loader. The VM and the
//! Application context come from the framework through `ndk-context`,
//! and each web view is made in the Activity the framework shows then.
//! Calls go from the window's thread to the Java object, which posts them to
//! the UI thread; what the web view reports arrives on the UI thread and is
//! sent to the node through its `NativeSender`, which the Java side lets go
//! once it is closed.

use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::ptr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

use jni_sys::{
    JNI_OK, JNI_VERSION_1_6, JNIEnv, JNINativeMethod, JavaVM, jboolean, jclass, jfloat, jint,
    jlong, jmethodID, jobject, jstring, jvalue,
};
use viso::services::{Completer, ServiceError};
use viso::ui::native::{NativePlace, NativeSender};

use crate::{WebEvent, WebSettings, WebSource};

/// Call a `JNIEnv` function.
macro_rules! env_call {
    ($env:expr, $f:ident $(, $arg:expr)* $(,)?) => {
        ((**$env).v1_6.$f)($env $(, $arg)*)
    };
}

/// The Java half, compiled by the build script.
const DEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/classes.dex"));

// The reports, as the Java side numbers them.
const STARTED: jint = 0;
const PROGRESS: jint = 1;
const LOADED: jint = 2;
const FAILED: jint = 3;
const TITLE: jint = 4;
const HISTORY: jint = 5;

/// The VM, the class and its methods, valid on every thread for as long as
/// the process runs. The activity is not kept: the framework replaces it when
/// it is recreated, so each web view reads the current one.
struct Java {
    vm: *mut JavaVM,
    class: jclass,
    new: jmethodID,
    place: jmethodID,
    load_url: jmethodID,
    load_html: jmethodID,
    reload: jmethodID,
    stop: jmethodID,
    go: jmethodID,
    eval: jmethodID,
    close: jmethodID,
}

// SAFETY: the VM, global references and method ids are not tied to the
// thread that made them, and none is deleted.
unsafe impl Send for Java {}
// SAFETY: as above; the values are never written after they are set.
unsafe impl Sync for Java {}

static JAVA: OnceLock<Option<Java>> = OnceLock::new();

/// The Java half, loaded on first use; `None` without an app, or where it
/// would not load.
fn java() -> Option<&'static Java> {
    JAVA.get_or_init(|| {
        // `ndk-context` panics when the framework never set it.
        let context = std::panic::catch_unwind(ndk_context::android_context).ok()?;
        let vm: *mut JavaVM = context.vm().cast();
        let app: jobject = context.context().cast();
        if vm.is_null() || app.is_null() {
            return None;
        }
        let env = attached(vm)?;
        // SAFETY: this thread's environment; `app` is the framework's global
        // reference to the Application context, never deleted; every local
        // reference made here is freed by the frame popped before returning,
        // those kept made global.
        unsafe {
            if env_call!(env, PushLocalFrame, 16) != JNI_OK {
                return None;
            }
            let java = load(env, vm, app);
            clear(env);
            env_call!(env, PopLocalFrame, ptr::null_mut());
            java
        }
    })
    .as_ref()
}

/// A local reference to the activity the framework shows now, which it keeps
/// current across recreation; null without one. The caller deletes it, or
/// lets its local frame go.
///
/// # Safety
///
/// `env` is the calling thread's environment.
unsafe fn current_activity(env: *mut JNIEnv) -> jobject {
    // SAFETY: the caller's contract; the reference is a new local one of
    // this thread, which keeps that activity reachable even if the framework
    // moves on to a recreated one meanwhile.
    unsafe { viso_android_activity(env) }
}

unsafe extern "C" {
    /// The framework's platform layer: a new local reference to the activity
    /// it shows now, or null.
    fn viso_android_activity(env: *mut JNIEnv) -> jobject;
}

/// The class from the dex under `context`'s class loader, its natives
/// registered.
///
/// # Safety
///
/// `env` is the calling thread's environment, inside a local frame, and
/// `context` a live reference to an Android `Context`.
unsafe fn load(env: *mut JNIEnv, vm: *mut JavaVM, context: jobject) -> Option<Java> {
    // SAFETY: the caller's contract; each method is looked up with its own
    // descriptor and called with arguments of those types. The dex is
    // static, so the direct buffer over it outlives the loader's reads.
    unsafe {
        let context_class = env_call!(env, GetObjectClass, context);
        let get_loader = method(
            env,
            context_class,
            c"getClassLoader",
            c"()Ljava/lang/ClassLoader;",
        )?;
        let parent = env_call!(env, CallObjectMethodA, context, get_loader, ptr::null());
        if !clear(env) || parent.is_null() {
            return None;
        }
        let bytes = env_call!(
            env,
            NewDirectByteBuffer,
            DEX.as_ptr().cast_mut().cast(),
            DEX.len() as jlong
        );
        let loader_class = env_call!(
            env,
            FindClass,
            c"dalvik/system/InMemoryDexClassLoader".as_ptr()
        );
        if !clear(env) || bytes.is_null() || loader_class.is_null() {
            return None;
        }
        let made = method(
            env,
            loader_class,
            c"<init>",
            c"(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V",
        )?;
        let loader = env_call!(
            env,
            NewObjectA,
            loader_class,
            made,
            [jvalue { l: bytes }, jvalue { l: parent }].as_ptr()
        );
        let load_class = method(
            env,
            loader_class,
            c"loadClass",
            c"(Ljava/lang/String;)Ljava/lang/Class;",
        )?;
        if !clear(env) || loader.is_null() {
            return None;
        }
        let name = env_call!(env, NewStringUTF, c"dev.viso.webview.VisoWebView".as_ptr());
        let class = env_call!(
            env,
            CallObjectMethodA,
            loader,
            load_class,
            [jvalue { l: name }].as_ptr()
        );
        if !clear(env) || class.is_null() {
            return None;
        }
        let natives = [
            JNINativeMethod {
                name: c"nativeEvent".as_ptr().cast_mut(),
                signature: c"(JILjava/lang/String;FZZ)V".as_ptr().cast_mut(),
                fnPtr: native_event as *mut c_void,
            },
            JNINativeMethod {
                name: c"nativeEval".as_ptr().cast_mut(),
                signature: c"(JLjava/lang/String;)V".as_ptr().cast_mut(),
                fnPtr: native_eval as *mut c_void,
            },
            JNINativeMethod {
                name: c"nativeRelease".as_ptr().cast_mut(),
                signature: c"(J)V".as_ptr().cast_mut(),
                fnPtr: native_release as *mut c_void,
            },
        ];
        if env_call!(
            env,
            RegisterNatives,
            class,
            natives.as_ptr(),
            natives.len() as jint
        ) != JNI_OK
        {
            clear(env);
            return None;
        }
        Some(Java {
            vm,
            new: method(
                env,
                class,
                c"<init>",
                c"(Landroid/app/Activity;JZZLjava/lang/String;)V",
            )?,
            place: method(env, class, c"place", c"(ZIIIIIIII)V")?,
            load_url: method(env, class, c"loadUrl", c"(Ljava/lang/String;)V")?,
            load_html: method(
                env,
                class,
                c"loadHtml",
                c"(Ljava/lang/String;Ljava/lang/String;)V",
            )?,
            reload: method(env, class, c"reload", c"()V")?,
            stop: method(env, class, c"stop", c"()V")?,
            go: method(env, class, c"go", c"(I)V")?,
            eval: method(env, class, c"eval", c"(Ljava/lang/String;J)V")?,
            close: method(env, class, c"close", c"()V")?,
            class: env_call!(env, NewGlobalRef, class),
        })
    }
}

/// The method `name` of `class`, or `None` (its exception cleared).
///
/// # Safety
///
/// `env` is the calling thread's environment and `class` a live class.
unsafe fn method(
    env: *mut JNIEnv,
    class: jclass,
    name: &CStr,
    signature: &CStr,
) -> Option<jmethodID> {
    // SAFETY: the caller's contract.
    unsafe {
        let id = env_call!(env, GetMethodID, class, name.as_ptr(), signature.as_ptr());
        (clear(env) && !id.is_null()).then_some(id)
    }
}

/// Clears a pending exception; whether there was none.
///
/// # Safety
///
/// `env` is the calling thread's environment.
unsafe fn clear(env: *mut JNIEnv) -> bool {
    // SAFETY: the caller's contract.
    unsafe {
        if env_call!(env, ExceptionCheck) {
            env_call!(env, ExceptionClear);
            return false;
        }
    }
    true
}

/// The calling thread's environment, attaching it to `vm` first if it is
/// not.
fn attached(vm: *mut JavaVM) -> Option<*mut JNIEnv> {
    let mut env: *mut c_void = ptr::null_mut();
    // SAFETY: `vm` is the process's VM; both calls only write the
    // out-pointer. A thread attached here stays attached, as a daemon.
    unsafe {
        if ((**vm).v1_4.GetEnv)(vm, &mut env, JNI_VERSION_1_6) != JNI_OK
            && ((**vm).v1_4.AttachCurrentThreadAsDaemon)(vm, &mut env, ptr::null_mut()) != JNI_OK
        {
            return None;
        }
    }
    Some(env.cast())
}

/// A Java string from `text`, as a local reference.
///
/// # Safety
///
/// `env` is the calling thread's environment.
unsafe fn new_string(env: *mut JNIEnv, text: &str) -> jobject {
    let units: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: the caller's contract; `NewString` copies `units`.
    unsafe { env_call!(env, NewString, units.as_ptr(), units.len() as jint) }
}

/// The text of Java string `s`, `None` for null.
///
/// # Safety
///
/// `env` is the calling thread's environment and `s` null or a live string.
unsafe fn string(env: *mut JNIEnv, s: jstring) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: the caller's contract; the characters are read and released.
    unsafe {
        let len = env_call!(env, GetStringLength, s);
        let chars = env_call!(env, GetStringChars, s, ptr::null_mut());
        if chars.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(chars, len as usize);
        let text = String::from_utf16_lossy(units);
        env_call!(env, ReleaseStringChars, s, chars);
        Some(text)
    }
}

/// `VisoWebView.nativeEvent`: a report, sent to the node.
///
/// `sender` is the browser's boxed `NativeSender`, which outlives every
/// call: the Java side calls only until its `close` runs, which ends with
/// `nativeRelease`.
extern "system" fn native_event(
    env: *mut JNIEnv,
    _class: jclass,
    sender: jlong,
    kind: jint,
    text: jstring,
    value: jfloat,
    back: jboolean,
    forward: jboolean,
) {
    // SAFETY: see above; a `NativeSender` may be used from any thread. The
    // string is the call's argument.
    let (sender, text) = unsafe {
        (
            &*(sender as *const NativeSender<WebEvent>),
            string(env, text).unwrap_or_default(),
        )
    };
    let event = match kind {
        STARTED => WebEvent::Started { url: text },
        PROGRESS => WebEvent::Progress(value),
        LOADED => WebEvent::Loaded { url: text },
        FAILED => {
            let (url, error) = text.split_once('\n').unwrap_or((&text, ""));
            WebEvent::Failed {
                url: url.to_owned(),
                error: error.to_owned(),
            }
        }
        TITLE => WebEvent::Title(text),
        HISTORY => WebEvent::History { back, forward },
        _ => return,
    };
    sender.send(event);
}

/// `VisoWebView.nativeRelease`: the Java side reports no more.
extern "system" fn native_release(_env: *mut JNIEnv, _class: jclass, sender: jlong) {
    // SAFETY: the box `Browser::new` leaked for the Java side, let go once,
    // after its last report.
    drop(unsafe { Box::from_raw(sender as *mut NativeSender<WebEvent>) });
}

/// The scripts running, by token.
static PENDING: Mutex<Option<HashMap<jlong, Completer<String>>>> = Mutex::new(None);
static NEXT_TOKEN: AtomicI64 = AtomicI64::new(1);

fn take(token: jlong) -> Option<Completer<String>> {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    pending.as_mut()?.remove(&token)
}

/// `VisoWebView.nativeEval`: what the script run under `token` gave, as
/// JSON; null where there was no web view to run it.
extern "system" fn native_eval(env: *mut JNIEnv, _class: jclass, token: jlong, value: jstring) {
    let Some(done) = take(token) else {
        return;
    };
    // SAFETY: the call's argument.
    let value = unsafe { string(env, value) };
    done.complete(match value {
        None => Err(ServiceError::Unsupported),
        Some(json) => Ok(crate::unjson(&json)),
    });
}

/// A web view, in the activity's content once placed.
pub(crate) struct Browser {
    java: &'static Java,
    object: jobject,
    /// The scripts it runs, by token, to cancel when it goes.
    scripts: Vec<jlong>,
    /// The pixels it was last placed at.
    placed: Option<[jint; 9]>,
}

impl Browser {
    pub(crate) fn new(events: NativeSender<WebEvent>, settings: &WebSettings) -> Option<Self> {
        let java = java()?;
        let env = attached(java.vm)?;
        // SAFETY: this thread's environment; the activity's local reference is
        // deleted below, once the Java object holds its own.
        let activity = unsafe { current_activity(env) };
        if activity.is_null() {
            return None;
        }
        let sender = Box::into_raw(Box::new(events));
        // SAFETY: this thread's environment; the constructor is called with
        // the arguments its descriptor names, and the object kept global.
        // The sender's box goes to the Java side, which lets it go.
        let object = unsafe {
            let agent = match &settings.user_agent {
                Some(agent) => new_string(env, agent),
                None => ptr::null_mut(),
            };
            let local = env_call!(
                env,
                NewObjectA,
                java.class,
                java.new,
                [
                    jvalue { l: activity },
                    jvalue { j: sender as jlong },
                    jvalue {
                        z: settings.javascript,
                    },
                    jvalue {
                        z: settings.inspectable,
                    },
                    jvalue { l: agent },
                ]
                .as_ptr()
            );
            if !agent.is_null() {
                env_call!(env, DeleteLocalRef, agent);
            }
            env_call!(env, DeleteLocalRef, activity);
            if !clear(env) || local.is_null() {
                drop(Box::from_raw(sender));
                return None;
            }
            let object = env_call!(env, NewGlobalRef, local);
            env_call!(env, DeleteLocalRef, local);
            object
        };
        Some(Browser {
            java,
            object,
            scripts: Vec::new(),
            placed: None,
        })
    }

    /// Call the void `method` with `args`.
    fn call(&self, method: jmethodID, args: &[jvalue]) {
        let Some(env) = attached(self.java.vm) else {
            return;
        };
        // SAFETY: callers name a method of the class and hand the arguments
        // its descriptor names.
        unsafe {
            env_call!(env, CallVoidMethodA, self.object, method, args.as_ptr());
            clear(env);
        }
    }

    /// Call `method` with the strings `texts`, null for `None`.
    fn call_strings(&self, method: jmethodID, texts: &[Option<&str>]) {
        let Some(env) = attached(self.java.vm) else {
            return;
        };
        // SAFETY: as `call`; the strings are freed after the call.
        unsafe {
            let strings: Vec<jobject> = texts
                .iter()
                .map(|t| t.map_or(ptr::null_mut(), |t| new_string(env, t)))
                .collect();
            let args: Vec<jvalue> = strings.iter().map(|&l| jvalue { l }).collect();
            env_call!(env, CallVoidMethodA, self.object, method, args.as_ptr());
            clear(env);
            for s in strings.into_iter().filter(|s| !s.is_null()) {
                env_call!(env, DeleteLocalRef, s);
            }
        }
    }

    pub(crate) fn place(&mut self, place: &NativePlace) {
        let px = |v: f32| (v * place.scale).round() as jint;
        let at = [
            jint::from(place.shown),
            px(place.clip.x),
            px(place.clip.y),
            px(place.clip.w),
            px(place.clip.h),
            px(place.frame.x - place.clip.x),
            px(place.frame.y - place.clip.y),
            px(place.frame.w),
            px(place.frame.h),
        ];
        if self.placed == Some(at) {
            return;
        }
        self.placed = Some(at);
        let mut args = [jvalue { z: place.shown }; 9];
        for (arg, &v) in args.iter_mut().zip(&at).skip(1) {
            *arg = jvalue { i: v };
        }
        self.call(self.java.place, &args);
    }

    pub(crate) fn load(&mut self, source: &WebSource) {
        match source {
            WebSource::Url(url) => self.call_strings(self.java.load_url, &[Some(url)]),
            WebSource::Html { html, base } => {
                self.call_strings(self.java.load_html, &[Some(html), base.as_deref()]);
            }
        }
    }

    pub(crate) fn reload(&mut self) {
        self.call(self.java.reload, &[]);
    }

    pub(crate) fn stop(&mut self) {
        self.call(self.java.stop, &[]);
    }

    pub(crate) fn go(&mut self, delta: i32) {
        self.call(self.java.go, &[jvalue { i: delta }]);
    }

    pub(crate) fn eval(&mut self, script: &str, done: Completer<String>) {
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(token, done);
        self.scripts.retain(|&t| {
            PENDING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|p| p.contains_key(&t))
        });
        self.scripts.push(token);
        let Some(env) = attached(self.java.vm) else {
            return;
        };
        // SAFETY: as `call`; the script string is freed after the call.
        unsafe {
            let script = new_string(env, &crate::wrap_script(script));
            env_call!(
                env,
                CallVoidMethodA,
                self.object,
                self.java.eval,
                [jvalue { l: script }, jvalue { j: token }].as_ptr()
            );
            clear(env);
            env_call!(env, DeleteLocalRef, script);
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.call(self.java.close, &[]);
        for token in self.scripts.drain(..) {
            if let Some(done) = take(token) {
                done.complete(Err(ServiceError::Cancelled));
            }
        }
        if let Some(env) = attached(self.java.vm) {
            // SAFETY: the global reference `new` made, deleted once.
            unsafe { env_call!(env, DeleteGlobalRef, self.object) };
        }
    }
}
