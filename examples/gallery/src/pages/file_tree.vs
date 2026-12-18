// A file tree: a project's files as flat entries nested under their
// folders by key, a folder's entries coming when it first opens, the file
// opened reported.

import gallery::Route
import kit::{FullPage, Sample, Note, Readout}

fn project() -> List<TreeEntry> {
    [
        { key: 1, label: "viso", folder: true },
        { key: 2, label: "src", parent: Some(1), folder: true },
        { key: 3, label: "widgets", parent: Some(2), folder: true },
        { key: 4, label: "button.rs", parent: Some(3) },
        { key: 5, label: "slider.rs", parent: Some(3) },
        { key: 6, label: "toggle.rs", parent: Some(3) },
        { key: 7, label: "lib.rs", parent: Some(2) },
        { key: 8, label: "main.rs", parent: Some(2) },
        { key: 9, label: "assets", parent: Some(1), folder: true },
        { key: 10, label: "icons", parent: Some(9), folder: true },
        { key: 11, label: "logo.svg", parent: Some(10) },
        { key: 12, label: "search.svg", parent: Some(10) },
        { key: 13, label: "fonts", parent: Some(9), folder: true },
        { key: 14, label: "NotoSans-Regular.ttf", parent: Some(13) },
        { key: 15, label: "generated", parent: Some(1), folder: true, loaded: false },
        { key: 16, label: "Cargo.toml", parent: Some(1) },
        { key: 17, label: "README.md", parent: Some(1) },
    ]
}

// What entry `key` shows.
fn label_of(files: List<TreeEntry>, key: I64) -> String {
    for file in files {
        if file.key == key { return file.label }
    }
    ""
}

export component FileTreePage {
    state files: List<TreeEntry> = project()
    state picked: List<I64> = []
    state opened: List<I64> = [1, 2, 3]
    state shown = "nothing yet"
    state several = false

    view {
        FullPage {
            page: file_tree
            Sample {
                title: "A project"
                caption: "FileTree(files) {{ bind selected <=> picked; bind open <=> opened }} nests flat TreeEntry records under their folders by key. Click a folder's arrow or press Right and Left to open and close it; Up and Down move the selection, Home and End go to the ends, typing jumps to a name, and a double click or Enter opens a file. The generated folder has no entries until it first opens, when load asks for its thousand. The rows are virtual, so it scrolls."
                fills: true
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Readout { label: "selected"; value: "{picked.len()}" }
                    Readout { label: "open folders"; value: "{opened.len()}" }
                    Readout { label: "opened"; value: shown }
                    Toggle("Select several") { bind checked <=> several }
                }
                FileTree(files) {
                    width: fill
                    height: fill
                    min_height: 320dp
                    label: "Project"
                    multi: several
                    bind selected <=> picked
                    bind open <=> opened
                    on activated(key) { shown = label_of(files, key) }
                    on load(key) {
                        for i in 0..1000 {
                            files.push({ key: 1000 + i, label: "part_{i}.rs", parent: Some(key) })
                        }
                    }
                }
            }
            Note {
                text: "viso::widgets::file_tree, the standard FileTree widget, built in Rust for the view."
            }
        }
    }
}
