//! iOS: a WKWebView inside a host view that clips it, added to the root
//! view over what the window draws.
//!
//! The host is put at the part of the node's box that shows, and the web
//! view inside it at the whole box, so a box cut by a scroll viewport shows
//! the page cut the same way rather than squeezed. WebKit is reached
//! through messages; a delegate reports the navigations and observes the
//! title, progress and history. Everything runs on the main thread.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSDictionary, NSError, NSKeyValueChangeKey, NSKeyValueObservingOptions, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSString, NSURL, NSURLRequest,
};
use objc2_ui_kit::UIView;
use viso::platform::RawWindowHandle;
use viso::services::{Completer, ServiceError};
use viso::ui::Rect;
use viso::ui::native::{NativePlace, NativeSender};

use crate::{WebEvent, WebSettings, WebSource};

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

/// The web view's properties the delegate observes.
const OBSERVED: [&str; 4] = ["title", "estimatedProgress", "canGoBack", "canGoForward"];

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and the class has
    // no `Drop` of its own.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VisoWebViewDelegate"]
    #[ivars = NativeSender<WebEvent>]
    struct Delegate;

    // SAFETY: `NSObjectProtocol` has no requirements of its own.
    unsafe impl NSObjectProtocol for Delegate {}

    impl Delegate {
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, web: &NSObject, _navigation: *mut AnyObject) {
            self.send(WebEvent::Started { url: url_of(web) });
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, web: &NSObject, _navigation: *mut AnyObject) {
            self.send(WebEvent::Loaded { url: url_of(web) });
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed(&self, web: &NSObject, _navigation: *mut AnyObject, error: &NSError) {
            self.fail(web, error);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(&self, web: &NSObject, _navigation: *mut AnyObject, error: &NSError) {
            self.fail(web, error);
        }

        /// A link that would open a window opens here instead.
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn open_window(
            &self,
            web: &NSObject,
            _configuration: *mut AnyObject,
            action: &AnyObject,
            _features: *mut AnyObject,
        ) -> *mut AnyObject {
            // SAFETY: the action's request, loaded in the web view it came
            // from.
            unsafe {
                let request: *mut AnyObject = msg_send![action, request];
                if !request.is_null() {
                    let _: *mut AnyObject = msg_send![web, loadRequest: request];
                }
            }
            ptr::null_mut()
        }

        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            key: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            let (Some(key), Some(web)) = (key, object) else {
                return;
            };
            // SAFETY: plain property reads of the observed web view.
            let event = unsafe {
                match key.to_string().as_str() {
                    "title" => {
                        let title: Option<Retained<NSString>> = msg_send![web, title];
                        WebEvent::Title(title.map(|t| t.to_string()).unwrap_or_default())
                    }
                    "estimatedProgress" => {
                        let p: f64 = msg_send![web, estimatedProgress];
                        WebEvent::Progress(p as f32)
                    }
                    _ => {
                        let back: Bool = msg_send![web, canGoBack];
                        let forward: Bool = msg_send![web, canGoForward];
                        WebEvent::History {
                            back: back.as_bool(),
                            forward: forward.as_bool(),
                        }
                    }
                }
            };
            self.send(event);
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, events: NativeSender<WebEvent>) -> Retained<Delegate> {
        let this = Delegate::alloc(mtm).set_ivars(events);
        // SAFETY: `NSObject`'s `init` on the allocated instance.
        unsafe { msg_send![super(this), init] }
    }

    fn send(&self, event: WebEvent) {
        self.ivars().send(event);
    }

    fn fail(&self, web: &NSObject, error: &NSError) {
        self.send(WebEvent::Failed {
            url: url_of(web),
            error: error.localizedDescription().to_string(),
        });
    }
}

/// A web view, in a window once placed.
pub(crate) struct Browser {
    web: Retained<NSObject>,
    host: Retained<UIView>,
    delegate: Retained<Delegate>,
    /// The root view the host is in, while it is in one.
    parent: Cell<*const UIView>,
}

fn class_named(name: &str) -> Option<&'static AnyClass> {
    AnyClass::get(&std::ffi::CString::new(name).ok()?)
}

impl Browser {
    pub(crate) fn new(events: NativeSender<WebEvent>, settings: &WebSettings) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let web_class = class_named("WKWebView")?;
        let delegate = Delegate::new(mtm, events);
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1.0, 1.0));
        // SAFETY: WebKit on the main thread; the configuration, the delegate
        // and the observers are set before the first load, and the observers
        // are removed in `drop`, before the delegate goes.
        unsafe {
            let configuration: Retained<NSObject> = msg_send![class!(WKWebViewConfiguration), new];
            let preferences: *mut AnyObject = msg_send![&*configuration, defaultWebpagePreferences];
            if !preferences.is_null() {
                let () = msg_send![preferences, setAllowsContentJavaScript: Bool::new(settings.javascript)];
            }
            let web: Allocated<NSObject> = msg_send![web_class, alloc];
            let web: Option<Retained<NSObject>> =
                msg_send![web, initWithFrame: frame, configuration: &*configuration];
            let web = web?;
            let () = msg_send![&*web, setNavigationDelegate: &*delegate];
            let () = msg_send![&*web, setUIDelegate: &*delegate];
            if let Some(agent) = &settings.user_agent {
                let () = msg_send![&*web, setCustomUserAgent: &*NSString::from_str(agent)];
            }
            let inspectable: Bool = msg_send![&*web, respondsToSelector: sel!(setInspectable:)];
            if inspectable.as_bool() {
                let () = msg_send![&*web, setInspectable: Bool::new(settings.inspectable)];
            }
            for key in OBSERVED {
                web.addObserver_forKeyPath_options_context(
                    &delegate,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::New,
                    ptr::null_mut(),
                );
            }
            let host = UIView::initWithFrame(UIView::alloc(mtm), frame);
            host.setClipsToBounds(true);
            host.setHidden(true);
            let () = msg_send![&*host, addSubview: &*web];
            Some(Browser {
                web,
                host,
                delegate,
                parent: Cell::new(ptr::null()),
            })
        }
    }

    pub(crate) fn place(&mut self, place: &NativePlace) {
        let parent: *const UIView = match place.window {
            RawWindowHandle::UiKit { ui_view } => ui_view.cast(),
            _ => ptr::null(),
        };
        if parent.is_null() || !place.shown {
            self.host.setHidden(true);
            return;
        }
        // SAFETY: the root view, alive for the call, and the host and web
        // view this browser owns, all on the main thread.
        unsafe {
            if self.parent.get() != parent {
                self.host.removeFromSuperview();
                (*parent).addSubview(&self.host);
                self.parent.set(parent);
            }
            self.host.setFrame(cg_rect(place.clip));
            let inside = Rect::new(
                place.frame.x - place.clip.x,
                place.frame.y - place.clip.y,
                place.frame.w,
                place.frame.h,
            );
            let () = msg_send![&*self.web, setFrame: cg_rect(inside)];
            self.host.setHidden(false);
        }
    }

    pub(crate) fn load(&mut self, source: &WebSource) {
        // SAFETY: WebKit on the main thread, with URLs made here.
        unsafe {
            match source {
                WebSource::Url(url) => {
                    let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
                        self.delegate.send(WebEvent::Failed {
                            url: url.clone(),
                            error: "not a URL".to_owned(),
                        });
                        return;
                    };
                    if url.isFileURL() {
                        let folder = url.URLByDeletingLastPathComponent().unwrap_or(url.clone());
                        let _: *mut AnyObject = msg_send![
                            &*self.web,
                            loadFileURL: &*url,
                            allowingReadAccessToURL: &*folder
                        ];
                    } else {
                        let request = NSURLRequest::requestWithURL(&url);
                        let _: *mut AnyObject = msg_send![&*self.web, loadRequest: &*request];
                    }
                }
                WebSource::Html { html, base } => {
                    let base = base
                        .as_deref()
                        .and_then(|b| NSURL::URLWithString(&NSString::from_str(b)));
                    let base: *const NSURL = base.as_deref().map_or(ptr::null(), |b| b);
                    let _: *mut AnyObject = msg_send![
                        &*self.web,
                        loadHTMLString: &*NSString::from_str(html),
                        baseURL: base
                    ];
                }
            }
        }
    }

    pub(crate) fn reload(&mut self) {
        // SAFETY: WebKit on the main thread.
        let _: *mut AnyObject = unsafe { msg_send![&*self.web, reload] };
    }

    pub(crate) fn stop(&mut self) {
        // SAFETY: WebKit on the main thread.
        let () = unsafe { msg_send![&*self.web, stopLoading] };
    }

    pub(crate) fn go(&mut self, delta: i32) {
        // SAFETY: WebKit on the main thread; each step is taken only where
        // there is a page to go to.
        unsafe {
            let back: Bool = msg_send![&*self.web, canGoBack];
            let forward: Bool = msg_send![&*self.web, canGoForward];
            if delta < 0 && back.as_bool() {
                let _: *mut AnyObject = msg_send![&*self.web, goBack];
            } else if delta > 0 && forward.as_bool() {
                let _: *mut AnyObject = msg_send![&*self.web, goForward];
            }
        }
    }

    pub(crate) fn eval(&mut self, script: &str, done: Completer<String>) {
        let done = Cell::new(Some(done));
        let block = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            let Some(done) = done.take() else {
                return;
            };
            // SAFETY: WebKit hands a live result or error, or null, for the
            // call.
            let result = unsafe {
                match (value.as_ref(), error.as_ref()) {
                    (_, Some(error)) => Err(ServiceError::Failed(
                        error.localizedDescription().to_string(),
                    )),
                    (Some(value), None) => Ok(match value.downcast_ref::<NSString>() {
                        Some(text) => text.to_string(),
                        None => {
                            let description: Retained<NSString> = msg_send![value, description];
                            description.to_string()
                        }
                    }),
                    (None, None) => Ok("null".to_owned()),
                }
            };
            done.complete(result);
        });
        // SAFETY: WebKit on the main thread; the block is retained by it.
        unsafe {
            let () = msg_send![
                &*self.web,
                evaluateJavaScript: &*NSString::from_str(&crate::wrap_script(script)),
                completionHandler: &*block
            ];
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // SAFETY: on the main thread, where the browser was made; the
        // observers added in `new` are removed before the delegate can go.
        unsafe {
            for key in OBSERVED {
                self.web
                    .removeObserver_forKeyPath(&self.delegate, &NSString::from_str(key));
            }
            let none: *const AnyObject = ptr::null();
            let () = msg_send![&*self.web, setNavigationDelegate: none];
            let () = msg_send![&*self.web, setUIDelegate: none];
            let () = msg_send![&*self.web, stopLoading];
            self.host.removeFromSuperview();
        }
    }
}

/// A rect in the view's own points.
fn cg_rect(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(f64::from(r.x), f64::from(r.y)),
        CGSize::new(f64::from(r.w.max(0.0)), f64::from(r.h.max(0.0))),
    )
}

fn url_of(web: &NSObject) -> String {
    // SAFETY: a plain property read on the main thread.
    let url: Option<Retained<NSURL>> = unsafe { msg_send![web, URL] };
    url.and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}
