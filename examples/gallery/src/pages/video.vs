import gallery::Route
import kit::{Page, Sample}

export component VideoPage {
    view {
        Page {
            page: Route::video
            Sample { title: "Video"; caption: "To come." }
        }
    }
}
