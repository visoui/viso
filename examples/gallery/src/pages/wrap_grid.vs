import gallery::Route
import kit::{Page, Sample}

export component WrapGridPage {
    view {
        Page {
            page: Route::wrap_grid
            Sample { title: "Wrap & Grid"; caption: "To come." }
        }
    }
}
