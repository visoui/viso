import gallery::Route
import kit::{Page, Sample}

export component ScrollPage {
    view {
        Page {
            page: Route::scroll
            Sample { title: "Scroll"; caption: "To come." }
        }
    }
}
