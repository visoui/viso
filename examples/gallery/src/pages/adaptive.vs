import gallery::Route
import kit::{Page, Sample}

export component AdaptivePage {
    view {
        Page {
            page: Route::adaptive
            Sample { title: "Adaptive layout"; caption: "To come." }
        }
    }
}
