// The app's shell: a toolbar over the router view. The title and the back
// button follow the route on top; the toolbar pushes pages; a `mail://` link
// opens its page; while the draft is being edited, a system back action keeps
// the page. The density the settings page chooses is shared, so the toolbar
// shows it as it changes.
import mail::Route
import viso::text::parse_int
import viso::url::{host, path}

component Shell {
    input nav: Navigator<Route>
    state editing = false
    state kept = 0
    @shared("mail.compact")
    state compact = false

    computed title: String = match nav.current() {
        Route::inbox => "Inbox"
        Route::message { id } => "Message {id}"
        Route::settings => "Settings"
    }

    view {
        Column {
            // `mail://message/9` and `mail://settings` open their page over
            // the inbox, whatever showed before.
            on open_url(e) {
                let page = host(e.url)
                if page == "message" {
                    match parse_int(path(e.url).first() ?? "") {
                        Some(id) => {
                            nav.reset(Route::inbox)
                            nav.push(Route::message { id: id })
                        }
                        None => {}
                    }
                } else if page == "settings" {
                    nav.reset(Route::inbox)
                    nav.push(Route::settings)
                } else if page == "inbox" {
                    nav.reset(Route::inbox)
                }
            }
            Row {
                width: fill
                padding: 8dp
                gap: 8dp
                align: center
                Button("Back") {
                    visible: nav.can_pop()
                    on click { let _ = nav.pop() }
                }
                Text(title)
                Button("Message 5") { on click { nav.push(message { id: 5 }) } }
                Button("Settings") { on click { nav.replace(settings) } }
                Toggle("Editing") { bind checked <=> editing }
                Text("{kept} kept")
                Text(if compact { "Compact" } else { "Roomy" })
            }
            RouterView {
                navigator: nav
                on back_requested(e) {
                    if editing {
                        kept += 1
                        e.prevent_default()
                    }
                }
            }
        }
    }
}
