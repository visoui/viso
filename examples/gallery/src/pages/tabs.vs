import gallery::Route
import kit::{Page, Sample}

export component TabsPage {
    view {
        Page {
            page: Route::tabs
            Sample { title: "Tabs & disclosure"; caption: "To come." }
        }
    }
}
