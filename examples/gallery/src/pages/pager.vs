import gallery::Route
import kit::{Page, Sample}

export component PagerPage {
    view {
        Page {
            page: Route::pager
            Sample { title: "Pager & carousel"; caption: "To come." }
        }
    }
}
