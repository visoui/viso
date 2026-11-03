import gallery::Route
import kit::{Page, Sample}

export component I18nPage {
    view {
        Page {
            page: Route::i18n
            Sample { title: "Language & direction"; caption: "To come." }
        }
    }
}
