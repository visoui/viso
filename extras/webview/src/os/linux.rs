//! Linux on X11: WebKitGTK in a popup window reparented into the app's
//! window, over what it draws.
//!
//! GTK, GDK, WebKitGTK and Xlib are loaded when the first web view is
//! made, so an app runs where they are missing (a page then fails to show).
//! They run on a thread of their own with its GTK main loop; every call
//! reaches it as an idle callback, and the page's events come back through
//! the node's sender. The popup is put at the part of the node's box that
//! shows and the web view inside it at the whole box, through a fixed
//! container, in device pixels. Wayland gives one connection no way into
//! another's surface, so there a web view reports that it cannot show.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;

use viso::platform::RawWindowHandle;
use viso::services::{Completer, ServiceError};
use viso::ui::native::{NativePlace, NativeSender};

use crate::{WebEvent, WebSettings, WebSource};

type Ptr = *mut c_void;

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The C functions used, looked up once.
        #[allow(non_snake_case)]
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Api {
            /// SAFETY: the libraries are the ones the signatures are for.
            unsafe fn load(libs: &[Ptr]) -> Option<Api> {
                Some(Api {
                    $($name: {
                        let name = concat!(stringify!($name), "\0");
                        let p = libs.iter().find_map(|&lib| {
                            // SAFETY: a library handle and a terminated name.
                            let p = unsafe { libc::dlsym(lib, name.as_ptr().cast()) };
                            (!p.is_null()).then_some(p)
                        })?;
                        // SAFETY: the symbol is the function the field types.
                        unsafe {
                            std::mem::transmute::<Ptr, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(p)
                        }
                    },)*
                })
            }
        }
    };
}

api! {
    gtk_init_check: fn(*mut c_int, *mut c_void) -> c_int;
    gtk_main: fn();
    gtk_window_new: fn(c_int) -> Ptr;
    gtk_window_move: fn(Ptr, c_int, c_int);
    gtk_window_resize: fn(Ptr, c_int, c_int);
    gtk_fixed_new: fn() -> Ptr;
    gtk_fixed_put: fn(Ptr, Ptr, c_int, c_int);
    gtk_fixed_move: fn(Ptr, Ptr, c_int, c_int);
    gtk_container_add: fn(Ptr, Ptr);
    gtk_widget_show_all: fn(Ptr);
    gtk_widget_show: fn(Ptr);
    gtk_widget_hide: fn(Ptr);
    gtk_widget_destroy: fn(Ptr);
    gtk_widget_set_size_request: fn(Ptr, c_int, c_int);
    gtk_widget_get_window: fn(Ptr) -> Ptr;
    gtk_widget_get_scale_factor: fn(Ptr) -> c_int;
    gdk_window_get_display: fn(Ptr) -> Ptr;
    gdk_x11_window_get_xid: fn(Ptr) -> c_ulong;
    gdk_x11_display_get_xdisplay: fn(Ptr) -> Ptr;
    XReparentWindow: fn(Ptr, c_ulong, c_ulong, c_int, c_int) -> c_int;
    XFlush: fn(Ptr) -> c_int;
    g_idle_add: fn(unsafe extern "C" fn(Ptr) -> c_int, Ptr) -> c_uint;
    g_signal_connect_data: fn(Ptr, *const c_char, Ptr, Ptr, Ptr, c_int) -> c_ulong;
    g_free: fn(Ptr);
    g_error_free: fn(Ptr);
    webkit_web_view_new: fn() -> Ptr;
    webkit_web_view_get_settings: fn(Ptr) -> Ptr;
    webkit_settings_set_enable_javascript: fn(Ptr, c_int);
    webkit_settings_set_enable_developer_extras: fn(Ptr, c_int);
    webkit_settings_set_user_agent: fn(Ptr, *const c_char);
    webkit_web_view_load_uri: fn(Ptr, *const c_char);
    webkit_web_view_load_html: fn(Ptr, *const c_char, *const c_char);
    webkit_web_view_reload: fn(Ptr);
    webkit_web_view_stop_loading: fn(Ptr);
    webkit_web_view_go_back: fn(Ptr);
    webkit_web_view_go_forward: fn(Ptr);
    webkit_web_view_can_go_back: fn(Ptr) -> c_int;
    webkit_web_view_can_go_forward: fn(Ptr) -> c_int;
    webkit_web_view_get_uri: fn(Ptr) -> *const c_char;
    webkit_web_view_get_title: fn(Ptr) -> *const c_char;
    webkit_web_view_get_estimated_load_progress: fn(Ptr) -> f64;
    webkit_navigation_action_get_request: fn(Ptr) -> Ptr;
    webkit_uri_request_get_uri: fn(Ptr) -> *const c_char;
    webkit_web_view_evaluate_javascript:
        fn(Ptr, *const c_char, isize, *const c_char, *const c_char, Ptr, Ptr, Ptr);
    webkit_web_view_evaluate_javascript_finish: fn(Ptr, Ptr, *mut Ptr) -> Ptr;
    jsc_value_to_string: fn(Ptr) -> *mut c_char;
    g_object_unref: fn(Ptr);
}

// SAFETY: plain function pointers, called only as the libraries allow: the
// GTK ones on the GTK thread, `g_idle_add` from any.
unsafe impl Send for Api {}
// SAFETY: as for `Send`; the table is read only, after it is loaded.
unsafe impl Sync for Api {}

const LIBRARIES: [&[&str]; 4] = [
    &["libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.0.so.37"],
    &["libgtk-3.so.0"],
    &["libgdk-3.so.0"],
    &["libX11.so.6"],
];

/// The loaded libraries with GTK started on its thread, or why not.
fn api() -> Result<&'static Api, &'static str> {
    static API: OnceLock<Result<Api, &'static str>> = OnceLock::new();
    API.get_or_init(|| {
        let mut libs = Vec::new();
        for names in LIBRARIES {
            let lib = names.iter().find_map(|name| {
                let name = CString::new(*name).ok()?;
                // SAFETY: a terminated name; the library stays loaded.
                let lib =
                    unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
                (!lib.is_null()).then_some(lib)
            });
            libs.push(lib.ok_or("WebKitGTK is not installed")?);
        }
        // SAFETY: the libraries the signatures are for.
        let api = unsafe { Api::load(&libs) }.ok_or("WebKitGTK 2.40 or later is needed")?;
        Ok(api)
    })
    .as_ref()
    .map_err(|e| *e)
    .and_then(|api| {
        static STARTED: OnceLock<bool> = OnceLock::new();
        let up = *STARTED.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("viso-webview-gtk".into())
                .spawn(move || {
                    let api = match API.get() {
                        Some(Ok(api)) => api,
                        _ => return,
                    };
                    // SAFETY: GTK started on the thread that runs it.
                    let ok = unsafe { (api.gtk_init_check)(ptr::null_mut(), ptr::null_mut()) } != 0;
                    let _ = tx.send(ok);
                    if ok {
                        // SAFETY: the GTK thread's own loop, run for good.
                        unsafe { (api.gtk_main)() };
                    }
                });
            spawned.is_ok() && rx.recv().unwrap_or(false)
        });
        if up {
            Ok(api)
        } else {
            Err("GTK could not start")
        }
    })
}

type Job = Box<dyn FnOnce(&'static Api) + Send>;

unsafe extern "C" fn run_job(data: Ptr) -> c_int {
    // SAFETY: the box `post` leaked, taken once.
    let job = unsafe { Box::from_raw(data.cast::<Job>()) };
    if let Ok(api) = api() {
        job(api);
    }
    0
}

/// Run `job` on the GTK thread.
fn post(api: &Api, job: impl FnOnce(&'static Api) + Send + 'static) {
    let job: Box<Job> = Box::new(Box::new(job));
    // SAFETY: `g_idle_add` is callable from any thread; the callback takes
    // the box back.
    unsafe { (api.g_idle_add)(run_job, Box::into_raw(job).cast()) };
}

/// A view on the GTK thread.
struct View {
    window: Ptr,
    fixed: Ptr,
    web: Ptr,
    /// The sender the signals reach, freed after the widgets are.
    events: *mut NativeSender<WebEvent>,
    parent: c_ulong,
}

thread_local! {
    static VIEWS: RefCell<HashMap<u64, View>> = RefCell::new(HashMap::new());
}

fn with_view(id: u64, f: impl FnOnce(&mut View)) {
    VIEWS.with(|v| {
        if let Some(view) = v.borrow_mut().get_mut(&id) {
            f(view);
        }
    });
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        // SAFETY: a terminated string WebKit owns for the call.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// What a signal's data points at.
unsafe fn sender<'a>(data: Ptr) -> &'a NativeSender<WebEvent> {
    // SAFETY: the view's sender, freed only after its widgets.
    unsafe { &*data.cast::<NativeSender<WebEvent>>() }
}

unsafe extern "C" fn on_load_changed(web: Ptr, event: c_int, data: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: the signal's own web view and data.
    unsafe {
        let events = sender(data);
        let url = text((api.webkit_web_view_get_uri)(web));
        match event {
            0 => {
                events.send(WebEvent::Started { url });
            }
            3 => {
                events.send(WebEvent::Loaded { url });
            }
            _ => {}
        }
        events.send(WebEvent::History {
            back: (api.webkit_web_view_can_go_back)(web) != 0,
            forward: (api.webkit_web_view_can_go_forward)(web) != 0,
        });
    }
}

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *const c_char,
}

unsafe extern "C" fn on_load_failed(
    _web: Ptr,
    _event: c_int,
    uri: *const c_char,
    error: *const GError,
    data: Ptr,
) -> c_int {
    // SAFETY: the signal's own arguments.
    unsafe {
        let message = error.as_ref().map_or_else(
            || "the page could not be loaded".to_owned(),
            |e| text(e.message),
        );
        sender(data).send(WebEvent::Failed {
            url: text(uri),
            error: message,
        });
    }
    0
}

unsafe extern "C" fn on_title(web: Ptr, _spec: Ptr, data: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: the signal's own web view and data.
    unsafe {
        sender(data).send(WebEvent::Title(text((api.webkit_web_view_get_title)(web))));
    }
}

unsafe extern "C" fn on_progress(web: Ptr, _spec: Ptr, data: Ptr) {
    let Ok(api) = api() else { return };
    // SAFETY: the signal's own web view and data.
    unsafe {
        let p = (api.webkit_web_view_get_estimated_load_progress)(web);
        sender(data).send(WebEvent::Progress(p as f32));
    }
}

/// A link that would open a window opens here instead.
unsafe extern "C" fn on_create(web: Ptr, action: Ptr, _data: Ptr) -> Ptr {
    let Ok(api) = api() else {
        return ptr::null_mut();
    };
    // SAFETY: the signal's own web view and action.
    unsafe {
        let request = (api.webkit_navigation_action_get_request)(action);
        if !request.is_null() {
            let uri = (api.webkit_uri_request_get_uri)(request);
            if !uri.is_null() {
                (api.webkit_web_view_load_uri)(web, uri);
            }
        }
    }
    ptr::null_mut()
}

unsafe extern "C" fn on_evaluated(web: Ptr, result: Ptr, data: Ptr) {
    // SAFETY: the completer `eval` leaked, taken once.
    let done = unsafe { Box::from_raw(data.cast::<Completer<String>>()) };
    let Ok(api) = api() else {
        done.complete(Err(ServiceError::Unsupported));
        return;
    };
    // SAFETY: the call's own result, finished once; what it hands back is
    // freed here.
    unsafe {
        let mut error: Ptr = ptr::null_mut();
        let value = (api.webkit_web_view_evaluate_javascript_finish)(web, result, &mut error);
        if value.is_null() {
            let message = error
                .cast::<GError>()
                .as_ref()
                .map_or_else(|| "the script failed".to_owned(), |e| text(e.message));
            if !error.is_null() {
                (api.g_error_free)(error);
            }
            done.complete(Err(ServiceError::Failed(message)));
            return;
        }
        let s = (api.jsc_value_to_string)(value);
        let out = text(s);
        (api.g_free)(s.cast());
        (api.g_object_unref)(value);
        done.complete(Ok(out));
    }
}

fn connect(api: &Api, web: Ptr, signal: &str, handler: Ptr, data: Ptr) {
    let name = c(signal);
    // SAFETY: a live web view, a terminated name, a handler of the
    // signal's signature.
    unsafe {
        (api.g_signal_connect_data)(web, name.as_ptr(), handler, data, ptr::null_mut(), 0);
    }
}

fn create(api: &Api, id: u64, settings: WebSettings, events: NativeSender<WebEvent>) {
    // SAFETY: GTK on its thread; the widgets are owned by the window,
    // which is kept in the registry until dropped.
    unsafe {
        let window = (api.gtk_window_new)(1);
        let fixed = (api.gtk_fixed_new)();
        let web = (api.webkit_web_view_new)();
        (api.gtk_container_add)(window, fixed);
        (api.gtk_fixed_put)(fixed, web, 0, 0);
        let s = (api.webkit_web_view_get_settings)(web);
        (api.webkit_settings_set_enable_javascript)(s, c_int::from(settings.javascript));
        (api.webkit_settings_set_enable_developer_extras)(s, c_int::from(settings.inspectable));
        if let Some(agent) = &settings.user_agent {
            (api.webkit_settings_set_user_agent)(s, c(agent).as_ptr());
        }
        let events = Box::into_raw(Box::new(events));
        let data: Ptr = events.cast();
        connect(api, web, "load-changed", on_load_changed as Ptr, data);
        connect(api, web, "load-failed", on_load_failed as Ptr, data);
        connect(api, web, "notify::title", on_title as Ptr, data);
        connect(
            api,
            web,
            "notify::estimated-load-progress",
            on_progress as Ptr,
            data,
        );
        connect(api, web, "create", on_create as Ptr, data);
        VIEWS.with(|v| {
            v.borrow_mut().insert(
                id,
                View {
                    window,
                    fixed,
                    web,
                    events,
                    parent: 0,
                },
            )
        });
    }
}

/// Where a view goes, in device pixels.
#[derive(Clone, Copy, PartialEq)]
struct Spot {
    parent: c_ulong,
    clip: [i32; 4],
    frame: [i32; 4],
}

fn put(api: &Api, view: &mut View, spot: Option<Spot>) {
    // SAFETY: GTK on its thread with the view's own widgets; the parent is
    // a window of the same X server.
    unsafe {
        let Some(spot) = spot else {
            (api.gtk_widget_hide)(view.window);
            return;
        };
        let k = (api.gtk_widget_get_scale_factor)(view.window).max(1);
        let [cx, cy, cw, ch] = spot.clip;
        let [fx, fy, fw, fh] = spot.frame;
        (api.gtk_widget_set_size_request)(view.web, (fw / k).max(1), (fh / k).max(1));
        (api.gtk_fixed_move)(view.fixed, view.web, fx / k, fy / k);
        (api.gtk_window_resize)(view.window, (cw / k).max(1), (ch / k).max(1));
        if view.parent != spot.parent {
            (api.gtk_widget_show_all)(view.window);
            let gdk = (api.gtk_widget_get_window)(view.window);
            if gdk.is_null() {
                return;
            }
            let display = (api.gdk_x11_display_get_xdisplay)((api.gdk_window_get_display)(gdk));
            let xid = (api.gdk_x11_window_get_xid)(gdk);
            (api.XReparentWindow)(display, xid, spot.parent, cx / k, cy / k);
            (api.XFlush)(display);
            view.parent = spot.parent;
        } else {
            (api.gtk_widget_show)(view.window);
        }
        (api.gtk_window_move)(view.window, cx / k, cy / k);
    }
}

/// A web view, in a window once placed.
pub(crate) struct Browser {
    id: u64,
    api: &'static Api,
    events: NativeSender<WebEvent>,
    spot: Option<Spot>,
}

impl Browser {
    pub(crate) fn new(events: NativeSender<WebEvent>, settings: &WebSettings) -> Option<Self> {
        let api = match api() {
            Ok(api) => api,
            Err(_) => return None,
        };
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (settings, sender) = (settings.clone(), events.clone());
        post(api, move |api| create(api, id, settings, sender));
        Some(Browser {
            id,
            api,
            events,
            spot: None,
        })
    }

    pub(crate) fn place(&mut self, place: &NativePlace) {
        let spot = match place.window {
            RawWindowHandle::Xcb { window, .. } if place.shown => {
                let px = |v: f32| (v * place.scale).round() as i32;
                let (clip, frame) = (place.clip, place.frame);
                Some(Spot {
                    parent: c_ulong::from(window),
                    clip: [
                        px(clip.x),
                        px(clip.y),
                        px(clip.w.max(0.0)),
                        px(clip.h.max(0.0)),
                    ],
                    frame: [
                        px(frame.x - clip.x),
                        px(frame.y - clip.y),
                        px(frame.w.max(0.0)),
                        px(frame.h.max(0.0)),
                    ],
                })
            }
            RawWindowHandle::Wayland { .. } if self.spot.is_none() && place.shown => {
                self.events.send(WebEvent::Failed {
                    url: String::new(),
                    error: "a web view shows only on X11 on Linux".to_owned(),
                });
                None
            }
            _ => None,
        };
        if spot == self.spot {
            return;
        }
        self.spot = spot;
        let id = self.id;
        post(self.api, move |api| with_view(id, |v| put(api, v, spot)));
    }

    fn web(&self, f: impl FnOnce(&'static Api, Ptr) + Send + 'static) {
        let id = self.id;
        post(self.api, move |api| with_view(id, |v| f(api, v.web)));
    }

    pub(crate) fn load(&mut self, source: &WebSource) {
        let source = source.clone();
        // SAFETY: the job runs WebKit on its thread with strings alive for
        // the call.
        self.web(move |api, web| unsafe {
            match source {
                WebSource::Url(url) => (api.webkit_web_view_load_uri)(web, c(&url).as_ptr()),
                WebSource::Html { html, base } => {
                    let base = base.map(|b| c(&b));
                    (api.webkit_web_view_load_html)(
                        web,
                        c(&html).as_ptr(),
                        base.as_ref().map_or(ptr::null(), |b| b.as_ptr()),
                    );
                }
            }
        });
    }

    pub(crate) fn reload(&mut self) {
        // SAFETY: the job runs WebKit on its thread.
        self.web(|api, web| unsafe { (api.webkit_web_view_reload)(web) });
    }

    pub(crate) fn stop(&mut self) {
        // SAFETY: the job runs WebKit on its thread.
        self.web(|api, web| unsafe { (api.webkit_web_view_stop_loading)(web) });
    }

    pub(crate) fn go(&mut self, delta: i32) {
        // SAFETY: the job runs WebKit on its thread; each step is taken
        // only where there is a page to go to.
        self.web(move |api, web| unsafe {
            if delta < 0 && (api.webkit_web_view_can_go_back)(web) != 0 {
                (api.webkit_web_view_go_back)(web);
            } else if delta > 0 && (api.webkit_web_view_can_go_forward)(web) != 0 {
                (api.webkit_web_view_go_forward)(web);
            }
        });
    }

    pub(crate) fn eval(&mut self, script: &str, done: Completer<String>) {
        let script = c(&crate::wrap_script(script));
        // SAFETY: the job runs WebKit on its thread; the completer is taken
        // back by the callback.
        self.web(move |api, web| unsafe {
            let data = Box::into_raw(Box::new(done));
            (api.webkit_web_view_evaluate_javascript)(
                web,
                script.as_ptr(),
                -1,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                on_evaluated as Ptr,
                data.cast(),
            );
        });
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let id = self.id;
        post(self.api, move |api| {
            let Some(view) = VIEWS.with(|v| v.borrow_mut().remove(&id)) else {
                return;
            };
            // SAFETY: GTK on its thread; destroying the window disconnects
            // the signals before their sender is freed.
            unsafe {
                (api.gtk_widget_destroy)(view.window);
                drop(Box::from_raw(view.events));
            }
        });
    }
}
