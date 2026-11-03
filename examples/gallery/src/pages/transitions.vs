import gallery::Route
import kit::{Page, Sample}

export component TransitionsPage {
    view {
        Page {
            page: Route::transitions
            Sample { title: "Transitions"; caption: "To come." }
        }
    }
}
