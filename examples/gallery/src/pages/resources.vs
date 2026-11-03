import gallery::Route
import kit::{Page, Sample}

export component ResourcesPage {
    view {
        Page {
            page: Route::resources
            Sample { title: "Resources"; caption: "To come." }
        }
    }
}
