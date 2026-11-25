//! A browser: back, forward and reload over the platform's web view, which
//! starts at `VISO_WEBVIEW_URL` or a page of its own.
//!
//! With `VISO_WEBVIEW_CHECK` set it shows the page of its own in a box
//! below the toolbar, runs a script in it once it loads, prints what the
//! page reported and the script gave, and quits: what a check on a device
//! reads.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake};

use viso::platform::launch_var;
use viso::prelude::*;
use viso::ui::Length;
use viso_webview::{WebEvent, WebSource, WebViewHandle, web_view};

const PAGE: &str = "<!doctype html><html><head><title>Viso WebView</title>\
<meta name=viewport content='width=device-width'></head>\
<body style='margin:0;font:24px sans-serif;background:#2b6cb0;color:white'>\
<h1 style='margin:24px'>Hello from the web</h1>\
<p id=sum style='margin:24px'></p>\
<script>document.getElementById('sum').textContent = '6 × 7 = ' + 6 * 7;</script>\
</body></html>";

struct Browser;

impl Application for Browser {
    fn new(_cx: &mut AppCx) -> Self {
        Browser
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let check = launch_var("VISO_WEBVIEW_CHECK").is_some();
        let source = match launch_var("VISO_WEBVIEW_URL") {
            Some(url) if !check => WebSource::url(url),
            _ => WebSource::html(PAGE),
        };
        let browser: WebViewHandle = cx.handle();
        cx.flex(
            FlexStyle {
                axis: Axis::Column,
                size: Sizing::fill(),
                ..Default::default()
            },
            |cx| {
                cx.flex(
                    FlexStyle {
                        axis: Axis::Row,
                        size: Sizing {
                            width: Length::Fill { weight: 1.0 },
                            height: Length::Fit,
                        },
                        gap: 8.0,
                        padding: Inset::all(8.0),
                        ..Default::default()
                    },
                    |cx| {
                        button("Back")
                            .on_click(move |ev| browser.go_back(ev))
                            .build(cx);
                        button("Forward")
                            .on_click(move |ev| browser.go_forward(ev))
                            .build(cx);
                        button("Reload")
                            .on_click(move |ev| browser.reload(ev))
                            .build(cx);
                    },
                );
                web_view(source)
                    .on_event(move |event, states| {
                        println!("webview: {event:?}");
                        if check && matches!(event, WebEvent::Loaded { .. }) {
                            let answer = browser.eval(
                                states,
                                "[document.title, document.getElementById('sum').textContent, \
                                 innerWidth + 'x' + innerHeight].join(' | ')",
                            );
                            std::thread::spawn(move || {
                                let answer = block_on(answer);
                                println!("webview: eval {answer:?}");
                                std::process::exit(if answer.is_ok() { 0 } else { 1 });
                            });
                        }
                    })
                    .handle(browser)
                    .build(cx);
            },
        );
    }
}

/// Wait on `future` on this thread.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
        std::thread::park();
    }
}

fn main() {
    viso::run::<Browser>();
}
