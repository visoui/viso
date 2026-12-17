import viso::dialog::{alert, confirm, action_sheet}

component Asking {
    state said = "none"
    task remove() -> Bool {
        await confirm({
            title: "Delete the album?"
            message: "Its photos go with it."
            action: "Delete"
            destructive: true
        })
    }
    task photo() -> I64 {
        await action_sheet({ options: ["Take Photo", "Remove Photo"], destructive: Some(1) }) ?? -1
    }
    task ask(asked: ConfirmDialog) -> Bool { await confirm(asked) }
    task saved() -> Bool {
        await alert({ title: "Saved" })
        true
    }
    view {
        Column {
            width: 300dp
            Text("said {said}") { width: 300dp; height: 20dp }
            Button("Remove") { on click { start remove() { success(yes) { said = "delete {yes}" } } } }
            Button("Photo") { on click { start photo() { success(i) { said = "picked {i}" } } } }
            Button("Reset") {
                on click {
                    let asked = ConfirmDialog { title: "Start afresh?", action: "Start afresh", destructive: true }
                    start ask(asked) { success(yes) { said = "reset {yes}" } }
                }
            }
            Button("Save") { on click { start saved() { success(_ok) { said = "saved" } } } }
        }
    }
}
