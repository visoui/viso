import gallery::Route
import kit::{Page, Sample}

export component PersistencePage {
    view {
        Page {
            page: Route::persistence
            Sample { title: "Persistence"; caption: "To come." }
        }
    }
}
