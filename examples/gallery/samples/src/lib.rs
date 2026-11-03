//! The gallery's Rust widgets: samples of the controls a `.vs` view cannot
//! name yet, each a small widget the pages name.

use viso::native::{NativeLibrary, WidgetImpl};

/// The package's native libraries: the samples' schema.
pub static NATIVES: &[&NativeLibrary] = &[&SAMPLES];

/// The package's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[];

static SAMPLES: NativeLibrary = NativeLibrary {
    path: "samples",
    version: 1,
    functions: &[],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[],
};

#[cfg(test)]
mod tests {
    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(super::NATIVES, super::WIDGETS);
    }
}
