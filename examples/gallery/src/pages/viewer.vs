import gallery::Route
import kit::{Page, Sample}

export component ViewerPage {
    view {
        Page {
            page: Route::viewer
            Sample { title: "Interactive viewer"; caption: "To come." }
        }
    }
}
