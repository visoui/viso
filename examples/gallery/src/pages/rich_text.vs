import gallery::Route
import kit::{Page, Sample}

export component RichTextPage {
    view {
        Page {
            page: Route::rich_text
            Sample { title: "Rich text & links"; caption: "To come." }
        }
    }
}
