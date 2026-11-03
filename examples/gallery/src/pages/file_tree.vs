import gallery::Route
import kit::{Page, Sample}

export component FileTreePage {
    view {
        Page {
            page: Route::file_tree
            Sample { title: "File tree"; caption: "To come." }
        }
    }
}
