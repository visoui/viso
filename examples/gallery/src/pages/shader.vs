import gallery::Route
import kit::{Page, Sample}

export component ShaderPage {
    view {
        Page {
            page: Route::shader
            Sample { title: "Shader view"; caption: "To come." }
        }
    }
}
