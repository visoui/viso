//! The app's domain: the rules a task keeps, in plain Rust that any crate of
//! the workspace can call and test, and the native library that hands them
//! to the app's views (`import tasks::{clean_title}` in `.vs`).

use viso::native::{NativeLibrary, native};

pub mod tasks;

/// The native libraries this crate gives the views: `tasks`.
pub static NATIVES: &[&NativeLibrary] = &[&TASKS];

static TASKS: NativeLibrary = NativeLibrary {
    path: "tasks",
    version: 1,
    functions: &[
        // A typed title as the list keeps it, `None` for one with no words.
        // Pure: the same text gives the same title everywhere.
        native!(fn "clean_title" |_cx, raw: String| -> Option<String> {
            Ok(tasks::clean_title(&raw))
        })
        .pure(),
    ],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};

#[cfg(test)]
mod tests {
    /// `natives.json` describes `NATIVES`; `BLESS=1 cargo test` writes it
    /// again after a change to the library.
    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }
}
