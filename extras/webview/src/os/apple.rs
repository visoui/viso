//! macOS: a WKWebView inside a host view that clips it, added to the
//! window's content view over what the window draws.
//!
//! The host is put at the part of the node's box that shows, and the web
//! view inside it at the whole box, so a box cut by a scroll viewport shows
//! the page cut the same way rather than squeezed. The host is flipped, its
//! origin at the top-left as the content view's is.
//!
//! A delegate reports the navigations, and observes the web view's title,
//! progress and history; everything here runs on the main thread, where the
//! window's frames run.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{
    NSDictionary, NSError, NSKeyValueChangeKey, NSKeyValueObservingOptions, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationDelegate, WKUIDelegate, WKWebView,
    WKWebViewConfiguration, WKWindowFeatures,
};
use viso::platform::RawWindowHandle;
use viso::services::{Completer, ServiceError};
use viso::ui::Rect;
use viso::ui::native::{NativePlace, NativeSender};

use objc2_app_kit::NSView as View;

use crate::{WebEvent, WebSettings, WebSource};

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

    // SAFETY: each method has the signature the protocol declares.
    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.send(WebEvent::Started { url: url_of(web) });
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, web: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.send(WebEvent::Loaded { url: url_of(web) });
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed(&self, web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.fail(web, error);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(
            &self,
            web: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.fail(web, error);
        }
    }

    // SAFETY: the method has the signature the protocol declares.
    unsafe impl WKUIDelegate for Delegate {
        /// A link that would open a window opens here instead.
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn open_window(
            &self,
            web: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> *mut WKWebView {
            // SAFETY: the action's request, loaded in the web view it came
            // from.
            unsafe {
                let request = action.request();
                let _ = web.loadRequest(&request);
            }
            ptr::null_mut()
        }
    }

    impl Delegate {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            key: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            let (Some(key), Some(web)) = (key, object.and_then(|o| o.downcast_ref::<WKWebView>()))
            else {
                return;
            };
            // SAFETY: plain property reads of the observed web view.
            let event = unsafe {
                match key.to_string().as_str() {
                    "title" => WebEvent::Title(web.title().map(|t| t.to_string()).unwrap_or_default()),
                    "estimatedProgress" => WebEvent::Progress(web.estimatedProgress() as f32),
                    _ => WebEvent::History {
                        back: web.canGoBack(),
                        forward: web.canGoForward(),
                    },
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

    fn fail(&self, web: &WKWebView, error: &NSError) {
        self.send(WebEvent::Failed {
            url: url_of(web),
            error: error.localizedDescription().to_string(),
        });
    }
}

define_class!(
    // SAFETY: `NSView` may be subclassed on the main thread; the class adds
    // no state.
    #[unsafe(super(View))]
    #[thread_kind = MainThreadOnly]
    #[name = "VisoWebViewHost"]
    struct Host;

    // SAFETY: `NSObjectProtocol` has no requirements of its own.
    unsafe impl NSObjectProtocol for Host {}

    impl Host {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

/// A clipping host view, hidden until placed.
fn host(mtm: MainThreadMarker) -> Retained<View> {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
    // SAFETY: `initWithFrame:` on a freshly allocated view, on the main
    // thread; the layer exists once the view wants one.
    unsafe {
        let host: Retained<Host> = msg_send![Host::alloc(mtm), initWithFrame: frame];
        let host: Retained<View> = Retained::into_super(host);
        host.setWantsLayer(true);
        let layer: *mut AnyObject = msg_send![&*host, layer];
        if !layer.is_null() {
            let () = msg_send![layer, setMasksToBounds: true];
        }
        host.setHidden(true);
        host
    }
}

/// A web view, in a window once placed.
pub(crate) struct Browser {
    web: Retained<WKWebView>,
    host: Retained<View>,
    delegate: Retained<Delegate>,
    /// The content view the host is in, while it is in one.
    parent: Cell<*const View>,
}

impl Browser {
    pub(crate) fn new(events: NativeSender<WebEvent>, settings: &WebSettings) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let delegate = Delegate::new(mtm, events);
        // SAFETY: WebKit on the main thread; the configuration, the delegate
        // and the observers are set before the first load, and the observers
        // are removed in `drop`, before the delegate goes.
        unsafe {
            let configuration = WKWebViewConfiguration::new(mtm);
            configuration
                .defaultWebpagePreferences()
                .setAllowsContentJavaScript(settings.javascript);
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0));
            let web = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                frame,
                &configuration,
            );
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            if let Some(agent) = &settings.user_agent {
                web.setCustomUserAgent(Some(&NSString::from_str(agent)));
            }
            let inspectable: bool = msg_send![&*web, respondsToSelector: sel!(setInspectable:)];
            if inspectable {
                web.setInspectable(settings.inspectable);
            }
            for key in OBSERVED {
                web.addObserver_forKeyPath_options_context(
                    &delegate,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::New,
                    ptr::null_mut(),
                );
            }
            let host = host(mtm);
            host.addSubview(&web);
            Some(Browser {
                web,
                host,
                delegate,
                parent: Cell::new(ptr::null()),
            })
        }
    }

    pub(crate) fn place(&mut self, place: &NativePlace) {
        let parent: *const View = match place.window {
            RawWindowHandle::AppKit { ns_view, .. } => ns_view.cast(),
            _ => ptr::null(),
        };
        if parent.is_null() || !place.shown {
            self.host.setHidden(true);
            return;
        }
        // SAFETY: the window's content view, alive for the call, and the
        // host and web view this browser owns, all on the main thread.
        unsafe {
            if self.parent.get() != parent {
                self.host.removeFromSuperview();
                (*parent).addSubview(&self.host);
                self.parent.set(parent);
            }
            self.host.setFrame(ns_rect(place.clip));
            let inside = Rect::new(
                place.frame.x - place.clip.x,
                place.frame.y - place.clip.y,
                place.frame.w,
                place.frame.h,
            );
            self.web.setFrame(ns_rect(inside));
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
                        let _ = self.web.loadFileURL_allowingReadAccessToURL(&url, &folder);
                    } else {
                        let _ = self.web.loadRequest(&NSURLRequest::requestWithURL(&url));
                    }
                }
                WebSource::Html { html, base } => {
                    let base = base
                        .as_deref()
                        .and_then(|b| NSURL::URLWithString(&NSString::from_str(b)));
                    let _ = self
                        .web
                        .loadHTMLString_baseURL(&NSString::from_str(html), base.as_deref());
                }
            }
        }
    }

    pub(crate) fn reload(&mut self) {
        // SAFETY: WebKit on the main thread.
        let _ = unsafe { self.web.reload() };
    }

    pub(crate) fn stop(&mut self) {
        // SAFETY: WebKit on the main thread.
        unsafe { self.web.stopLoading() };
    }

    pub(crate) fn go(&mut self, delta: i32) {
        // SAFETY: WebKit on the main thread; each step is taken only where
        // there is a page to go to.
        unsafe {
            if delta < 0 && self.web.canGoBack() {
                let _ = self.web.goBack();
            } else if delta > 0 && self.web.canGoForward() {
                let _ = self.web.goForward();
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
            self.web.evaluateJavaScript_completionHandler(
                &NSString::from_str(&crate::wrap_script(script)),
                Some(&block),
            );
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
            self.web.setNavigationDelegate(None);
            self.web.setUIDelegate(None);
            self.web.stopLoading();
            self.host.removeFromSuperview();
        }
    }
}

/// A rect in the view's own points.
fn ns_rect(r: Rect) -> NSRect {
    NSRect::new(
        NSPoint::new(f64::from(r.x), f64::from(r.y)),
        NSSize::new(f64::from(r.w.max(0.0)), f64::from(r.h.max(0.0))),
    )
}

fn url_of(web: &WKWebView) -> String {
    // SAFETY: a plain property read on the main thread.
    unsafe { web.URL() }
        .and_then(|u| u.absoluteString())
        .map(|s| s.to_string())
        .unwrap_or_default()
}
