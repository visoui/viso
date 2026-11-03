import gallery::Route
import kit::{Page, Sample}

export component ColorPage {
    view {
        Page {
            page: Route::color_picking
            Sample { title: "Color picker"; caption: "To come." }
        }
    }
}
