import gallery::Route
import kit::{Page, Sample}

export component StatePage {
    view {
        Page {
            page: Route::state
            Sample { title: "State & effects"; caption: "To come." }
        }
    }
}
