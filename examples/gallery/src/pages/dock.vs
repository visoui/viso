import gallery::Route
import kit::{Page, Sample}

export component DockPage {
    view {
        Page {
            page: Route::dock
            Sample { title: "Dock"; caption: "To come." }
        }
    }
}
