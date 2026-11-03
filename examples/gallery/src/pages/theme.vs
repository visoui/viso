import gallery::Route
import kit::{Page, Sample}

export component ThemePage {
    view {
        Page {
            page: Route::theme
            Sample { title: "Theme"; caption: "To come." }
        }
    }
}
