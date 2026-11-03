import gallery::Route
import kit::{Page, Sample}

export component MenusPage {
    view {
        Page {
            page: Route::menus
            Sample { title: "Menus"; caption: "To come." }
        }
    }
}
