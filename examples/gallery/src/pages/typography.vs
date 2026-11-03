import gallery::Route
import kit::{Page, Sample}

export component TypographyPage {
    view {
        Page {
            page: Route::typography
            Sample { title: "Typography"; caption: "To come." }
        }
    }
}
