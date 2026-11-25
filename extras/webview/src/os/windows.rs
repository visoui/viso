//! Windows: WebView2 in a child window that clips it, inside the app's
//! window over what it draws.
//!
//! The child is put at the part of the node's box that shows and the web
//! view inside it at the whole box, both in device pixels. WebView2 is made
//! asynchronously once the first place hands over the window: until it is
//! ready, a load waits and a script is answered when it is. Its events come
//! on the UI thread, through the window's message loop.

use std::cell::RefCell;
use std::rc::Rc;

use viso::platform::RawWindowHandle;
use viso::services::{Completer, ServiceError};
use viso::ui::Rect;
use viso::ui::native::{NativePlace, NativeSender};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2Environment, ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Settings2,
};
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DocumentTitleChangedEventHandler,
    ExecuteScriptCompletedHandler, HistoryChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetParent,
    SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

use crate::{WebEvent, WebSettings, WebSource};

/// What waits on WebView2 being made, and what it is once it is.
struct Inner {
    events: NativeSender<WebEvent>,
    settings: WebSettings,
    controller: Option<ICoreWebView2Controller>,
    web: Option<ICoreWebView2>,
    /// The page to show once ready.
    pending: Option<WebSource>,
    /// Scripts to run once ready.
    scripts: Vec<(String, Completer<String>)>,
    /// The web view's bounds inside the host, in device pixels.
    bounds: RECT,
    shown: bool,
    failed: bool,
}

/// A web view, in a window once placed.
pub(crate) struct Browser {
    inner: Rc<RefCell<Inner>>,
    host: Option<HWND>,
    parent: Option<HWND>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn take(text: PWSTR) -> String {
    CoTaskMemPWSTR::from(text).to_string()
}

fn source_of(web: &ICoreWebView2) -> String {
    let mut uri = PWSTR::null();
    // SAFETY: an out-pointer WebView2 fills with a CoTaskMem string.
    match unsafe { web.Source(&mut uri) } {
        Ok(()) => take(uri),
        Err(_) => String::new(),
    }
}

impl Inner {
    fn show(&mut self, source: &WebSource) {
        let Some(web) = &self.web else {
            self.pending = Some(source.clone());
            return;
        };
        // SAFETY: WebView2 on the UI thread with strings alive for the call.
        let result = unsafe {
            match source {
                WebSource::Url(url) => web.Navigate(PCWSTR(wide(url).as_ptr())),
                WebSource::Html { html, base } => {
                    let page = match base {
                        Some(base) => {
                            format!("<base href=\"{}\">{html}", base.replace('"', "&quot;"))
                        }
                        None => html.clone(),
                    };
                    web.NavigateToString(PCWSTR(wide(&page).as_ptr()))
                }
            }
        };
        if let Err(e) = result {
            let url = match source {
                WebSource::Url(url) => url.clone(),
                WebSource::Html { base, .. } => base.clone().unwrap_or_default(),
            };
            self.events.send(WebEvent::Failed {
                url,
                error: e.message(),
            });
        }
    }

    fn run(&self, web: &ICoreWebView2, script: &str, done: Completer<String>) {
        let done = std::cell::Cell::new(Some(done));
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |error, json| {
            if let Some(done) = done.take() {
                done.complete(match error {
                    Ok(()) => Ok(crate::unjson(&json)),
                    Err(e) => Err(ServiceError::Failed(e.message())),
                });
            }
            Ok(())
        }));
        // SAFETY: WebView2 on the UI thread; the handler is reference counted.
        let _ = unsafe {
            web.ExecuteScript(PCWSTR(wide(&crate::wrap_script(script)).as_ptr()), &handler)
        };
    }

    /// WebView2 is made: wire its events and do what waited on it.
    fn ready(this: &Rc<RefCell<Inner>>, controller: ICoreWebView2Controller) {
        // SAFETY: WebView2 on the UI thread; the handlers hold the inner
        // state weakly and the events sender, both fine to outlive it.
        unsafe {
            let Ok(web) = controller.CoreWebView2() else {
                return;
            };
            let mut me = this.borrow_mut();
            if let Ok(settings) = web.Settings() {
                let _ = settings.SetIsScriptEnabled(me.settings.javascript);
                let _ = settings.SetAreDevToolsEnabled(me.settings.inspectable);
                if let (Some(agent), Ok(s2)) = (
                    &me.settings.user_agent,
                    settings.cast::<ICoreWebView2Settings2>(),
                ) {
                    let _ = s2.SetUserAgent(PCWSTR(wide(agent).as_ptr()));
                }
            }
            let mut token = 0i64;
            let events = me.events.clone();
            let _ = web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut uri = PWSTR::null();
                        if args.Uri(&mut uri).is_ok() {
                            events.send(WebEvent::Started { url: take(uri) });
                            events.send(WebEvent::Progress(0.1));
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
            let events = me.events.clone();
            let _ = web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |web, args| {
                    let (Some(web), Some(args)) = (web, args) else {
                        return Ok(());
                    };
                    let url = source_of(&web);
                    let mut ok = BOOL::default();
                    let _ = args.IsSuccess(&mut ok);
                    if ok.as_bool() {
                        events.send(WebEvent::Loaded { url });
                    } else {
                        let mut status = Default::default();
                        let _ = args.WebErrorStatus(&mut status);
                        events.send(WebEvent::Failed {
                            url,
                            error: format!("navigation failed ({})", status.0),
                        });
                    }
                    Ok(())
                })),
                &mut token,
            );
            let events = me.events.clone();
            let _ = web.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web {
                        let mut title = PWSTR::null();
                        if web.DocumentTitle(&mut title).is_ok() {
                            events.send(WebEvent::Title(take(title)));
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
            let events = me.events.clone();
            let _ = web.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |web, _| {
                    if let Some(web) = web {
                        let (mut back, mut forward) = (BOOL::default(), BOOL::default());
                        let _ = web.CanGoBack(&mut back);
                        let _ = web.CanGoForward(&mut forward);
                        events.send(WebEvent::History {
                            back: back.as_bool(),
                            forward: forward.as_bool(),
                        });
                    }
                    Ok(())
                })),
                &mut token,
            );
            // A link that would open a window opens here instead.
            let _ = web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |web, args| {
                    if let (Some(web), Some(args)) = (web, args) {
                        let mut uri = PWSTR::null();
                        if args.Uri(&mut uri).is_ok() {
                            let uri = take(uri);
                            let _ = args.SetHandled(true);
                            let _ = web.Navigate(PCWSTR(wide(&uri).as_ptr()));
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
            let _ = controller.SetBounds(me.bounds);
            let _ = controller.SetIsVisible(me.shown);
            me.controller = Some(controller);
            me.web = Some(web.clone());
            if let Some(source) = me.pending.take() {
                me.show(&source);
            }
            for (script, done) in std::mem::take(&mut me.scripts) {
                me.run(&web, &script, done);
            }
        }
    }

    /// Start making WebView2 in `host`.
    fn start(this: &Rc<RefCell<Inner>>, host: HWND) {
        // SAFETY: COM on the UI thread (an apartment already entered is
        // fine); the handlers hold the inner state weakly.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let weak = Rc::downgrade(this);
            let made = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |error, environment| {
                    let Some(this) = weak.upgrade() else {
                        return Ok(());
                    };
                    let environment = match (error, environment) {
                        (Ok(()), Some(e)) => e,
                        (error, _) => {
                            Inner::fail(&this, error.err().map(|e| e.message()));
                            return Ok(());
                        }
                    };
                    let weak = Rc::downgrade(&this);
                    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                        move |error, controller| {
                            if let Some(this) = weak.upgrade() {
                                match (error, controller) {
                                    (Ok(()), Some(c)) => Inner::ready(&this, c),
                                    (error, _) => {
                                        Inner::fail(&this, error.err().map(|e| e.message()))
                                    }
                                }
                            }
                            Ok(())
                        },
                    ));
                    if let Err(e) = environment.CreateCoreWebView2Controller(host, &handler) {
                        Inner::fail(&this, Some(e.message()));
                    }
                    Ok(())
                },
            ));
            if let Err(e) = CreateCoreWebView2Environment(&made) {
                Inner::fail(this, Some(e.message()));
            }
        }
    }

    fn fail(this: &Rc<RefCell<Inner>>, error: Option<String>) {
        let mut me = this.borrow_mut();
        me.failed = true;
        let url = match me.pending.take() {
            Some(WebSource::Url(url)) => url,
            Some(WebSource::Html { base, .. }) => base.unwrap_or_default(),
            None => String::new(),
        };
        me.events.send(WebEvent::Failed {
            url,
            error: error.unwrap_or_else(|| "WebView2 is not installed".to_owned()),
        });
        for (_, done) in me.scripts.drain(..) {
            done.complete(Err(ServiceError::Unsupported));
        }
    }
}

impl Browser {
    pub(crate) fn new(events: NativeSender<WebEvent>, settings: &WebSettings) -> Option<Self> {
        Some(Browser {
            inner: Rc::new(RefCell::new(Inner {
                events,
                settings: settings.clone(),
                controller: None,
                web: None,
                pending: None,
                scripts: Vec::new(),
                bounds: RECT::default(),
                shown: false,
                failed: false,
            })),
            host: None,
            parent: None,
        })
    }

    pub(crate) fn place(&mut self, place: &NativePlace) {
        let parent = match place.window {
            RawWindowHandle::Win32 { hwnd, .. } if !hwnd.is_null() => HWND(hwnd),
            _ => {
                self.hide();
                return;
            }
        };
        if !place.shown {
            self.hide();
            return;
        }
        // SAFETY: windows on the UI thread: the app's, alive for the call,
        // and the host this browser owns.
        unsafe {
            let host = match self.host {
                Some(host) => {
                    if self.parent != Some(parent) {
                        let _ = SetParent(host, Some(parent));
                    }
                    host
                }
                None => {
                    let instance = GetModuleHandleW(None).ok().map(Into::into);
                    let Ok(host) = CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("Static"),
                        w!(""),
                        WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                        0,
                        0,
                        1,
                        1,
                        Some(parent),
                        None,
                        instance,
                        None,
                    ) else {
                        return;
                    };
                    self.host = Some(host);
                    if !self.inner.borrow().failed {
                        Inner::start(&self.inner, host);
                    }
                    host
                }
            };
            self.parent = Some(parent);
            let px = |v: f32| (v * place.scale).round() as i32;
            let clip = place.clip;
            let _ = SetWindowPos(
                host,
                None,
                px(clip.x),
                px(clip.y),
                px(clip.w.max(0.0)),
                px(clip.h.max(0.0)),
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let _ = ShowWindow(host, SW_SHOWNA);
            let inside = Rect::new(
                place.frame.x - clip.x,
                place.frame.y - clip.y,
                place.frame.w,
                place.frame.h,
            );
            let bounds = RECT {
                left: px(inside.x),
                top: px(inside.y),
                right: px(inside.x + inside.w),
                bottom: px(inside.y + inside.h),
            };
            let mut me = self.inner.borrow_mut();
            me.bounds = bounds;
            me.shown = true;
            if let Some(c) = &me.controller {
                let _ = c.SetBounds(bounds);
                let _ = c.SetIsVisible(true);
            }
        }
    }

    fn hide(&mut self) {
        let mut me = self.inner.borrow_mut();
        me.shown = false;
        // SAFETY: the host and controller this browser owns, on the UI
        // thread.
        unsafe {
            if let Some(c) = &me.controller {
                let _ = c.SetIsVisible(false);
            }
            if let Some(host) = self.host {
                let _ = ShowWindow(host, SW_HIDE);
            }
        }
    }

    pub(crate) fn load(&mut self, source: &WebSource) {
        self.inner.borrow_mut().show(source);
    }

    pub(crate) fn reload(&mut self) {
        if let Some(web) = &self.inner.borrow().web {
            // SAFETY: WebView2 on the UI thread.
            let _ = unsafe { web.Reload() };
        }
    }

    pub(crate) fn stop(&mut self) {
        if let Some(web) = &self.inner.borrow().web {
            // SAFETY: WebView2 on the UI thread.
            let _ = unsafe { web.Stop() };
        }
    }

    pub(crate) fn go(&mut self, delta: i32) {
        if let Some(web) = &self.inner.borrow().web {
            // SAFETY: WebView2 on the UI thread; a step with nowhere to go
            // does nothing.
            let _ = unsafe {
                if delta < 0 {
                    web.GoBack()
                } else {
                    web.GoForward()
                }
            };
        }
    }

    pub(crate) fn eval(&mut self, script: &str, done: Completer<String>) {
        let mut me = self.inner.borrow_mut();
        if me.failed {
            done.complete(Err(ServiceError::Unsupported));
            return;
        }
        match me.web.clone() {
            Some(web) => me.run(&web, script, done),
            None => me.scripts.push((script.to_owned(), done)),
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let mut me = self.inner.borrow_mut();
        // SAFETY: the controller and host this browser owns, on the UI
        // thread; closing the controller lets the web view go.
        unsafe {
            if let Some(c) = me.controller.take() {
                let _ = c.Close();
            }
            me.web = None;
            if let Some(host) = self.host.take() {
                let _ = DestroyWindow(host);
            }
        }
    }
}
