import gallery::Route
import kit::{Page, Sample}

export component MaterialsPage {
    view {
        Page {
            page: Route::materials
            Sample { title: "Materials"; caption: "To come." }
        }
    }
}
