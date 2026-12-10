//! The DSL macros report diagnostics where the author wrote the error: `ui!` and
//! `component!` at the offending token of the macro body, `view!` at its path
//! literal with the `.vs` file's line and column.
//!
//! Run with `TRYBUILD=overwrite` to regenerate the expected `.stderr` files.

/// The cases whose message names a file by its absolute path (and, reading a
/// missing one, the OS's words for it). Windows writes that path canonical,
/// `\\?\` and backslashes, which trybuild does not normalize to `$DIR/`.
const ABSOLUTE_PATH_CASES: [&str; 4] = [
    "view_catalog_error.rs",
    "view_duplicate_state.rs",
    "view_input_missing.rs",
    "view_missing_file.rs",
];

#[test]
fn dsl_diagnostics_point_at_the_source() {
    let cases = trybuild::TestCases::new();
    if cfg!(windows) {
        let mut files: Vec<_> = std::fs::read_dir("tests/compile_fail")
            .expect("the compile-fail cases")
            .map(|entry| entry.expect("a case").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .filter(|path| !ABSOLUTE_PATH_CASES.iter().any(|case| path.ends_with(case)))
            .collect();
        files.sort();
        for file in files {
            cases.compile_fail(file);
        }
    } else {
        cases.compile_fail("tests/compile_fail/*.rs");
    }
}
