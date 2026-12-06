// The settings: how the mail shows, and the signature under each message.
// Both are shared with the other views of the window, so the shell and the
// message pages follow them, mounted or not when they change.
component Settings {
    @shared("mail.compact")
    state compact = false
    @shared("mail.signature")
    state signature = "Sent from Viso"

    view {
        Column {
            padding: 16dp
            gap: 8dp
            Text("Settings")
            Toggle("Compact") { bind checked <=> compact }
            Button("Sign as Ann") { on click { signature = "Ann" } }
        }
    }
}
