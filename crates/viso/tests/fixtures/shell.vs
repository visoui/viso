import viso::shell::{AppShortcut, set_window_title, set_badge, set_badge_label, clear_badge, set_app_shortcuts, badge_supported, app_shortcuts_supported}

component Shelled {
    state picked = "none"
    state unread = 0
    view {
        Column {
            width: 200dp
            height: 120dp
            on app_shortcut(e) {
                picked = e.id
                set_window_title("Picked {e.id}")
            }
            Button("Offer") {
                on click {
                    set_app_shortcuts([
                        AppShortcut::new("compose", "New message"),
                        AppShortcut::new("inbox", "Inbox").subtitle("3 unread"),
                    ])
                    unread = unread + 2
                    set_badge(unread)
                }
            }
            Button("Label") { on click { set_badge_label("new") } }
            Button("Clear") { on click { clear_badge() } }
            Text("picked {picked}") { width: 200dp; height: 20dp }
            Text("badge {badge_supported()} shortcuts {app_shortcuts_supported()}") { width: 200dp; height: 20dp }
        }
    }
}
