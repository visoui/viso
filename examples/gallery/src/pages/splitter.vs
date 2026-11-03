import gallery::Route
import kit::{Page, Sample}

export component SplitterPage {
    view {
        Page {
            page: Route::splitter
            Sample { title: "Splitter"; caption: "To come." }
        }
    }
}
