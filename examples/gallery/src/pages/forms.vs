// A form: each field's issue a computed value, the submit disabled until
// the form is complete and valid, errors in live regions, and the submit a
// task the page waits on.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Field, Filled, Outlined}

@derive(Eq)
enum Phase {
    editing
    sending
    failed(String)
    done
}

record Signup {
    name: String = ""
    email: String = ""
    password: String = ""
    confirm: String = ""
    plan: U32 = 0
    terms: Bool = false
}

fn name_issue(form: Signup) -> String {
    if form.name != "" && form.name.trim().len() < 2 { return "A name has two letters at least." }
    ""
}

fn email_issue(form: Signup) -> String {
    if form.email != "" && !(form.email.contains("@") && form.email.contains(".")) {
        return "An email address has an @ and a domain."
    }
    ""
}

fn password_issue(form: Signup) -> String {
    if form.password != "" && form.password.len() < 8 { return "Use eight characters or more." }
    ""
}

fn confirm_issue(form: Signup) -> String {
    if form.confirm != "" && form.confirm != form.password { return "The passwords differ." }
    ""
}

// A field's label, the field itself, and its issue under it.
component Labelled {
    input label: String
    input issue: String = ""

    view {
        Column {
            width: fill
            gap: 6dp
            Text(label) { font_size: 13sp; font_weight: FontWeight::medium }
            slot
            if issue != "" {
                Text(issue) {
                    font_size: 12sp
                    color: theme.colors.error
                    semantics.live: LiveRegion::polite
                }
            }
        }
    }
}

export component FormsPage {
    state form: Signup = Signup {}
    state phase: Phase = Phase::editing
    state tries = 0

    computed complete: Bool = form.name != "" && form.email != "" && form.password != "" && form.confirm != "" && form.terms
    computed valid: Bool = complete && name_issue(form) == "" && email_issue(form) == "" && password_issue(form) == "" && confirm_issue(form) == ""
    computed sending: Bool = phase == Phase::sending

    // Sending the form takes a moment; the first try fails, so the error
    // path shows too.
    task send(attempt: I64) -> Result<String, String> {
        await time::sleep(600ms)
        if attempt == 1 { return Err("The server is busy. Try again.") }
        Ok("ok")
    }

    action submit() {
        if !valid || sending { return }
        phase = Phase::sending
        tries += 1
        start send(tries) as sending_job {
            policy = [TaskPolicy::keep_latest]
            success (_v) { phase = Phase::done }
            error (why) { phase = Phase::failed(why) }
            cancelled { phase = Phase::editing }
        }
    }

    view {
        Page {
            page: Route::forms
            Sample {
                title: "Sign up"
                caption: "Every check is a pure function of the form, read by a computed value; the button is enabled once the form is complete and valid. Submitting starts a task: the fields disable while it runs, and its result comes back as a state."
                match phase {
                    Phase::done => {
                        Column {
                            width: fill
                            gap: 8dp
                            padding: 16dp
                            corner_radius: 10dp
                            background: #2b8a3e1f
                            semantics.live: LiveRegion::polite
                            Text("Welcome, {form.name}!") { font_size: 17sp; font_weight: FontWeight::semibold }
                            Text("Your account is ready.") { color: theme.colors.muted }
                            Button("Start over") {
                                styles: [Outlined]
                                on click { form = Signup {}; phase = Phase::editing; tries = 0 }
                            }
                        }
                    }
                    _ => {
                        Column {
                            width: fill
                            max_width: 520dp
                            gap: 14dp
                            Labelled {
                                label: "Name"
                                issue: name_issue(form)
                                TextInput {
                                    width: fill
                                    placeholder: "Ada Lovelace"
                                    invalid: name_issue(form) != ""
                                    enabled: !sending
                                    styles: [Field]
                                    semantics.label: "Name"
                                    bind value <=> form.name
                                }
                            }
                            Labelled {
                                label: "Email"
                                issue: email_issue(form)
                                TextInput {
                                    width: fill
                                    input: InputKind::email
                                    placeholder: "ada@example.com"
                                    invalid: email_issue(form) != ""
                                    enabled: !sending
                                    styles: [Field]
                                    semantics.label: "Email"
                                    bind value <=> form.email
                                }
                            }
                            Row {
                                width: fill
                                gap: 12dp
                                Labelled {
                                    label: "Password"
                                    issue: password_issue(form)
                                    TextInput {
                                        width: fill
                                        secure: true
                                        invalid: password_issue(form) != ""
                                        enabled: !sending
                                        styles: [Field]
                                        semantics.label: "Password"
                                        bind value <=> form.password
                                    }
                                }
                                Labelled {
                                    label: "Confirm"
                                    issue: confirm_issue(form)
                                    TextInput {
                                        width: fill
                                        secure: true
                                        invalid: confirm_issue(form) != ""
                                        enabled: !sending
                                        styles: [Field]
                                        semantics.label: "Confirm password"
                                        bind value <=> form.confirm
                                        on submitted { submit() }
                                    }
                                }
                            }
                            Labelled {
                                label: "Plan"
                                SegmentedControl {
                                    width: 300dp
                                    max_width: 100%
                                    enabled: !sending
                                    semantics.label: "Plan"
                                    bind selected <=> form.plan
                                    Text("Free")
                                    Text("Pro")
                                    Text("Team")
                                }
                            }
                            CheckBox("I accept the terms") { enabled: !sending; bind checked <=> form.terms }
                            Wrap {
                                gap: 12dp
                                row_gap: 12dp
                                align: Align::center
                                Button(if sending { "Creating…" } else { "Create account" }) {
                                    styles: [Filled]
                                    enabled: valid && !sending
                                    on click { submit() }
                                }
                                if sending {
                                    Spinner { label: "Creating the account" }
                                }
                                match phase {
                                    Phase::failed(why) => {
                                        Text(why) {
                                            color: theme.colors.error
                                            semantics.live: LiveRegion::assertive
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "complete"; value: if complete { "yes" } else { "no" } }
                    Readout { label: "valid"; value: if valid { "yes" } else { "no" } }
                }
                Note { text: "The first submit fails on purpose, to show the error path; the second succeeds." }
            }
        }
    }
}
