import gallery::Route
import kit::{Page, Sample}

export component FormsPage {
    view {
        Page {
            page: Route::forms
            Sample { title: "Forms"; caption: "To come." }
        }
    }
}
