import gallery::Route
import kit::{Page, Sample}

export component AvatarsPage {
    view {
        Page {
            page: Route::avatars
            Sample { title: "Avatars & badges"; caption: "To come." }
        }
    }
}
