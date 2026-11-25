package dev.viso.webview;

import android.app.Activity;
import android.graphics.Bitmap;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;

/**
 * A web view over a Viso node: a WebView inside a host layout that clips it,
 * added to the activity's content over the Viso surface. Every call posts to
 * the UI thread, where the views live and their callbacks run; what they
 * report goes to the native side, through the sender this was made with,
 * until close() lets it go.
 */
public final class VisoWebView {
    static final int STARTED = 0;
    static final int PROGRESS = 1;
    static final int LOADED = 2;
    static final int FAILED = 3;
    static final int TITLE = 4;
    static final int HISTORY = 5;

    private final Activity activity;
    private final long sender;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private FrameLayout host;
    private WebView web;
    private boolean closed;

    public VisoWebView(
            Activity activity, long sender, boolean javascript, boolean inspectable,
            String userAgent) {
        this.activity = activity;
        this.sender = sender;
        ui.post(() -> create(javascript, inspectable, userAgent));
    }

    private void create(boolean javascript, boolean inspectable, String userAgent) {
        if (closed) {
            return;
        }
        WebView.setWebContentsDebuggingEnabled(inspectable);
        web = new WebView(activity);
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(javascript);
        settings.setDomStorageEnabled(true);
        if (userAgent != null) {
            settings.setUserAgentString(userAgent);
        }
        web.setWebViewClient(new WebViewClient() {
            @Override
            public void onPageStarted(WebView view, String url, Bitmap favicon) {
                report(STARTED, url, 0f);
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                report(LOADED, url, 1f);
                history(view);
            }

            @Override
            public void onReceivedError(
                    WebView view, WebResourceRequest request, WebResourceError error) {
                if (request.isForMainFrame()) {
                    report(FAILED, request.getUrl().toString() + "\n" + error.getDescription(), 0f);
                }
            }

            @Override
            public void doUpdateVisitedHistory(WebView view, String url, boolean reload) {
                history(view);
            }
        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onProgressChanged(WebView view, int progress) {
                report(PROGRESS, null, progress / 100f);
            }

            @Override
            public void onReceivedTitle(WebView view, String title) {
                report(TITLE, title, 0f);
            }
        });
        host = new FrameLayout(activity);
        host.setClipChildren(true);
        host.addView(web, new FrameLayout.LayoutParams(1, 1));
        host.setVisibility(View.GONE);
        ViewGroup content = activity.findViewById(android.R.id.content);
        content.addView(host, new FrameLayout.LayoutParams(1, 1));
    }

    private void report(int kind, String text, float value) {
        if (!closed) {
            nativeEvent(sender, kind, text, value, false, false);
        }
    }

    private void history(WebView view) {
        if (!closed) {
            nativeEvent(sender, HISTORY, null, 0f, view.canGoBack(), view.canGoForward());
        }
    }

    /** Show the host at the box (hx, hy, hw, hh) and the page inside it at (wx, wy, ww, wh). */
    public void place(
            boolean shown, int hx, int hy, int hw, int hh, int wx, int wy, int ww, int wh) {
        ui.post(() -> {
            if (closed || host == null) {
                return;
            }
            if (!shown) {
                host.setVisibility(View.GONE);
                return;
            }
            ViewGroup.LayoutParams hp = host.getLayoutParams();
            hp.width = Math.max(hw, 1);
            hp.height = Math.max(hh, 1);
            host.setLayoutParams(hp);
            host.setX(hx);
            host.setY(hy);
            ViewGroup.LayoutParams wp = web.getLayoutParams();
            wp.width = Math.max(ww, 1);
            wp.height = Math.max(wh, 1);
            web.setLayoutParams(wp);
            web.setX(wx);
            web.setY(wy);
            host.setVisibility(View.VISIBLE);
        });
    }

    public void loadUrl(String url) {
        ui.post(() -> {
            if (web != null) {
                web.loadUrl(url);
            }
        });
    }

    public void loadHtml(String html, String base) {
        ui.post(() -> {
            if (web != null) {
                web.loadDataWithBaseURL(base, html, "text/html", "utf-8", null);
            }
        });
    }

    public void reload() {
        ui.post(() -> {
            if (web != null) {
                web.reload();
            }
        });
    }

    public void stop() {
        ui.post(() -> {
            if (web != null) {
                web.stopLoading();
            }
        });
    }

    public void go(int delta) {
        ui.post(() -> {
            if (web != null && web.canGoBackOrForward(delta)) {
                web.goBackOrForward(delta);
            }
        });
    }

    /** Run script; its value, as JSON, goes to the native side under token. */
    public void eval(String script, long token) {
        ui.post(() -> {
            if (web == null) {
                nativeEval(token, null);
                return;
            }
            web.evaluateJavascript(script, value -> nativeEval(token, value));
        });
    }

    /** Take the views down; the sender is let go once nothing more can report. */
    public void close() {
        ui.post(() -> {
            closed = true;
            if (host != null) {
                ViewGroup parent = (ViewGroup) host.getParent();
                if (parent != null) {
                    parent.removeView(host);
                }
                web.stopLoading();
                web.destroy();
                host = null;
                web = null;
            }
            nativeRelease(sender);
        });
    }

    static native void nativeEvent(
            long sender, int kind, String text, float value, boolean back, boolean forward);

    static native void nativeEval(long token, String value);

    static native void nativeRelease(long sender);
}
