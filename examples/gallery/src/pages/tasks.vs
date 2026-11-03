import gallery::Route
import kit::{Page, Sample}

export component TasksPage {
    view {
        Page {
            page: Route::tasks
            Sample { title: "Tasks & timers"; caption: "To come." }
        }
    }
}
