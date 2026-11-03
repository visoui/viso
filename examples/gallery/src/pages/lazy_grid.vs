import gallery::Route
import kit::{Page, Sample}

export component LazyGridPage {
    view {
        Page {
            page: Route::lazy_grid
            Sample { title: "Lazy grid"; caption: "To come." }
        }
    }
}
