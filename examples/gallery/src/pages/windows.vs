// Windows: mini programs that each open in a window of their own.

import gallery::Route
import kit::{Page, Sample, Note}

export component WindowsPage {
    view {
        Page {
            page: Route::windows
            Sample {
                title: "Mini programs"
                caption: "Each button opens a phone-sized window beside this one, as a chat app opens a mini program. Its capsule's ✕ closes the window and ••• opens the next program in another. Each window keeps its own state: two Tally windows count apart. The windows' system buttons work as usual, and the last button closes them all."
                MiniPrograms {}
            }
            Note { text: "viso::window(config).content(..).open(ev) opens a window from a handler and returns a WindowHandle that closes it. The desktop opens as many as you like; on iOS, Android and the web an app has its one window." }
        }
    }
}
