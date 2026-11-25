//! The web: an iframe in a clipping host element laid over the canvas.
//!
//! The host is put at the part of the node's box that shows and the frame
//! inside it at the whole box. A page from another origin is a closed box:
//! its loads are heard, but its title, history and scripts are the page's
//! own, and a script run in it is refused. A same-origin page (a `data:`
//! page shown as `srcdoc`, the app's own pages) answers all of them.

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Function, Reflect};
use viso::platform::RawWindowHandle;
use viso::services::{Completer, ServiceError};
use viso::ui::native::{NativePlace, NativeSender};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Document, Element, HtmlElement, HtmlIFrameElement};

use crate::{WebEvent, WebSettings, WebSource};

/// A web view, in the document once placed.
pub(crate) struct Browser {
    document: Document,
    host: HtmlElement,
    frame: HtmlIFrameElement,
    events: NativeSender<WebEvent>,
    /// The URL last asked for, what a cross-origin page is known by.
    asked: Rc<RefCell<String>>,
    _on_load: Closure<dyn FnMut()>,
    placed: bool,
}

/// The page's own window, where its origin lets it be reached.
fn inner(frame: &HtmlIFrameElement) -> Option<web_sys::Window> {
    let window = frame.content_window()?;
    // A cross-origin window throws on reading its location's href.
    Reflect::get(&window, &"location".into())
        .ok()
        .and_then(|l| Reflect::get(&l, &"href".into()).ok())?;
    Some(window)
}

fn style(element: &HtmlElement, pairs: &[(&str, &str)]) {
    let style = element.style();
    for (k, v) in pairs {
        let _ = style.set_property(k, v);
    }
}

impl Browser {
    pub(crate) fn new(events: NativeSender<WebEvent>, settings: &WebSettings) -> Option<Self> {
        let document = web_sys::window()?.document()?;
        let host: HtmlElement = document.create_element("div").ok()?.dyn_into().ok()?;
        style(
            &host,
            &[
                ("position", "absolute"),
                ("overflow", "hidden"),
                ("display", "none"),
                ("left", "0px"),
                ("top", "0px"),
            ],
        );
        let frame: HtmlIFrameElement = document.create_element("iframe").ok()?.dyn_into().ok()?;
        style(
            &frame,
            &[("position", "absolute"), ("border", "0"), ("margin", "0")],
        );
        if !settings.javascript {
            let _ = frame.set_attribute(
                "sandbox",
                "allow-same-origin allow-forms allow-popups allow-top-navigation-by-user-activation",
            );
        }
        let asked = Rc::new(RefCell::new(String::new()));
        let on_load = {
            let (frame, events, asked) = (frame.clone(), events.clone(), Rc::clone(&asked));
            Closure::<dyn FnMut()>::new(move || {
                let (url, title) = match inner(&frame) {
                    Some(window) => (
                        window.location().href().unwrap_or_default(),
                        window.document().map(|d| d.title()),
                    ),
                    None => (asked.borrow().clone(), None),
                };
                if url == "about:blank" && asked.borrow().is_empty() {
                    return;
                }
                if let Some(title) = title {
                    events.send(WebEvent::Title(title));
                }
                events.send(WebEvent::Loaded { url });
            })
        };
        frame
            .add_event_listener_with_callback("load", on_load.as_ref().unchecked_ref())
            .ok()?;
        host.append_child(&frame).ok()?;
        Some(Browser {
            document,
            host,
            frame,
            events,
            asked,
            _on_load: on_load,
            placed: false,
        })
    }

    fn canvas(&self, id: u32) -> Option<Element> {
        self.document
            .query_selector(&format!("[data-viso-canvas=\"{id}\"]"))
            .ok()
            .flatten()
    }

    pub(crate) fn place(&mut self, place: &NativePlace) {
        let canvas = match place.window {
            RawWindowHandle::WebCanvas { canvas_id } => self.canvas(canvas_id),
            _ => None,
        };
        let (Some(canvas), true) = (canvas, place.shown) else {
            style(&self.host, &[("display", "none")]);
            return;
        };
        if !self.placed {
            let Some(body) = self.document.body() else {
                return;
            };
            if body.append_child(&self.host).is_err() {
                return;
            }
            self.placed = true;
        }
        let at = canvas.get_bounding_client_rect();
        let window = web_sys::window();
        let (sx, sy) = window
            .map(|w| (w.scroll_x().unwrap_or(0.0), w.scroll_y().unwrap_or(0.0)))
            .unwrap_or((0.0, 0.0));
        let px = |v: f64| format!("{v}px");
        let clip = place.clip;
        style(
            &self.host,
            &[
                ("display", "block"),
                ("left", &px(at.left() + sx + f64::from(clip.x))),
                ("top", &px(at.top() + sy + f64::from(clip.y))),
                ("width", &px(f64::from(clip.w.max(0.0)))),
                ("height", &px(f64::from(clip.h.max(0.0)))),
            ],
        );
        style(
            &self.frame,
            &[
                ("left", &px(f64::from(place.frame.x - clip.x))),
                ("top", &px(f64::from(place.frame.y - clip.y))),
                ("width", &px(f64::from(place.frame.w.max(0.0)))),
                ("height", &px(f64::from(place.frame.h.max(0.0)))),
            ],
        );
    }

    pub(crate) fn load(&mut self, source: &WebSource) {
        let url = match source {
            WebSource::Url(url) => {
                let _ = self.frame.remove_attribute("srcdoc");
                self.frame.set_src(url);
                url.clone()
            }
            WebSource::Html { html, base } => {
                let page = match base {
                    Some(base) => format!("<base href=\"{}\">{html}", base.replace('"', "&quot;")),
                    None => html.clone(),
                };
                self.frame.set_srcdoc(&page);
                base.clone().unwrap_or_else(|| "about:srcdoc".to_owned())
            }
        };
        self.asked.replace(url.clone());
        self.events.send(WebEvent::Started { url });
    }

    pub(crate) fn reload(&mut self) {
        match inner(&self.frame) {
            Some(window) => {
                let _ = window.location().reload();
            }
            None => {
                let src = self.frame.src();
                self.frame.set_src(&src);
            }
        }
    }

    pub(crate) fn stop(&mut self) {
        if let Some(window) = self.frame.content_window() {
            let _ = window.stop();
        }
    }

    pub(crate) fn go(&mut self, delta: i32) {
        if let Some(window) = inner(&self.frame)
            && let Ok(history) = window.history()
        {
            let _ = history.go_with_delta(delta);
        }
    }

    pub(crate) fn eval(&mut self, script: &str, done: Completer<String>) {
        let Some(window) = inner(&self.frame) else {
            done.complete(Err(ServiceError::Unsupported));
            return;
        };
        let result = Reflect::get(&window, &"eval".into())
            .and_then(|f| f.dyn_into::<Function>().map_err(JsValue::from))
            .and_then(|eval| eval.call1(&window, &crate::wrap_script(script).into()));
        done.complete(match result {
            Ok(value) => Ok(value.as_string().unwrap_or_else(|| "null".to_owned())),
            Err(error) => Err(ServiceError::Failed(
                error
                    .as_string()
                    .or_else(|| {
                        Reflect::get(&error, &"message".into())
                            .ok()
                            .and_then(|m| m.as_string())
                    })
                    .unwrap_or_else(|| "the script threw".to_owned()),
            )),
        });
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.host.remove();
    }
}
