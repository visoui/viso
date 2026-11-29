import viso::i18n::tr
import tasks::{clean_title}

// A task on the list. Titles come cleaned by the domain crate
// (`crates/core`), which the views reach through its native library.
record Task {
    id: I64
    title: String
    done: Bool = false
}

fn left(items: List<Task>) -> I64 {
    let mut n = 0
    for item in items { if !item.done { n += 1 } }
    n
}

export component App {
    state items: List<Task> = []
    state next = 1
    state draft = ""
    state missing = false

    action add() {
        match clean_title(draft) {
            Option::Some(title) => {
                let mut out = items
                out.push(Task { id: next, title: title })
                items = out
                next += 1
                draft = ""
                missing = false
            }
            Option::None => { missing = true }
        }
    }

    action toggle(id: I64, done: Bool) {
        let mut out: List<Task> = []
        for item in items {
            if item.id == id { out.push(Task { id: item.id, title: item.title, done: done }) } else { out.push(item) }
        }
        items = out
    }

    view {
        Column {
            width: fill
            height: fill
            align: Align::center
            background: theme.colors.background
            Column {
                width: fill
                max_width: 480dp
                padding: 24dp
                gap: 16dp
                Text(tr("app.title")) {
                    font_size: 28sp
                    color: theme.colors.foreground
                }
                Row {
                    width: fill
                    gap: 8dp
                    align: Align::center
                    TextInput {
                        width: fill
                        styles: [Field]
                        invalid: missing
                        placeholder: tr("app.new")
                        semantics.label: tr("app.field")
                        bind value <=> draft
                        on submitted { add() }
                    }
                    Button(tr("app.add")) {
                        styles: [Primary]
                        on click { add() }
                    }
                }
                if missing {
                    Text(tr("app.empty")) {
                        font_size: 13sp
                        color: theme.colors.error
                        semantics.live: LiveRegion::polite
                    }
                }
                for item in items key item.id {
                    CheckBox(item.title) {
                        checked: item.done
                        on changed({ value }) { toggle(item.id, value) }
                    }
                }
                Text(tr("app.left", count: left(items))) {
                    font_size: 13sp
                    color: theme.colors.muted
                }
            }
        }
    }
}

// The main action: filled with the theme's primary color.
style Primary for Button {
    background: theme.colors.primary
    color: theme.colors.on_primary
    corner_radius: 10dp
    padding: EdgeInsets { start: 20dp, end: 20dp, top: 10dp, bottom: 10dp }
    font_weight: FontWeight::semibold

    when hover {
        background: theme.colors.primary_hover
    }
    when pressed {
        background: theme.colors.primary_hover
    }
}

// A field on the page's ground, ringed while it has the focus, red while
// the task it holds has no title.
style Field for TextInput {
    background: theme.colors.background
    corner_radius: 8dp
    padding: EdgeInsets { start: 12dp, end: 12dp, top: 10dp, bottom: 10dp }
    border: Border { width: 1dp, color: theme.colors.outline }

    when focused {
        border: Border { width: 2dp, color: theme.colors.primary }
    }
    when invalid {
        border: Border { width: 2dp, color: theme.colors.error }
    }
}
