import gallery::Route
import kit::{Page, Sample}

export component DialogsPage {
    view {
        Page {
            page: Route::dialogs
            Sample { title: "Modals & sheets"; caption: "To come." }
        }
    }
}
