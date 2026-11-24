//! The design documents some tests check the language against. They live
//! beside the workspace but are not part of the repository, so a checkout
//! without them skips those tests.

#![allow(dead_code)]

use std::path::Path;
use std::sync::Mutex;

/// The DSL documents, the specification first.
pub const DSL: [&str; 5] = [
    "Viso_DSL_1.0.md",
    "Viso_DSL_UI.md",
    "Viso_DSL_Game.md",
    "Viso_DSL_Implementation.md",
    "Viso_DSL_Rationale.md",
];

/// Each of the DSL documents with its text, or `None` when any is missing.
pub fn dsl() -> Option<Vec<(&'static str, &'static str)>> {
    DSL.iter().map(|&name| Some((name, read(name)?))).collect()
}

/// The text of the workspace-root document `name`, read once per test
/// binary, or `None` (noted on stderr) when this checkout has no copy.
pub fn read(name: &str) -> Option<&'static str> {
    static READ: Mutex<Vec<(String, Option<&'static str>)>> = Mutex::new(Vec::new());
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, text)) = read.iter().find(|(n, _)| n == name) {
        return text;
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => Some(&*text.leak()),
        Err(_) => {
            eprintln!("skipped: {name} is not in this checkout");
            None
        }
    };
    read.push((name.to_owned(), text));
    text
}
