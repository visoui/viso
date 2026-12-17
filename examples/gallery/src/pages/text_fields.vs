// Text fields: single and multi-line input, secure entry, what a field
// holds, a verification code, its limits and validity, and the number and
// search fields.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Labelled, Field, NumberWell, one_place}

fn languages() -> List<String> {
    ["Rust", "Ruby", "Python", "Pascal", "Prolog", "Perl", "Go", "Haskell", "Kotlin", "Swift", "Scala", "Zig"]
}

export component TextFieldsPage {
    state name = ""
    state submitted_name = ""
    state notes = "Text wraps at the field's width.\nEnter starts a new line; Ctrl or Cmd with Enter submits."
    state password = ""
    state revealed = false
    state code = ""
    state otp = ""
    state otp_wrong = false
    state verified = ""
    state phone = ""
    state email = "someone@"
    state width: F64 = 1.5
    state quantity: F64 = 3.0
    state query = ""
    state searched = ""

    computed email_bad: Bool = email != "" && !(email.contains("@") && email.contains("."))
    computed name_count: I64 = name.len()

    view {
        Page {
            page: text_fields
            Sample {
                title: "Single line"
                caption: "A TextInput binds value both ways and shows placeholder while empty. Enter reports submitted. Editing follows the platform: word moves, undo and redo, double and triple clicks, the input method."
                TextInput {
                    width: fill
                    placeholder: "Your name"
                    styles: [Field]
                    semantics.label: "Your name"
                    bind value <=> name
                    on submitted { submitted_name = name }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "value"; value: if name == "" { "empty" } else { name } }
                    Readout { label: "characters"; value: "{name_count}" }
                    Readout { label: "submitted"; value: if submitted_name == "" { "not yet" } else { submitted_name } }
                }
            }
            Sample {
                title: "Multiple lines"
                caption: "multiline: true wraps the text at the field's width and scrolls inside it to keep the caret in view."
                TextInput {
                    width: fill
                    height: 96dp
                    multiline: true
                    styles: [Field]
                    semantics.label: "Notes"
                    bind value <=> notes
                }
            }
            Sample {
                title: "Secure entry"
                caption: "secure: true draws a dot for each character, offers no copy or cut, keeps no undo history, reads as a secure field and tells the input method to stay out."
                Row {
                    width: fill
                    gap: 10dp
                    align: center
                    TextInput {
                        width: fill
                        placeholder: "Password"
                        secure: !revealed
                        styles: [Field]
                        semantics.label: "Password"
                        bind value <=> password
                    }
                    CheckBox("Show") { bind checked <=> revealed }
                }
                Readout { label: "length"; value: "{password.len()}" }
            }
            Sample {
                title: "What a field holds"
                caption: "input names the kind of text: it picks the soft keyboard and filters what is typed or pasted. max_length counts characters, so a pasted run keeps what fits."
                Wrap {
                    width: fill
                    gap: 12dp
                    row_gap: 12dp
                    Labelled {
                        label: "Code (6 digits)"
                        TextInput {
                            width: 160dp
                            input: digits
                            max_length: 6
                            placeholder: "123456"
                            styles: [Field]
                            semantics.label: "Code"
                            bind value <=> code
                        }
                    }
                    Labelled {
                        label: "Phone"
                        TextInput {
                            width: 200dp
                            input: InputKind::phone
                            placeholder: "+1 (555) 010-0000"
                            styles: [Field]
                            semantics.label: "Phone"
                            bind value <=> phone
                        }
                    }
                }
                Readout { label: "code"; value: if code == "" { "empty" } else { code } }
            }
            Sample {
                title: "Verification code"
                caption: "A CodeField takes a one-time code a cell a character: the system offers a code just received, and a paste takes the code out of a whole message. The last cell submits; a code marked invalid shakes. 246810 is right here; a wrong one clears."
                CodeField {
                    label: "Verification code"
                    invalid: otp_wrong
                    bind value <=> otp
                    on changed(e) { otp_wrong = false }
                    on submitted {
                        if otp == "246810" {
                            verified = otp
                        } else {
                            otp_wrong = true
                            otp = ""
                        }
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "code"; value: if otp == "" { "empty" } else { otp } }
                    Readout { label: "wrong"; value: if otp_wrong { "yes" } else { "no" } }
                    Readout { label: "verified"; value: if verified == "" { "not yet" } else { verified } }
                }
            }
            Sample {
                title: "Validity"
                caption: "invalid: true exposes the field as invalid to assistive technology and turns on when invalid; the error text below is a polite live region, so it is announced as it appears."
                TextInput {
                    width: fill
                    input: InputKind::email
                    placeholder: "name@example.com"
                    invalid: email_bad
                    styles: [Field]
                    semantics.label: "Email"
                    bind value <=> email
                }
                if email_bad {
                    Text("An email address has an @ and a domain.") {
                        font_size: 12sp
                        color: theme.colors.error
                        semantics.live: polite
                    }
                }
            }
            Sample {
                title: "Number field"
                caption: "A NumberField holds a number in bounds. Unfocused, drag across it to scrub (Shift for ten times, Alt for a tenth); focused, Up and Down step, Enter settles the text to the bounds and the precision."
                Row {
                    gap: 16dp
                    Labelled {
                        label: "Width (cm, 0.1 steps)"
                        NumberField {
                            width: 140dp
                            min: Some(0.0)
                            max: Some(10.0)
                            step: 0.1
                            styles: [NumberWell]
                            semantics.label: "Width"
                            bind value <=> width
                        }
                    }
                    Labelled {
                        label: "Quantity (1 to 99)"
                        NumberField {
                            width: 120dp
                            min: Some(1.0)
                            max: Some(99.0)
                            styles: [NumberWell]
                            semantics.label: "Quantity"
                            bind value <=> quantity
                        }
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "width"; value: one_place(width) }
                    Readout { label: "quantity"; value: "{quantity as I64}" }
                }
            }
            Sample {
                title: "Search field"
                caption: "A SearchField has a magnifier, a clear button and suggestions; debounce waits for a pause in typing before reporting the query. Enter or a suggestion reports submitted."
                SearchField {
                    width: 360dp
                    max_width: 100%
                    placeholder: "Search languages"
                    label: "Search languages"
                    debounce: 150ms
                    suggestions: matching(query)
                    bind value <=> query
                    on submitted { searched = query }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "query"; value: if query == "" { "empty" } else { query } }
                    Readout { label: "searched"; value: if searched == "" { "not yet" } else { searched } }
                }
            }
        }
    }
}

// The languages starting with what was typed, whatever its case.
fn matching(query: String) -> List<String> {
    let q = query.trim().to_lowercase()
    let mut out: List<String> = []
    if q.is_empty() { return out }
    for name in languages() {
        if name.to_lowercase().starts_with(q) { out.push(name) }
    }
    out
}
