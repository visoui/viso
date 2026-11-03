import gallery::Route
import kit::{Page, Sample}

export component ReducedMotionPage {
    view {
        Page {
            page: Route::reduced_motion
            Sample { title: "Reduced motion"; caption: "To come." }
        }
    }
}
