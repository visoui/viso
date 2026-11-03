import gallery::Route
import kit::{Page, Sample}

export component SlidersPage {
    view {
        Page {
            page: Route::sliders
            Sample { title: "Sliders & steppers"; caption: "To come." }
        }
    }
}
