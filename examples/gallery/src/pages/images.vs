import gallery::Route
import kit::{Page, Sample}

export component ImagesPage {
    view {
        Page {
            page: Route::images
            Sample { title: "Images"; caption: "To come." }
        }
    }
}
