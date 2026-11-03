import gallery::Route
import kit::{Page, Sample}

export component StackPage {
    view {
        Page {
            page: Route::stack
            Sample { title: "Stack & Absolute"; caption: "To come." }
        }
    }
}
