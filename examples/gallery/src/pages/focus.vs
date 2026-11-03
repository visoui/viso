import gallery::Route
import kit::{Page, Sample}

export component FocusPage {
    view {
        Page {
            page: Route::focus
            Sample { title: "Focus & keyboard"; caption: "To come." }
        }
    }
}
