import gallery::Route
import kit::{Page, Sample}

export component NoticesPage {
    view {
        Page {
            page: Route::notices
            Sample { title: "Toasts & tooltips"; caption: "To come." }
        }
    }
}
