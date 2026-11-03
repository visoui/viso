import gallery::Route
import kit::{Page, Sample}

export component ChoicesPage {
    view {
        Page {
            page: Route::choices
            Sample { title: "Choices"; caption: "To come." }
        }
    }
}
