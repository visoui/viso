// Drag and drop: sources that carry a kind of data, targets that take some
// kinds, a preview that follows the pointer, and drops from other apps.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Outlined, tint}

// A fruit to drag, with its preview.
component Fruit {
    input name: String
    input hue: I64

    view {
        Row {
            gap: 8dp
            align: Align::center
            padding: EdgeInsets { start: 12dp, end: 14dp, top: 8dp, bottom: 8dp }
            corner_radius: 20dp
            background: theme.colors.background
            border: Border { width: 1dp, color: theme.colors.outline }
            focusable: true
            cursor: Cursor::grab
            semantics.role: Role::button
            semantics.label: name
            drag: Option::Some(name)
            drag_kind: "fruit"
            styles: [Lifted]
            Stack { width: 12dp; height: 12dp; corner_radius: 6dp; background: tint(hue) }
            Text(name) { font_size: 14sp }
            DragPreview {
                Row {
                    gap: 8dp
                    align: Align::center
                    padding: EdgeInsets { start: 12dp, end: 14dp, top: 8dp, bottom: 8dp }
                    corner_radius: 20dp
                    background: tint(hue)
                    shadow: Shadow { y: 6dp, blur: 16dp, color: #00000040 }
                    Text(name) { font_size: 14sp; color: #ffffff; font_weight: FontWeight::semibold }
                }
            }
        }
    }
}

// A basket that takes fruit.
component Basket {
    input label: String
    input items: List<String>
    event dropped(name: String)

    view {
        Column {
            width: fill
            min_height: 140dp
            gap: 6dp
            padding: 12dp
            corner_radius: 12dp
            background: theme.colors.background
            border: Border { width: 2dp, color: theme.colors.outline }
            semantics.label: label
            drop_accepts: ["fruit"]
            drop_operation: DropOperation::copy
            styles: [Target]
            on drop(e) { emit dropped(e.text) }
            Text(label) { font_weight: FontWeight::semibold }
            if items.is_empty() {
                Text("Drop fruit here") { font_size: 12sp; color: theme.colors.muted }
            }
            for item in items key item {
                Text("• " + item) { font_size: 13sp }
            }
        }
    }
}

export component DragDropPage {
    state left: List<String> = []
    state right: List<String> = []
    state outside = ""
    state outside_kind = "nothing yet"

    view {
        Page {
            page: Route::drag_drop
            Sample {
                title: "Between baskets"
                caption: "drag makes a node a source of a kind of data; drop_accepts makes one a target for those kinds. A DragPreview child follows the pointer, and the target under it is drop_over. Keyboard: Space on a fruit lifts it to the first basket, Tab moves between baskets, Space drops."
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    Fruit { name: "Apple"; hue: 4 }
                    Fruit { name: "Pear"; hue: 2 }
                    Fruit { name: "Plum"; hue: 1 }
                    Fruit { name: "Orange"; hue: 3 }
                    Fruit { name: "Blueberry"; hue: 0 }
                }
                Row {
                    width: fill
                    gap: 12dp
                    Basket {
                        label: "Basket A"
                        items: left
                        on dropped(e) { if !left.contains(e.name) { left.push(e.name) } }
                    }
                    Basket {
                        label: "Basket B"
                        items: right
                        on dropped(e) { if !right.contains(e.name) { right.push(e.name) } }
                    }
                }
                Button("Empty the baskets") { styles: [Outlined]; on click { left = []; right = [] } }
            }
            Sample {
                title: "From other apps"
                caption: "A window takes files, links and text dragged in from other apps: they arrive as the kinds files, uri and text. Drag a file from the Finder or text from a browser onto the box."
                Column {
                    width: fill
                    height: 120dp
                    gap: 6dp
                    padding: 14dp
                    corner_radius: 12dp
                    align: Align::center
                    justify: Justify::center
                    background: theme.colors.background
                    border: Border { width: 2dp, color: theme.colors.outline }
                    semantics.label: "Drop anything"
                    drop_accepts: ["files", "uri", "text"]
                    drop_operation: DropOperation::copy
                    styles: [Target]
                    on drop(e) {
                        outside_kind = match e.kind {
                            0 => "files"
                            1 => "a link"
                            _ => "text"
                        }
                        outside = match e.files.first() {
                            Option::Some(path) => path
                            Option::None => e.text
                        }
                    }
                    Text("Drop a file, a link or text") { font_weight: FontWeight::semibold }
                    Text(outside) { width: fill; font_size: 12sp; color: theme.colors.muted; align: TextAlign::center; max_lines: Option::Some(2); overflow: TextOverflow::ellipsis }
                }
                Readout { label: "last drop"; value: outside_kind }
            }
        }
    }
}

// A source that dims while it is lifted.
style Lifted for Row {
    when hover {
        border: Border { width: 1dp, color: theme.colors.primary }
    }
    when dragging {
        opacity: 0.4
    }
}

// A target ringed while a drag it takes is over it.
style Target for Column {
    when drop_over {
        border: Border { width: 2dp, color: theme.colors.primary }
        background: #3b6cf014
    }
}
