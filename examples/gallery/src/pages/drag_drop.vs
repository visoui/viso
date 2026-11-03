import gallery::Route
import kit::{Page, Sample}

export component DragDropPage {
    view {
        Page {
            page: Route::drag_drop
            Sample { title: "Drag & drop"; caption: "To come." }
        }
    }
}
