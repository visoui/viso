import gallery::Route
import kit::{Page, Sample}

export component ProgressPage {
    view {
        Page {
            page: Route::progress
            Sample { title: "Progress"; caption: "To come." }
        }
    }
}
