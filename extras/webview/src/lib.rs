//! `viso-webview` — a browser in a Viso app: the platform's own web view
//! (WKWebView on macOS and iOS, `android.webkit.WebView` on Android,
//! WebView2 on Windows, WebKitGTK on Linux under X11, an iframe on the web)
//! shown over a node.
//!
//! [`web_view`] declares a box the page shows in. The platform view follows
//! the box as layout, scrolling and clipping move it, is hidden while the box
//! is, and goes with it. It draws over the box and takes the input there
//! itself — scrolling, text entry, links — so a page behaves as it does in
//! the platform's browser.
//!
//! What the page does comes back as [`WebEvent`]s to
//! [`on_event`](WebView::on_event), at the frame boundary after it happens,
//! and a [`WebViewHandle`] loads, goes back and forward, and runs scripts in
//! it:
//!
//! ```ignore
//! let browser: WebViewHandle = cx.handle();
//! web_view(WebSource::url("https://viso.im/"))
//!     .on_event(move |event, states| {
//!         if let WebEvent::Loaded { .. } = event {
//!             let title = browser.eval(states, "document.title");
//!         }
//!     })
//!     .handle(browser)
//!     .build(cx);
//! ```
//!
//! Where there is no platform web view (headless builds, Linux under
//! Wayland or without WebKitGTK, Windows without the WebView2 runtime) the
//! box is left empty and the first event is [`WebEvent::Failed`]. On the
//! web a page from another origin cannot be scripted or stepped through.

use std::cell::RefCell;
use std::rc::Rc;

use viso::services::{Reply, ServiceError, reply};
use viso::ui::native::{NativePlace, NativeSender, NativeView};
use viso::ui::{
    BuildCx, Component, ControlId, Controls, Handle, LeafStyle, Role, Semantics, Sizing,
    StateStore, StateWriter,
};

mod os;

/// What a web view shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSource {
    /// The page at a URL: `https:`, `http:`, `file:` or `data:`.
    Url(String),
    /// A page's HTML, its relative links resolved against `base`.
    Html { html: String, base: Option<String> },
}

impl WebSource {
    /// The page at `url`.
    pub fn url(url: impl Into<String>) -> Self {
        WebSource::Url(url.into())
    }

    /// The page `html`, with no base: its relative links lead nowhere.
    pub fn html(html: impl Into<String>) -> Self {
        WebSource::Html {
            html: html.into(),
            base: None,
        }
    }
}

/// What a page did, as the platform tells it.
#[derive(Debug, Clone, PartialEq)]
pub enum WebEvent {
    /// A page began loading.
    Started { url: String },
    /// How much of the page loading has loaded, from 0 to 1.
    Progress(f32),
    /// The page finished loading.
    Loaded { url: String },
    /// The page could not be loaded, or there is no web view here.
    Failed { url: String, error: String },
    /// The page's title changed.
    Title(String),
    /// Whether there are pages to go back and forward to changed.
    History { back: bool, forward: bool },
}

/// Where the page stands, as the events so far tell it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WebStatus {
    /// The page's URL; empty before the first loads.
    pub url: String,
    /// The page's title.
    pub title: String,
    /// Whether a page is loading.
    pub loading: bool,
    /// How much of the page loading has loaded, from 0 to 1.
    pub progress: f32,
    /// Whether there is a page to go back to.
    pub can_go_back: bool,
    /// Whether there is a page to go forward to.
    pub can_go_forward: bool,
}

impl WebStatus {
    fn hear(&mut self, event: &WebEvent) {
        match event {
            WebEvent::Started { url } => {
                self.url.clone_from(url);
                self.loading = true;
                self.progress = 0.0;
            }
            WebEvent::Progress(p) => self.progress = *p,
            WebEvent::Loaded { url } => {
                self.url.clone_from(url);
                self.loading = false;
                self.progress = 1.0;
            }
            WebEvent::Failed { .. } => self.loading = false,
            WebEvent::Title(title) => self.title.clone_from(title),
            WebEvent::History { back, forward } => {
                self.can_go_back = *back;
                self.can_go_forward = *forward;
            }
        }
    }
}

/// How a web view behaves.
#[derive(Debug, Clone, PartialEq)]
pub struct WebSettings {
    /// Whether pages run scripts (defaults to `true`).
    pub javascript: bool,
    /// Whether the platform's developer tools may inspect it: Safari's Web
    /// Inspector, Chrome's remote debugging (defaults to debug builds).
    pub inspectable: bool,
    /// The user agent to send instead of the platform's.
    pub user_agent: Option<String>,
}

impl Default for WebSettings {
    fn default() -> Self {
        Self {
            javascript: true,
            inspectable: cfg!(debug_assertions),
            user_agent: None,
        }
    }
}

/// The handler of a web view's events.
type OnEvent = Box<dyn FnMut(WebEvent, &mut StateStore)>;

/// A web view, to [`build`](Self::build) or place as a component.
pub struct WebView {
    source: WebSource,
    size: Sizing,
    settings: WebSettings,
    label: Option<String>,
    on_event: RefCell<Option<OnEvent>>,
    handle: Option<WebViewHandle>,
}

/// A web view showing `source`, filling the room it is given.
pub fn web_view(source: WebSource) -> WebView {
    WebView {
        source,
        size: Sizing::fill(),
        settings: WebSettings::default(),
        label: None,
        on_event: RefCell::new(None),
        handle: None,
    }
}

impl WebView {
    /// Size it as `size` says (defaults to filling its room).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Behave as `settings` say.
    pub fn settings(mut self, settings: WebSettings) -> Self {
        self.settings = settings;
        self
    }

    /// What assistive technology calls it (defaults to the page's title).
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Call `handler` with each [`WebEvent`], at the frame boundary after
    /// it happens; its state writes land in that frame.
    pub fn on_event(self, handler: impl FnMut(WebEvent, &mut StateStore) + 'static) -> Self {
        *self.on_event.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Bind `handle` to it, minted beforehand with `cx.handle()`.
    pub fn handle(mut self, handle: WebViewHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Declare it, and the handle that drives it.
    pub fn build(self, cx: &mut BuildCx<'_>) -> WebViewHandle {
        let handle = self.handle.unwrap_or_else(|| cx.handle());
        let node = cx.leaf(LeafStyle {
            size: self.size,
            ..Default::default()
        });
        self.declare(cx, node, handle.0);
        handle
    }

    fn declare(&self, cx: &mut BuildCx<'_>, node: Handle, handle: ControlId) {
        let semantics = Semantics::role(Role::Group);
        cx.semantics(
            node,
            match &self.label {
                Some(label) => semantics.with_label(label),
                None => semantics,
            },
        );
        let parts = Rc::new(Parts {
            status: RefCell::new(WebStatus::default()),
            browser: RefCell::new(None),
        });
        let mut on_event = self.on_event.borrow_mut().take();
        let heard = Rc::downgrade(&parts);
        let events: NativeSender<WebEvent> = cx.native_events(node, move |event, states| {
            if let Some(parts) = heard.upgrade() {
                parts.status.borrow_mut().hear(&event);
            }
            if let Some(on_event) = &mut on_event {
                on_event(event, states);
            }
        });
        match os::Browser::new(events.clone(), &self.settings) {
            Some(browser) => {
                let browser = Rc::new(RefCell::new(browser));
                browser.borrow_mut().load(&self.source);
                *parts.browser.borrow_mut() = Some(Rc::clone(&browser));
                cx.native_view(node, Shown(browser));
            }
            None => {
                let url = match &self.source {
                    WebSource::Url(url) => url.clone(),
                    WebSource::Html { base, .. } => base.clone().unwrap_or_default(),
                };
                events.send(WebEvent::Failed {
                    url,
                    error: "there is no web view on this platform".to_owned(),
                });
            }
        }
        cx.bind_control(handle, node.id(), parts);
    }
}

impl Component for WebView {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let handle = self.handle.map_or(ControlId::DETACHED, |h| h.0);
        let node = cx.leaf(LeafStyle {
            size: self.size,
            ..Default::default()
        });
        self.declare(cx, node, handle);
    }
}

/// The platform view, as the node's native view.
struct Shown(Rc<RefCell<os::Browser>>);

impl NativeView for Shown {
    fn place(&mut self, place: &NativePlace) {
        self.0.borrow_mut().place(place);
    }
}

/// What a handle reaches.
struct Parts {
    status: RefCell<WebStatus>,
    browser: RefCell<Option<Rc<RefCell<os::Browser>>>>,
}

impl Parts {
    fn with(&self, f: impl FnOnce(&mut os::Browser)) {
        if let Some(browser) = &*self.browser.borrow() {
            f(&mut browser.borrow_mut());
        }
    }
}

viso::ui::control_handle! {
    /// A built [`WebView`], to load pages in it, move through its history
    /// and run scripts. `Copy`; once the view is gone every call is a no-op.
    pub struct WebViewHandle;
}

impl WebViewHandle {
    fn parts(self, cx: &(impl Controls + ?Sized)) -> Option<Rc<Parts>> {
        cx.control::<Parts>(self.0)
    }

    /// Show `source` instead.
    pub fn load(self, cx: &mut dyn StateWriter, source: &WebSource) {
        if let Some(parts) = self.parts(cx) {
            parts.with(|b| b.load(source));
        }
    }

    /// Load the page again.
    pub fn reload(self, cx: &mut dyn StateWriter) {
        if let Some(parts) = self.parts(cx) {
            parts.with(|b| b.reload());
        }
    }

    /// Stop loading the page.
    pub fn stop(self, cx: &mut dyn StateWriter) {
        if let Some(parts) = self.parts(cx) {
            parts.with(|b| b.stop());
        }
    }

    /// Go back a page, where there is one.
    pub fn go_back(self, cx: &mut dyn StateWriter) {
        if let Some(parts) = self.parts(cx) {
            parts.with(|b| b.go(-1));
        }
    }

    /// Go forward a page, where there is one.
    pub fn go_forward(self, cx: &mut dyn StateWriter) {
        if let Some(parts) = self.parts(cx) {
            parts.with(|b| b.go(1));
        }
    }

    /// Run `script` in the page; the reply is what it evaluates to, as
    /// text: a string as it is, anything else as JSON.
    pub fn eval(self, cx: &mut dyn StateWriter, script: &str) -> Reply<String> {
        let (done, answer) = reply();
        match self.parts(cx) {
            Some(parts) if parts.browser.borrow().is_some() => {
                parts.with(|b| b.eval(script, done));
            }
            _ => done.complete(Err(ServiceError::Unsupported)),
        }
        answer
    }

    /// Where the page stands, as its events so far tell it.
    pub fn status(self, cx: &impl Controls) -> Option<WebStatus> {
        Some(self.parts(cx)?.status.borrow().clone())
    }
}

/// `script` run so it gives back text: a string as it is, anything else
/// as JSON.
#[cfg_attr(
    not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        target_os = "linux",
        windows,
        all(target_arch = "wasm32", target_os = "unknown")
    )),
    allow(dead_code)
)]
fn wrap_script(script: &str) -> String {
    format!(
        "(function(){{var v=(0,eval)({});if(typeof v==='string')return v;\
         var j=JSON.stringify(v);return j===undefined?'null':j;}})()",
        quote(script)
    )
}

/// `text` as a JavaScript string literal.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The text a script's JSON value stands for: a string literal decoded,
/// anything else as it is.
#[cfg_attr(not(any(target_os = "android", windows)), allow(dead_code))]
fn unjson(json: &str) -> String {
    let Some(body) = json.strip_prefix('"').and_then(|j| j.strip_suffix('"')) else {
        return json.to_owned();
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let unit = |chars: &mut std::str::Chars<'_>| {
                    let hex: String = chars.by_ref().take(4).collect();
                    u16::from_str_radix(&hex, 16).ok()
                };
                let Some(first) = unit(&mut chars) else {
                    break;
                };
                let mut units = vec![first];
                if (0xd800..0xdc00).contains(&first) {
                    let rest = chars.as_str();
                    if let Some(low) = rest.strip_prefix("\\u") {
                        let mut more = low.chars();
                        if let Some(second) = unit(&mut more) {
                            units.push(second);
                            chars = more;
                        }
                    }
                }
                out.push_str(&String::from_utf16_lossy(&units));
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_json_string_reads_as_its_text() {
        assert_eq!(
            unjson(r#""a\"b\\c\nd\u00e9\ud83d\ude00""#),
            "a\"b\\c\nd\u{e9}\u{1f600}"
        );
        assert_eq!(unjson("null"), "null");
    }

    #[test]
    fn a_script_is_quoted_whole() {
        assert_eq!(quote("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\\u0001\"");
        assert!(wrap_script("1+1").contains("(0,eval)(\"1+1\")"));
    }

    #[test]
    fn the_status_follows_the_events() {
        let mut status = WebStatus::default();
        for event in [
            WebEvent::Started {
                url: "https://a/".into(),
            },
            WebEvent::Progress(0.5),
            WebEvent::Title("A".into()),
            WebEvent::History {
                back: true,
                forward: false,
            },
        ] {
            status.hear(&event);
        }
        assert!(status.loading);
        assert_eq!(status.progress, 0.5);
        status.hear(&WebEvent::Loaded {
            url: "https://a/b".into(),
        });
        assert_eq!(
            status,
            WebStatus {
                url: "https://a/b".into(),
                title: "A".into(),
                loading: false,
                progress: 1.0,
                can_go_back: true,
                can_go_forward: false,
            }
        );
    }
}
