// Gestures: taps, presses, drags, swipes and pinches as a node receives
// them, a row that swipes open on its actions, and rows reordered by a
// handle.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Outlined, tint}

fn direction(d: SwipeDirection) -> String {
    match d {
        SwipeDirection::left => "left"
        SwipeDirection::right => "right"
        SwipeDirection::up => "up"
        SwipeDirection::down => "down"
    }
}

// A message in the swipe list.
@derive(Eq)
record Mail {
    from: String
    initial: String
    subject: String
}

fn inbox() -> List<Mail> {
    [
        Mail { from: "Ada", initial: "A", subject: "Lunch on Friday?" },
        Mail { from: "Grace", initial: "G", subject: "The compiler builds again" },
        Mail { from: "Alan", initial: "A", subject: "A question about machines" },
        Mail { from: "Edsger", initial: "E", subject: "On the cruelty of goto" },
    ]
}

export component GesturesPage {
    state last = "none"
    state presses = 0
    state at: Offset = Offset { x: 0dp, y: 0dp }
    state drags = 0
    state dragging = false
    state swiped = "none"
    state zoom: F32 = 1.0
    state zoom_from: F32 = 1.0
    state turn: Angle = 0deg
    state turn_from: Angle = 0deg
    state mails: List<Mail> = inbox()
    state archived = 0
    state chores: List<String> = ["Water the plants", "Buy milk", "Call the bank", "Book the dentist", "Fix the bike"]
    state moves = 0

    view {
        Page {
            page: Route::gestures
            Sample {
                title: "Tap, double tap, long press"
                caption: "Recognizers compete for a pointer, the winner takes it: a long press cancels the click it would have been, a second press soon after the first makes a double tap. click is also Enter or Space on the focused pad."
                Row {
                    width: fill
                    gap: 14dp
                    align: Align::center
                    Stack {
                        width: 220dp
                        height: 120dp
                        corner_radius: 14dp
                        background: Fill::linear { angle: 135deg, colors: [#3b6cf0, #7048e8] }
                        content_align: Alignment2D::center
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: "Gesture pad"
                        on click { last = "click"; presses += 1 }
                        on double_tap { last = "double tap"; presses += 1 }
                        on long_press { last = "long press"; presses += 1 }
                        Text("Tap, double tap or hold") { color: #ffffff; font_size: 13sp; font_weight: FontWeight::semibold }
                    }
                    Column {
                        gap: 8dp
                        Readout { label: "last"; value: last }
                        Readout { label: "count"; value: "{presses}" }
                    }
                }
            }
            Sample {
                title: "Drag"
                caption: "drag_start, drag_move and drag_end report where the pointer is, how far it moved since the last sample and since the press. The puck follows by translate, which moves only its transform; click it to send it home."
                Row {
                    width: fill
                    gap: 14dp
                    align: Align::center
                    Stack {
                        width: fill
                        height: 160dp
                        corner_radius: 12dp
                        background: theme.colors.background
                        border: Border { width: 1dp, color: theme.colors.outline }
                        content_align: Alignment2D::center
                        clip: true
                        Stack {
                            width: 56dp
                            height: 56dp
                            corner_radius: 28dp
                            background: #0ca678
                            shadow: Shadow { y: 3dp, blur: 10dp, color: #00000033 }
                            translate: at
                            content_align: Alignment2D::center
                            focusable: true
                            cursor: Cursor::grab
                            semantics.role: Role::button
                            semantics.label: "Puck"
                            on drag_start { dragging = true; drags += 1 }
                            on drag_move(e) { at = Offset { x: at.x + e.delta.x, y: at.y + e.delta.y } }
                            on drag_end { dragging = false }
                            on click { at = Offset { x: 0dp, y: 0dp } }
                            Text("drag") { color: #ffffff; font_size: 12sp; font_weight: FontWeight::bold }
                        }
                    }
                    Column {
                        gap: 8dp
                        Readout { label: "dragging"; value: "{dragging}" }
                        Readout { label: "drags"; value: "{drags}" }
                    }
                }
            }
            Sample {
                title: "Swipe, pinch and rotate"
                caption: "A fast drag that ends at 400dp/s or more is also a swipe. Two fingers, a trackpad's pinch and rotation, or Control with the wheel make pinch_start, pinch_move and pinch_end with the scale and rotation since the fingers came down."
                Row {
                    width: fill
                    gap: 14dp
                    align: Align::center
                    Stack {
                        width: fill
                        height: 140dp
                        corner_radius: 12dp
                        background: #f08c001f
                        content_align: Alignment2D::center
                        focusable: true
                        semantics.role: Role::button
                        semantics.label: "Swipe area"
                        on swipe(e) { swiped = direction(e.direction) }
                        on click { swiped = "none" }
                        Column {
                            gap: 4dp
                            align: Align::center
                            Text("Swipe here") { font_weight: FontWeight::semibold }
                            Text("last: {swiped}") { font_size: 12sp; color: theme.colors.muted }
                        }
                    }
                    Stack {
                        width: fill
                        height: 140dp
                        corner_radius: 12dp
                        background: theme.colors.background
                        content_align: Alignment2D::center
                        clip: true
                        focusable: true
                        semantics.role: Role::button
                        semantics.label: "Pinch area"
                        on pinch_start { zoom_from = zoom; turn_from = turn }
                        on pinch_move(e) { zoom = zoom_from * e.scale; turn = turn_from + e.rotation }
                        on click { zoom = 1.0; turn = 0deg }
                        Stack {
                            width: 64dp
                            height: 64dp
                            corner_radius: 12dp
                            background: #e64980
                            scale: zoom
                            rotation: turn
                            content_align: Alignment2D::center
                            Text("pinch") { color: #ffffff; font_size: 12sp; font_weight: FontWeight::bold }
                        }
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "scale"; value: "{zoom}" }
                    Readout { label: "rotation"; value: "{turn}" }
                }
            }
            Sample {
                title: "Swipe rows"
                caption: "A SwipeRow's content slides aside on a horizontal drag to show the SwipeActions of that edge; past half the actions' width it stays open. Swiping a row fully across archives it. Only one row is open at a time, and a vertical drag still scrolls."
                Column {
                    width: fill
                    corner_radius: 12dp
                    background: theme.colors.background
                    clip: true
                    for mail in mails key mail.subject {
                        SwipeRow {
                            width: fill
                            full_swipe: FullSwipe::trailing
                            on full_swiped { mails.retain(|m| m != mail); archived += 1 }
                            Row {
                                width: fill
                                gap: 12dp
                                align: Align::center
                                padding: EdgeInsets { start: 14dp, end: 14dp, top: 10dp, bottom: 10dp }
                                background: theme.colors.background
                                Stack {
                                    width: 34dp
                                    height: 34dp
                                    corner_radius: 17dp
                                    background: tint(mail.from.len())
                                    content_align: Alignment2D::center
                                    Text(mail.initial) { font_size: 14sp; color: #ffffff; font_weight: FontWeight::bold }
                                }
                                Column {
                                    width: fill
                                    gap: 2dp
                                    Text(mail.from) { font_weight: FontWeight::semibold; font_size: 14sp }
                                    Text(mail.subject) { color: theme.colors.muted; font_size: 13sp }
                                }
                            }
                            SwipeActions {
                                edge: SwipeEdge::leading
                                Button("Pin") { width: 76dp; height: fill; background: #f08c00; color: #ffffff }
                            }
                            SwipeActions {
                                edge: SwipeEdge::trailing
                                Button("Archive") {
                                    width: 86dp
                                    height: fill
                                    background: #3b6cf0
                                    color: #ffffff
                                    on click { mails.retain(|m| m != mail); archived += 1 }
                                }
                            }
                        }
                    }
                    if mails.is_empty() {
                        Column {
                            width: fill
                            padding: 16dp
                            Text("Inbox zero.") { color: theme.colors.muted }
                        }
                    }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    align: Align::center
                    Readout { label: "archived"; value: "{archived}" }
                    Button("Restore") { styles: [Outlined]; on click { mails = inbox(); archived = 0 } }
                }
            }
            Sample {
                title: "Reorder"
                caption: "A column that handles reordered is a reorderable list: drag a row's ReorderHandle and the others make way. On release the handler moves the data. Focused, Space lifts a row, the arrow keys move it, Space puts it down."
                Column {
                    width: fill
                    corner_radius: 12dp
                    background: theme.colors.background
                    on reordered(e) {
                        let chore = chores.remove(e.from as I64)
                        chores.insert(e.to as I64, chore)
                        moves += 1
                    }
                    for chore in chores key chore {
                        Row {
                            width: fill
                            gap: 10dp
                            align: Align::center
                            padding: EdgeInsets { start: 14dp, end: 6dp, top: 4dp, bottom: 4dp }
                            background: theme.colors.background
                            Text(chore) { width: fill }
                            ReorderHandle {
                                width: 40dp
                                height: 40dp
                                content_align: Alignment2D::center
                                semantics.label: "Move " + chore
                                Svg(asset("icons/grip.svg")) { width: 18dp; height: 18dp; tint: Option::Some(theme.colors.muted) }
                            }
                        }
                    }
                }
                Readout { label: "moves"; value: "{moves}" }
            }
        }
    }
}
