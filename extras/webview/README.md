# viso-webview

A browser in a Viso app. `web_view` declares a box, and the platform's own
web view shows in it: WKWebView on macOS and iOS, `android.webkit.WebView`
on Android, WebView2 on Windows, WebKitGTK on Linux under X11 (loaded at run
time) and an iframe on the web. The platform view follows the box as layout, scrolling and clipping
move it. It hides while the box is hidden and goes away with it. It draws
over the box and handles input there itself, so scrolling, text entry and
links work as they do in the platform's browser.

```rust
use viso_webview::{WebEvent, WebSource, WebViewHandle, web_view};

let browser: WebViewHandle = cx.handle();
button("Back").on_click(move |ev| browser.go_back(ev)).build(cx);
web_view(WebSource::url("https://viso.im/"))
    .on_event(move |event, states| {
        if let WebEvent::Title(title) = event {
            // Show the page's title.
        }
    })
    .handle(browser)
    .build(cx);
```

The page's events come back as `WebEvent`s at the next frame boundary:

- `Started`
- `Progress`
- `Loaded`
- `Failed`
- `Title`
- `History`

The handle has these calls:

- `load`
- `reload`
- `stop`
- `go_back`
- `go_forward`
- `eval`, which runs a script and replies with its value as text.
- `status`, which reads the URL, the title, the loading progress and the history the events have reported so far.

`WebSettings` turns scripts off, sets the user agent, and allows the
platform's developer tools to inspect the view. Inspection is on by default in
debug builds.

The view is built on the core's native views (`viso::ui::native`).
A platform view draws over everything the window draws in its box, Viso popups
included. In headless builds, on Linux under Wayland or without WebKitGTK 2.40,
and on Windows without the WebView2 runtime, the box stays empty and the first
event is `WebEvent::Failed`. On the web a page from another origin can be
shown but not scripted or stepped back through.

`example/` is a small browser with back, forward and reload buttons. Run it with
`VISO_WEBVIEW_CHECK=1` and it loads a page of its own, runs a script in it,
prints what came back and quits.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
