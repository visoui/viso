import gallery::Route
import kit::{Page, Sample}

export component TextFieldsPage {
    view {
        Page {
            page: Route::text_fields
            Sample { title: "Text fields"; caption: "To come." }
        }
    }
}
