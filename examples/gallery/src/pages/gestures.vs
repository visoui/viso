import gallery::Route
import kit::{Page, Sample}

export component GesturesPage {
    view {
        Page {
            page: Route::gestures
            Sample { title: "Gestures"; caption: "To come." }
        }
    }
}
