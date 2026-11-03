import gallery::Route
import kit::{Page, Sample}

export component VirtualListPage {
    view {
        Page {
            page: Route::virtual_list
            Sample { title: "Virtual list"; caption: "To come." }
        }
    }
}
