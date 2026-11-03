import gallery::Route
import kit::{Page, Sample}

export component ButtonsPage {
    view {
        Page {
            page: Route::buttons
            Sample { title: "Buttons"; caption: "To come." }
        }
    }
}
