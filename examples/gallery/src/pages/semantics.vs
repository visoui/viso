import gallery::Route
import kit::{Page, Sample}

export component SemanticsPage {
    view {
        Page {
            page: Route::semantics
            Sample { title: "Semantics"; caption: "To come." }
        }
    }
}
