// A message, by its id, signed as the settings say.
component Message {
    input id: I64
    @shared("mail.signature")
    state signature = "Sent from Viso"

    view {
        Column {
            padding: 16dp
            Text("Message #{id}")
            Text("— {signature}")
        }
    }
}
