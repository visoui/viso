import gallery::Route
import kit::{Page, Sample}

export component EnvironmentPage {
    view {
        Page {
            page: Route::environment
            Sample { title: "Environment"; caption: "To come." }
        }
    }
}
