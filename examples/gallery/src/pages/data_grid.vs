import gallery::Route
import kit::{Page, Sample}

export component DataGridPage {
    view {
        Page {
            page: Route::data_grid
            Sample { title: "Data grid"; caption: "To come." }
        }
    }
}
