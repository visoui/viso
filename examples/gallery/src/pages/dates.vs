import gallery::Route
import kit::{Page, Sample}

export component DatesPage {
    view {
        Page {
            page: Route::dates
            Sample { title: "Dates & times"; caption: "To come." }
        }
    }
}
