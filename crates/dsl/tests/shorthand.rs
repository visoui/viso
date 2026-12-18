//! Values shortened by their expected type (U1.3): wherever typing expects
//! an enum (or its `Option`), a bare variant name stands for the qualified
//! one, and a name that is also a value is `E2002`; where it expects a
//! record, a literal may leave out the record's name.

mod support;

use support::{Rt, origin};
use viso_dsl::Severity;
use viso_dsl::frontend::compile_file;

/// The error and warning codes compiling `source` reports.
fn codes(source: &str) -> Vec<&'static str> {
    compile_file(source, &origin())
        .diagnostics
        .iter()
        .filter(|d| d.severity != Severity::Note)
        .map(|d| d.code)
        .collect()
}

/// What compiling `source` reports, each with the text it points at.
fn reported(source: &str) -> Vec<String> {
    compile_file(source, &origin())
        .diagnostics
        .iter()
        .filter(|d| d.severity != Severity::Note)
        .map(|d| {
            let (start, end) = (d.primary.start().to_usize(), d.primary.end().to_usize());
            format!("{} `{}`: {}", d.code, &source[start..end], d.message)
        })
        .collect()
}

/// `source` with the edits of `fix` made.
fn apply(source: &str, fix: &viso_dsl::diag::Fix) -> String {
    let mut edits = fix.edits.clone();
    edits.sort_by_key(|e| std::cmp::Reverse(e.range.start()));
    let mut out = source.to_owned();
    for edit in edits {
        let (start, end) = (
            edit.range.start().to_u32() as usize,
            edit.range.end().to_u32() as usize,
        );
        out.replace_range(start..end, &edit.replacement);
    }
    out
}

fn view(items: &str) -> String {
    format!(
        "export component C {{\n    state n = 1\n    view {{\n        Column {{\n{items}\n        }}\n    }}\n}}\n"
    )
}

/// An imported module names no value, so a bare variant spelled like it
/// is still the expected enum's.
#[test]
fn an_imported_module_leaves_a_variant_of_its_name_to_the_expected_enum() {
    let source = "import viso::dialog\n\
        export component C {\n\
            task tell() -> Bool { await dialog::alert({ title: \"Saved\" }); true }\n\
            view { Column { semantics.role: dialog; Button(\"Save\") { on click { start tell() } } } }\n\
        }\n";
    assert_eq!(reported(source), Vec::<String>::new());
}

#[test]
fn a_bare_variant_stands_for_the_expected_enums() {
    for items in [
        "Row { align: center; justify: end }",
        "Row { justify: if n > 0 { end } else { start } }",
        "Row { justify: match n { 0 => start, _ => center } }",
        "Text(\"a\") { font_weight: semibold; align: center; overflow: ellipsis }",
        "Text(\"a\") { width: fill; height: fit }",
        "Text(\"a\") { width: fill { weight: 2.0 } }",
        "Text(\"a\") { semantics.role: heading; semantics.live: polite }",
        "Text(\"a\") { width: if n > 0 { fill } else { fit } }",
        "Row { align: Align::center; width: Sizing::fill {} }",
    ] {
        assert_eq!(codes(&view(items)), Vec::<&str>::new(), "{items}");
    }
}

#[test]
fn a_record_field_takes_the_shorthand_too() {
    let source = r#"
enum Tone { calm; loud }
record Look { tone: Tone = Tone::calm; size: I64 = 1 }
export component C {
    state look = Look { tone: loud }
    view { Column { Text(if look.tone == Tone::loud { "!" } else { "." }) } }
}
"#;
    assert_eq!(codes(source), Vec::<&str>::new());
}

#[test]
fn a_style_and_a_component_input_take_the_shorthand() {
    let source = r#"
enum Tone { calm; loud }
component Badge {
    input tone: Tone = Tone::calm
    view { Text(if tone == Tone::loud { "!" } else { "." }) }
}
style Centered for Row {
    align: center
    justify: start
    when hover { justify: end }
}
export component C {
    view { Row { styles: [Centered]; Badge { tone: loud } } }
}
"#;
    assert_eq!(codes(source), Vec::<&str>::new());
}

#[test]
fn shorthand_needs_an_expected_enum() {
    // A `let` and a computed initializer without a type expect nothing.
    let source = "enum Tone { calm; loud }\nexport component C {\n    computed a = [loud]\n    view { Column {} }\n}\n";
    assert_eq!(codes(source), ["E2001"]);
    let source = "enum Tone { calm; loud }\nfn f() -> I64 { let t = loud; 1 }\nexport component C {\n    view { Column {} }\n}\n";
    assert_eq!(codes(source), ["E2001"]);
    // Parentheses read the value.
    assert_eq!(codes(&view("Row { align: (center) }")), ["E2001"]);
}

#[test]
fn an_unknown_name_suggests_the_variants() {
    let compiled = compile_file(&view("Row { align: cnter }"), &origin());
    let errors: Vec<_> = compiled.errors().collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E2001");
    assert!(
        errors[0].fixes.iter().any(|f| f.title.contains("center")),
        "{:?}",
        errors[0].fixes
    );
    // A name of another enum's variant is no variant here.
    assert_eq!(codes(&view("Row { align: semibold }")), ["E2001"]);
}

#[test]
fn an_unknown_record_head_suggests_the_nearest_names() {
    let mut reported = reported(&view(
        "Row {\n width: fil { weight: 2.0 }\n border: Bordr { width: 1dp }\n \
         height: Sizng::fill { weight: 1.0 }\n }",
    ));
    reported.sort();
    assert_eq!(
        reported,
        [
            "E2001 `Bordr`: type does not exist: `Bordr`",
            "E2001 `Sizng`: type does not exist: `Sizng`",
            "E2001 `fil`: no value or `Sizing` variant named `fil`",
        ]
    );
}

#[test]
fn a_bare_record_variant_stands_for_an_item_of_the_list_expected() {
    // `background` takes a list of fills, one standing for the list of it.
    let source = view(
        "Row { background: linear { angle: 90deg, colors: [#000000, #ffffff] } }\n\
         Row { background: [radial { colors: [#000000, #ffffff] }, color(#ff0000)] }",
    );
    let mut rt = Rt::mount(&source);
    assert_eq!(rt.fault(), None);
    rt.relayout();
}

#[test]
fn the_records_a_widgets_list_holds_leave_out_their_names() {
    let source = view(
        "DataGrid([[\"a\"]]) { columns: [{ title: \"A\", width: 90dp, align: end }] }\n\
         FileTree([{ key: 1, label: \"src\", folder: true }])\n\
         Timeline { events: [{ title: \"Shipped\" }] }\n\
         Toolbar { tools: [{ label: \"Cut\" }] }",
    );
    assert_eq!(codes(&source), Vec::<&str>::new());
    let wrong = view("DataGrid([[\"a\"]]) { columns: [{ title: 1 }] }");
    assert_eq!(codes(&wrong), ["E2103"], "a field is checked as declared");
}

#[test]
fn a_comparison_names_a_variant_or_compares_values_that_agree() {
    let source = "enum Tray { closed; emoji }\nfn emoji() -> List<String> { [] }\n\
                  fn f(t: Tray) -> Bool { t == emoji }\nfn g(t: Tray) -> Bool { t != \"a\" }\n\
                  fn h(t: Tray) -> Bool { t == closed }\n\
                  export component C { view { Column {} } }\n";
    let reported = reported(source);
    assert_eq!(
        reported,
        [
            "E2002 `emoji`: `emoji` is both a value in scope and a variant of `Tray`",
            "E2103 `emoji`: type mismatch: expected `Tray`, found `Fn() -> List<String>`",
            "E2103 `t != \"a\"`: `Tray` and `String` cannot be compared",
        ]
    );
}

#[test]
fn a_value_named_like_a_variant_is_ambiguous() {
    let source = view("Row { align: center }").replace("state n = 1", "state center = 1");
    let compiled = compile_file(&source, &origin());
    let diagnostic = compiled
        .diagnostics
        .iter()
        .find(|d| d.code == "E2002")
        .expect("E2002");
    assert_eq!(diagnostic.fixes.len(), 2);
    let variant = apply(&source, &diagnostic.fixes[0]);
    assert!(variant.contains("align: Align::center"), "{variant}");
    assert_eq!(codes(&variant), Vec::<&str>::new());
    let value = apply(&source, &diagnostic.fixes[1]);
    assert!(value.contains("align: (center)"), "{value}");
    assert_eq!(codes(&value), ["E2103"], "an `Int` is no `Align`");
}

const STYLED: &str = r#"
export component Styled {
    state heavy = false
    view {
        Column {
            Text { width: 20dp; height: 20dp; on click { heavy = !heavy } }
            Text("Title") {
                font_weight: if heavy { bold } else { regular }
                align: center
            }
            Row {
                width: fill
                justify: if heavy { end } else { start }
                Text { width: 10dp; height: 10dp }
            }
        }
    }
}
"#;

#[test]
fn shorthand_runs_as_the_qualified_variant() {
    let qualified = STYLED
        .replace("{ bold }", "{ FontWeight::bold }")
        .replace("{ regular }", "{ FontWeight::regular }")
        .replace("align: center", "align: TextAlign::center")
        .replace("width: fill", "width: Sizing::fill")
        .replace("{ end }", "{ Justify::end }")
        .replace("{ start }", "{ Justify::start }");
    let place = |source: &str, packaged: bool| {
        let mut rt = if packaged {
            Rt::packaged(source)
        } else {
            Rt::mount(source)
        };
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let before: Vec<_> = rt
            .descendants()
            .iter()
            .map(|n| rt.store.bounds(*n))
            .collect();
        rt.click(0);
        rt.relayout();
        let after: Vec<_> = rt
            .descendants()
            .iter()
            .map(|n| rt.store.bounds(*n))
            .collect();
        (before, after)
    };
    for packaged in [false, true] {
        let (short, long) = (place(STYLED, packaged), place(&qualified, packaged));
        assert_eq!(short, long);
        assert_ne!(short.0, short.1, "the justify flips");
    }
}

#[test]
fn a_bare_variant_carrying_values_stands_for_the_expected_enums() {
    for items in [
        "Row { corner_shape: superellipse(3.0) }",
        "Row { corner_shape: if n > 0 { superellipse(-0.5) } else { smooth } }",
        "Row { transition.opacity: Transition { duration: 100ms, easing: spring_response(0.3, 0.2) } }",
        "Row { corner_shape: CornerShape::superellipse(2.0) }",
    ] {
        assert_eq!(codes(&view(items)), Vec::<&str>::new(), "{items}");
    }
    // Its values are checked against the variant's.
    assert_eq!(
        codes(&view("Row { corner_shape: superellipse(\"round\") }")),
        ["E2103"]
    );
    // A variant without values takes none.
    assert_eq!(codes(&view("Row { corner_shape: smooth(1.0) }")), ["E2103"]);
    // Parentheses read the value, which nothing declares.
    assert_eq!(
        codes(&view("Row { corner_shape: (superellipse(3.0)) }")),
        ["E2001"]
    );
}

#[test]
fn an_unknown_callee_suggests_the_variants() {
    let compiled = compile_file(&view("Row { corner_shape: superelipse(3.0) }"), &origin());
    let errors: Vec<_> = compiled.errors().collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E2001");
    assert!(
        errors[0]
            .fixes
            .iter()
            .any(|f| f.title.contains("superellipse")),
        "{:?}",
        errors[0].fixes
    );
    // With no enum expected, a call of nothing is unresolved as ever.
    assert_eq!(codes(&view("Row { opacity: fade(0.5) }")), ["E2001"]);
}

#[test]
fn a_function_named_like_a_variant_carrying_values_is_ambiguous() {
    let source = format!(
        "fn superellipse(k: F32) -> CornerShape {{ CornerShape::round }}\n{}",
        view("Row { corner_shape: superellipse(3.0) }")
    );
    let compiled = compile_file(&source, &origin());
    let diagnostic = compiled
        .diagnostics
        .iter()
        .find(|d| d.code == "E2002")
        .expect("E2002");
    let variant = apply(&source, &diagnostic.fixes[0]);
    assert!(
        variant.contains("corner_shape: CornerShape::superellipse(3.0)"),
        "{variant}"
    );
    assert_eq!(codes(&variant), Vec::<&str>::new());
    let value = apply(&source, &diagnostic.fixes[1]);
    assert!(
        value.contains("corner_shape: (superellipse(3.0))"),
        "{value}"
    );
    assert_eq!(codes(&value), Vec::<&str>::new());
}

const SHAPED: &str = r#"
export component Shaped {
    state flat = false
    view {
        Column {
            Text { width: 20dp; height: 20dp; on click { flat = !flat } }
            Row {
                width: 40dp
                height: 40dp
                corner_radius: 8dp
                corner_shape: if flat { superellipse(3.0) } else { superellipse(-1.0) }
                background: #ffffff
            }
        }
    }
}
"#;

#[test]
fn a_bare_variant_carrying_values_runs_as_the_qualified_one() {
    for packaged in [false, true] {
        let mut rt = if packaged {
            Rt::packaged(SHAPED)
        } else {
            Rt::mount(SHAPED)
        };
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let row = rt.children(rt.root.expect("mounted"))[1];
        assert_eq!(rt.store.corner_shape(row).k(), -1.0);
        rt.click(0);
        rt.relayout();
        assert_eq!(rt.store.corner_shape(row).k(), 3.0);
    }
}

#[test]
fn a_bare_variant_stands_wherever_typing_knows_the_enum() {
    let source = r#"
enum Tone { calm; loud }
fn level(t: Tone) -> I64 { match t { Tone::calm => 0, Tone::loud => 1 } }
fn pick(n: I64) -> Tone {
    if n > 1 { return loud }
    if n > 0 { calm } else { loud }
}
export component C {
    state tone: Tone = calm
    state tones: List<Tone> = [calm, loud]
    computed loudness: I64 = level(loud)
    computed hushed: Bool = tone == calm || loud != tone
    action hush() {
        let t: Tone = loud
        tone = t
        tone = calm
    }
    view {
        Grid {
            columns: [fixed(160dp), fr(1.0)]
            rows: [auto, fixed(36dp)]
            Text("{loudness}")
        }
    }
}
"#;
    assert_eq!(reported(source), Vec::<String>::new());
}

const GRID: &str = r#"
enum Tone { calm; loud }
fn width_of(t: Tone) -> Dp { if t == loud { 60dp } else { 20dp } }
export component Tracks {
    state tone: Tone = calm
    view {
        Column {
            Text { width: 20dp; height: 20dp; on click { tone = if tone == calm { loud } else { calm } } }
            Grid {
                width: 400dp
                columns: [fixed(160dp), fr(1.0), fit_content(80dp)]
                rows: [fixed(36dp), auto]
                Text { width: width_of(tone); height: 10dp }
                Text { width: 10dp; height: 10dp; grid.row: Some(1); grid.column: None }
                Text { width: 10dp; height: 10dp; max_width: None }
            }
        }
    }
}
"#;

#[test]
fn bare_variants_in_lists_and_comparisons_run_as_the_qualified_ones() {
    let qualified = GRID
        .replace("t == loud", "t == Tone::loud")
        .replace("state tone: Tone = calm", "state tone: Tone = Tone::calm")
        .replace(
            "if tone == calm { loud } else { calm }",
            "if tone == Tone::calm { Tone::loud } else { Tone::calm }",
        )
        .replace(
            "[fixed(160dp), fr(1.0), fit_content(80dp)]",
            "[Track::fixed(160dp), Track::fr(1.0), Track::fit_content(80dp)]",
        )
        .replace("[fixed(36dp), auto]", "[Track::fixed(36dp), Track::auto]")
        .replace("Some(1)", "Option::Some(1)")
        .replace(": None", ": Option::None");
    let typing: Vec<_> = reported(GRID)
        .into_iter()
        .filter(|d| d.starts_with("E2"))
        .collect();
    assert_eq!(typing, Vec::<String>::new());
    let place = |source: &str, packaged: bool| {
        let mut rt = if packaged {
            Rt::packaged(source)
        } else {
            Rt::mount(source)
        };
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let bounds = |rt: &Rt| -> Vec<_> {
            rt.descendants()
                .iter()
                .map(|n| rt.store.bounds(*n))
                .collect()
        };
        let before = bounds(&rt);
        rt.click(0);
        rt.relayout();
        (before, bounds(&rt))
    };
    for packaged in [false, true] {
        let (short, long) = (place(GRID, packaged), place(&qualified, packaged));
        assert_eq!(short, long);
        assert_ne!(short.0, short.1, "the first cell widens");
    }
}

#[test]
fn a_value_named_like_a_variant_is_ambiguous_as_an_argument_too() {
    let source = r#"
enum Tone { calm; loud }
fn level(t: Tone) -> I64 { 1 }
fn twice(loud: Tone) -> I64 { level(loud) }
export component C { view { Column {} } }
"#;
    assert_eq!(codes(source), ["E2002"]);
}

#[test]
fn a_record_without_its_type_name_is_the_expected_record() {
    for items in [
        "Row { border: { width: 1dp, color: #000000 } }",
        "Row { shadow: { y: 6dp, blur: 16dp, color: #00000038 } }",
        "Row { shadow: [{ y: 6dp, blur: 16dp, color: #00000038 }, { y: 1dp, color: #ffffff40, inset: true }] }",
        "Row { padding: { start: 16dp, top: 4dp } }",
        "Row { corner_radius: { top_start: 12dp } }",
        "Row { backdrop: { blur: 24dp } }",
        "Row { transition.opacity: { duration: 200ms, easing: spring_response(0.3, 0.2) } }",
        "Row { border: if n > 0 { { width: 2dp, color: #000000 } } else { { width: 1dp, color: #ffffff } } }",
        "Row { border: match n { 0 => { width: 2dp, color: #000000 }, _ => { width: 1dp, color: #ffffff } } }",
        "Row {\n border: {\n width: 1dp\n color: #000000\n }\n }",
    ] {
        assert_eq!(reported(&view(items)), Vec::<String>::new(), "{items}");
    }
    let source = r#"
enum Tone { calm; loud }
record Look { size: I64 = 1; tone: Tone = Tone::calm }
record Card { look: Look = Look {}; title: String = "" }
fn size_of(look: Look) -> I64 { look.size }
fn plain() -> Look { { tone: loud } }
export component C {
    state look: Look = { size: 2 }
    state looks: List<Look> = [{ size: 3 }, { tone: loud }]
    state card: Card = { look: { size: 4 }, title: "a" }
    computed big: I64 = size_of({ size: 5, ..look })
    action grow() {
        look = { size: look.size + 1, ..look }
        let quiet: Look = { tone: calm }
        card = { look: quiet, ..card }
    }
    view { Column { Text("{big}") } }
}
"#;
    assert_eq!(reported(source), Vec::<String>::new());
}

#[test]
fn a_record_without_its_type_name_needs_a_record_expected() {
    let source = "record Look { size: I64 = 1 }\nfn f() -> I64 { let a = { size: 1 }; 1 }\nexport component C {\n    view { Column {} }\n}\n";
    assert_eq!(codes(source), ["E2103"]);
    // An enum names the variant it builds.
    assert_eq!(codes(&view("Row { width: { weight: 2.0 } }")), ["E2103"]);
    assert_eq!(codes(&view("Row { opacity: { a: 1 } }")), ["E2103"]);
    // An unknown field and a missing one are the record's.
    assert_eq!(
        codes(&view("Row { shadow: { wide: 1dp } }")),
        ["E2001", "E2103"]
    );
}

const LOOKS: &str = r#"
record Look { size: I64 = 1; step: I64 = 1 }
export component Looks {
    state look: Look = { size: 2 }
    state looks: List<Look> = [{ size: 3 }, { step: 4 }]
    view {
        Column {
            Text { width: 20dp; height: 20dp; on click { look = { size: look.size + looks[1].step, ..look } } }
            Row {
                width: fill
                justify: if look.size > 2 { end } else { start }
                Text { width: 10dp; height: 10dp }
            }
        }
    }
}
"#;

#[test]
fn a_record_without_its_type_name_runs_as_the_named_one() {
    let named = LOOKS
        .replace("= { size: 2 }", "= Look { size: 2 }")
        .replace(
            "[{ size: 3 }, { step: 4 }]",
            "[Look { size: 3 }, Look { step: 4 }]",
        )
        .replace("look = {", "look = Look {");
    assert!(!named.contains("= {") && !named.contains("[{"), "{named}");
    let place = |source: &str, packaged: bool| {
        let mut rt = if packaged {
            Rt::packaged(source)
        } else {
            Rt::mount(source)
        };
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let bounds = |rt: &Rt| -> Vec<_> {
            rt.descendants()
                .iter()
                .map(|n| rt.store.bounds(*n))
                .collect()
        };
        let before = bounds(&rt);
        rt.click(0);
        rt.relayout();
        (before, bounds(&rt))
    };
    for packaged in [false, true] {
        let (short, long) = (place(LOOKS, packaged), place(&named, packaged));
        assert_eq!(short, long);
        assert_ne!(short.0, short.1, "the look grows");
    }
}

#[test]
fn a_bare_call_is_the_expected_types_associated_function() {
    for items in [
        "Row { corner_radius: top(16dp) }",
        "Row { corner_radius: if n > 0 { start(4dp) } else { all(2dp) } }",
        "Row { padding: axes(16dp, 8dp) }",
        "Row { padding: zero() }",
        "Row { backdrop: regular() }",
    ] {
        assert_eq!(reported(&view(items)), Vec::<String>::new(), "{items}");
    }
    let source = r#"
record Gap { size: I64 = 0 }
impl Gap {
    fn wide() -> Gap { { size: 8 } }
    fn of(size: I64) -> Gap { { size: size } }
    fn size_of(self) -> I64 { self.size }
}
fn total(gaps: List<Gap>) -> I64 { 0 }
export component C {
    state gap: Gap = wide()
    computed sum: I64 = total([of(1), wide()])
    view { Column {} }
}
"#;
    assert_eq!(reported(source), Vec::<String>::new());
    // A method, or a function returning another type, is no shorthand.
    let method = source.replace("state gap: Gap = wide()", "state gap: Gap = size_of()");
    assert_eq!(codes(&method), ["E2001"]);
}

#[test]
fn a_function_in_scope_named_like_the_expected_types_is_ambiguous() {
    let source = view("Row { padding: axes(1dp, 2dp) }").replace(
        "export component",
        "fn axes(a: Dp, b: Dp) -> EdgeInsets { EdgeInsets {} }\nexport component",
    );
    let compiled = compile_file(&source, &origin());
    let diagnostic = compiled
        .diagnostics
        .iter()
        .find(|d| d.code == "E2002")
        .expect("E2002");
    assert!(
        diagnostic.message.contains("function of `EdgeInsets`"),
        "{}",
        diagnostic.message
    );
    let function = apply(&source, &diagnostic.fixes[0]);
    assert!(
        function.contains("padding: EdgeInsets::axes(1dp, 2dp)"),
        "{function}"
    );
    assert_eq!(codes(&function), Vec::<&str>::new());
}

const PADDED: &str = r#"
export component Padded {
    state wide = false
    view {
        Column {
            Text { width: 20dp; height: 20dp; on click { wide = !wide } }
            Row {
                padding: if wide { axes(24dp, 4dp) } else { all(2dp) }
                corner_radius: top(6dp)
                Text { width: 10dp; height: 10dp }
            }
            Row { padding: axes(8dp, 2dp); Text { width: 10dp; height: 10dp } }
        }
    }
}
"#;

#[test]
fn a_bare_associated_function_runs_as_the_qualified_one() {
    let qualified = PADDED
        .replace("{ axes(", "{ EdgeInsets::axes(")
        .replace("{ all(", "{ EdgeInsets::all(")
        .replace("top(", "CornerRadius::top(")
        .replace("padding: axes(", "padding: EdgeInsets::axes(");
    let place = |source: &str, packaged: bool| {
        let mut rt = if packaged {
            Rt::packaged(source)
        } else {
            Rt::mount(source)
        };
        assert_eq!(rt.fault(), None);
        rt.relayout();
        let bounds = |rt: &Rt| -> Vec<_> {
            rt.descendants()
                .iter()
                .map(|n| rt.store.bounds(*n))
                .collect()
        };
        let before = bounds(&rt);
        rt.click(0);
        rt.relayout();
        (
            before,
            bounds(&rt),
            rt.store.corner_radii(rt.descendants()[2]),
        )
    };
    for packaged in [false, true] {
        let (short, long) = (place(PADDED, packaged), place(&qualified, packaged));
        assert_eq!(short, long);
        assert_ne!(short.0, short.1, "the padding widens");
    }
}
