// A form: each TextInput's value is bound (`<=>`) to a field of one
// record, each field's problem is a pure function of the record read by a
// computed value, and the submit is enabled only once the form is complete
// and valid. A problem shows under its field and is announced politely.
// The birthday is optional: a DatePicker bound to an `Option<Date>`.

@derive(Eq)
record Signup {
    name: String = ""
    email: String = ""
    password: String = ""
    born: Option<Date> = None
}

fn email_issue(form: Signup) -> String {
    if form.email != "" && !form.email.contains("@") { return "An email has an @ in it." }
    ""
}

fn password_issue(form: Signup) -> String {
    if form.password != "" && form.password.len() < 8 { return "At least 8 characters." }
    ""
}

// A field's label, the field, and its problem under it.
component Labelled {
    input label: String
    input issue: String = ""

    view {
        Column {
            width: fill
            gap: 4dp
            Text(label) { font_size: 13sp }
            slot
            if issue != "" {
                Text(issue) { font_size: 12sp; color: theme.colors.error; semantics.live: polite }
            }
        }
    }
}

export component SignupForm {
    state form: Signup = Signup {}
    state sent = ""

    computed complete: Bool = form.name != "" && form.email != "" && form.password != ""
    computed valid: Bool = complete && email_issue(form) == "" && password_issue(form) == ""

    action submit() {
        if !valid { return }
        sent = "Welcome, {form.name}."
        form = Signup {}
    }

    view {
        Column {
            width: fill
            height: fill
            padding: 24dp
            gap: 14dp
            Labelled {
                label: "Name"
                TextInput { width: fill; placeholder: "Ada Lovelace"; semantics.label: "Name"; bind value <=> form.name }
            }
            Labelled {
                label: "Email"
                issue: email_issue(form)
                TextInput { width: fill; input: email; invalid: email_issue(form) != ""; semantics.label: "Email"; bind value <=> form.email }
            }
            Labelled {
                label: "Password"
                issue: password_issue(form)
                TextInput { width: fill; secure: true; invalid: password_issue(form) != ""; semantics.label: "Password"; bind value <=> form.password; on submitted { submit() } }
            }
            Labelled {
                label: "Birthday (optional)"
                DatePicker { width: fill; label: "Birthday"; placeholder: "Pick a day"; bind value <=> form.born }
            }
            Button("Create account") { enabled: valid; on click { submit() } }
            if sent != "" {
                Text(sent) { semantics.live: polite }
            }
        }
    }
}
