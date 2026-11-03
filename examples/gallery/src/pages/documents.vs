import gallery::Route
import kit::{Page, Sample}

export component DocumentsPage {
    view {
        Page {
            page: Route::documents
            Sample { title: "Documents"; caption: "To come." }
        }
    }
}
