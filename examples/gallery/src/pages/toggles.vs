import gallery::Route
import kit::{Page, Sample}

export component TogglesPage {
    view {
        Page {
            page: Route::toggles
            Sample { title: "Toggles"; caption: "To come." }
        }
    }
}
