import gallery::Route
import kit::{Page, Sample}

export component FlexPage {
    view {
        Page {
            page: Route::flex
            Sample { title: "Row, Column & Flex"; caption: "To come." }
        }
    }
}
