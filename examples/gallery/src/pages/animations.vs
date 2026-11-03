import gallery::Route
import kit::{Page, Sample}

export component AnimationsPage {
    view {
        Page {
            page: Route::animations
            Sample { title: "Animations"; caption: "To come." }
        }
    }
}
