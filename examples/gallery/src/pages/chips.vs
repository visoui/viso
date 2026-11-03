import gallery::Route
import kit::{Page, Sample}

export component ChipsPage {
    view {
        Page {
            page: Route::chips
            Sample { title: "Chips"; caption: "To come." }
        }
    }
}
