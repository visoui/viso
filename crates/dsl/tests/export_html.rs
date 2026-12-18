//! `viso export html`'s lowering: a view as semantic HTML, CSS and, for what
//! changes, a script; and every place a page cannot follow the view
//! reported where it is written, never dropped.

mod support;

use std::path::Path;
use std::rc::Rc;
use support::origin;
use viso_dsl::export::{HtmlExport, HtmlOptions, Need, html};

use viso_dsl::assets::AssetCatalog;
use viso_dsl::frontend::compile_file_for;
use viso_dsl::hir::TargetProfile;
use viso_dsl::schema::Natives;

fn options(static_only: bool) -> HtmlOptions {
    HtmlOptions {
        static_only,
        title: "Demo".into(),
        lang: "en".into(),
    }
}

fn export(source: &str, static_only: bool) -> Result<HtmlExport, Vec<(Need, String, String)>> {
    export_in(source, None, static_only)
}

/// [`export`] for a view whose `asset("…")`s are found under `assets`.
fn export_in(
    source: &str,
    assets: Option<&Path>,
    static_only: bool,
) -> Result<HtmlExport, Vec<(Need, String, String)>> {
    let profile = TargetProfile {
        assets: assets.map(|dir| Rc::new(AssetCatalog::scan(dir).unwrap())),
        ..TargetProfile::default()
    };
    let compiled = compile_file_for(source, &origin(), Natives::standard(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    html(&compiled, &options(static_only)).map_err(|findings| {
        findings
            .into_iter()
            .map(|f| {
                let at = &source[std::ops::Range::<usize>::from(f.at)];
                (f.need, at.to_owned(), f.message)
            })
            .collect()
    })
}

const CARD: &str = r#"
export component Card {
    view {
        Column {
            width: 320dp;
            gap: 8dp;
            padding: 16dp;
            semantics.role: region;
            semantics.label: "Welcome";
            Text("Hello <world>") { width: 200dp; height: 20dp; color: theme.colors.primary }
            Row {
                justify: center;
                align: center;
                Button("Go") { width: fill { weight: 2.0 }; height: 32dp; }
                Toggle { width: 40dp; height: 24dp; checked: true; }
            }
        }
    }
}
"#;

#[test]
fn a_constant_view_is_html_and_css_alone() {
    let page = export(CARD, true).unwrap();
    assert!(page.script.is_none());
    let index = &page.index;
    assert!(
        index.starts_with("<!DOCTYPE html>\n<!-- Generated from Viso source."),
        "{index}"
    );
    assert!(index.contains("<html lang=\"en\">"));
    assert!(index.contains("<title>Demo</title>"));
    assert!(!index.contains("<script"));
    assert!(
        index.contains(
            "<div id=\"viso-root\" class=\"vx-flex s0\" role=\"region\" aria-label=\"Welcome\">"
        ),
        "{index}"
    );
    assert!(index.contains(">Hello &lt;world&gt;</span>"), "{index}");
    assert!(index.contains("<button class=\"vx-button"), "{index}");
    assert!(index.contains(">Go</button>"));
    assert!(
        index.contains("type=\"checkbox\" role=\"switch\" checked"),
        "{index}"
    );

    let css = &page.styles;
    assert!(css.starts_with("/* Generated from Viso source."));
    assert!(css.contains("--colors-primary: #3b6cf0;"));
    assert!(css.contains("color: var(--colors-primary);"), "{css}");
    assert!(
        css.contains("flex-direction: column; gap: 8px; padding: 16px;"),
        "{css}"
    );
    assert!(
        css.contains("justify-content: center; align-items: center;"),
        "{css}"
    );
    assert!(
        css.contains("flex: 2 0 0; min-width: 0; height: 32px;"),
        "{css}"
    );

    // The same view exports to the same bytes.
    assert_eq!(export(CARD, true).unwrap(), page);
}

const SHAPES: &str = r##"
export component Shapes {
    state round = false;
    view {
        Column {
            Column { width: 40dp; height: 20dp; corner_radius: 4dp + 1sp; border: Option::Some(Border { width: 2dp, color: #ff0000 }); }
            Column { width: 40dp; height: 20dp; corner_radius: 50%; }
            Column { width: 40dp; height: 20dp; corner_radius: if round { 10% } else { 0dp }; }
            Column { width: 40dp; height: 20dp; shadow: Shadow { y: 4dp, blur: 12dp, color: #00000040 }; border: Option::Some(Border { color: #0000ff }); }
            Column { width: 40dp; height: 20dp; shadow: if round { [Shadow { color: #000000, inset: true }] } else { [] }; }
        }
    }
}
"##;

#[test]
fn a_box_s_corner_radius_border_and_shadow_export_as_rounded_corners_an_inner_stroke_and_a_box_shadow()
 {
    let page = export(SHAPES, false).unwrap();
    let css = &page.styles;
    assert!(
        css.contains("border-radius: calc(8 * 1px + 2 * 0.0625rem);"),
        "{css}"
    );
    // A border and a shadow share the one `box-shadow`.
    assert!(
        css.contains(
            "--vx-border: inset 0 0 0 2px #ff0000; --vx-shadow: 0 0 #0000; \
             box-shadow: var(--vx-shadow), var(--vx-border);"
        ),
        "{css}"
    );
    assert!(
        css.contains(
            "--vx-border: inset 0 0 0 1px #0000ff; --vx-shadow: 0 4px 12px 0 #00000040; \
             box-shadow: var(--vx-shadow), var(--vx-border);"
        ),
        "{css}"
    );
    assert!(
        css.contains("border-radius: calc(9999px);"),
        "a pill: {css}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vradius("), "{script}");
    assert!(script.contains("P.vshadow("), "{script}");
}

const OUTLINED: &str = r##"
export component Outlined {
    state lit = false;
    view {
        Column {
            Text("Map") { text_outline: TextOutline { width: 1.5dp, color: #ffffff }; }
            Text("Live") { text_outline: if lit { Option::Some(TextOutline { color: #000000 }) } else { Option::None }; }
        }
    }
}
"##;

#[test]
fn a_text_outline_exports_as_a_stroke_under_the_glyphs_twice_its_width() {
    let page = export(OUTLINED, false).unwrap();
    let css = &page.styles;
    assert!(
        css.contains("paint-order: stroke fill; -webkit-text-stroke: 3px #ffffff;"),
        "{css}"
    );
    assert!(
        css.contains("paint-order: stroke fill; -webkit-text-stroke: var(--v"),
        "{css}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vtext_outline("), "{script}");
}

const TITLE_BAR: &str = r##"
export component Bar {
    view {
        Row {
            width: fill
            height: 32dp
            SystemButtonsRoom {}
            WindowDragArea {}
        }
    }
}
"##;

#[test]
fn a_title_bar_s_pieces_are_plain_boxes_on_a_page_the_buttons_room_without_width() {
    let page = export(TITLE_BAR, true).unwrap();
    assert!(page.styles.contains("width: 0;"), "{}", page.styles);
    assert!(page.index.contains("<div"), "{}", page.index);
}

const CORNERS: &str = r##"
export component Corners {
    state scooped = false;
    view {
        Column {
            Column { width: 40dp; height: 20dp; corner_radius: 4dp; corner_shape: CornerShape::squircle; }
            Column { width: 40dp; height: 20dp; corner_radius: 4dp; corner_shape: CornerShape::superellipse(-0.5); }
            Column { width: 40dp; height: 20dp; corner_radius: 4dp; corner_shape: if scooped { CornerShape::scoop } else { CornerShape::round }; }
            Column { width: 40dp; height: 21dp; corner_radius: 4dp; corner_shape: CornerShape::smooth; }
        }
    }
}
"##;

#[test]
fn a_box_s_corner_shape_exports_as_its_css_corner_shape() {
    let page = export(CORNERS, false).unwrap();
    let css = &page.styles;
    assert!(css.contains("corner-shape: squircle;"), "{css}");
    assert!(css.contains("corner-shape: superellipse(-0.5);"), "{css}");
    // CSS has no smooth corner: the round one is as large.
    assert!(
        css.contains(
            "height: 21px; width: 40px; border-radius: calc(8 * 1px); corner-shape: round;"
        ),
        "{css}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vcorner("), "{script}");
}

const CORNER_RADII: &str = r##"
export component Radii {
    state round = false;
    view {
        Column {
            Column { width: 40dp; height: 20dp; corner_radius: CornerRadius { top_start: 4dp, bottom_end: 2dp }; }
            Column { width: 40dp; height: 20dp; corner_radius: CornerRadius::top(3dp); }
            Column { width: 40dp; height: 20dp; corner_radius: if round { CornerRadius::all(4dp) } else { CornerRadius::start(2dp) }; }
        }
    }
}
"##;

#[test]
fn a_box_s_corner_radii_export_each_corner_mirrored_right_to_left() {
    let page = export(CORNER_RADII, false).unwrap();
    let css = &page.styles;
    assert!(
        css.contains("border-radius: calc(8 * 1px) 0 calc(4 * 1px) 0;"),
        "{css}"
    );
    assert!(
        css.contains(":dir(rtl) { border-radius: 0 calc(8 * 1px) 0 calc(4 * 1px); }"),
        "{css}"
    );
    // A start corner like its end one reads alike either way.
    assert!(
        css.contains("border-radius: calc(6 * 1px) calc(6 * 1px) 0 0;"),
        "{css}"
    );
    assert_eq!(css.matches(":dir(rtl) { border-radius").count(), 2, "{css}");
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vradius("), "{script}");
}

const GLASS: &str = r##"
export component Glass {
    state deep = false;
    view {
        Column {
            BlurView { width: 40dp; height: 20dp; }
            Column { width: 40dp; height: 20dp; backdrop: Option::Some(Backdrop { blur: 8dp, saturation: 1.5, tint: #00000080 }); }
            Column { width: 40dp; height: 20dp; backdrop: if deep { Option::Some(Backdrop {}) } else { Option::None }; }
        }
    }
}
"##;

#[test]
fn a_glass_box_exports_as_a_backdrop_filter_under_a_flat_tint() {
    let page = export(GLASS, false).unwrap();
    let css = &page.styles;
    assert!(
        css.contains(
            "--vx-frost: #ffffff40; -webkit-backdrop-filter: blur(30px) saturate(1.8); \
             backdrop-filter: blur(30px) saturate(1.8); \
             background-image: linear-gradient(var(--vx-frost), var(--vx-frost));"
        ),
        "the standard glass: {css}"
    );
    assert!(
        css.contains("--vx-frost: #00000080; -webkit-backdrop-filter: blur(8px) saturate(1.5);"),
        "{css}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vbackdrop("), "{script}");
}

const MOVED: &str = r#"
export component Moved {
    state on = false;
    view {
        Column {
            Text {
                width: 40dp;
                height: 20dp;
                translate: Offset { x: 4dp, y: 1sp };
                transition.translate: Transition { duration: 100ms };
                transition.corner_radius: Transition { duration: 200ms };
                transition.opacity: Transition { easing: Easing::spring(300.0f32, 10.0f32, 1.0f32) };
            }
            Text {
                width: 40dp;
                height: 20dp;
                translate: Offset { x: if on { 8dp } else { 0dp }, y: 0dp };
                on click { on = !on; }
            }
        }
    }
}
"#;

#[test]
fn a_translate_and_its_transition_export_as_css_translate() {
    let page = export(MOVED, false).unwrap();
    let css = &page.styles;
    assert!(
        css.contains("translate: calc(4 * 1px) calc(1 * 0.0625rem);"),
        "{css}"
    );
    assert!(css.contains("translate 0.1s"), "{css}");
    assert!(css.contains("border-radius 0.2s"), "{css}");
    // A spring moves for as long as it takes to settle.
    let settle = viso_math::Spring::new(300.0, 10.0, 1.0).settle_time(1e-3);
    // The element's own transition, not a base rule's.
    let at = css
        .match_indices("opacity ")
        .map(|(i, _)| i)
        .find(|&i| {
            css[i..]
                .split([',', ';'])
                .next()
                .is_some_and(|t| t.contains("linear(0"))
        })
        .expect(css);
    let shown = css[at + 8..].split('s').next().unwrap();
    let seconds: f32 = shown.parse().unwrap();
    assert!((seconds - settle).abs() < 1e-3, "{seconds} vs {settle}");
    assert!(css[at..].starts_with(&format!("opacity {shown}s linear(0, ")));
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vtranslate("), "{script}");
}

const TURNED: &str = r#"
export component Turned {
    state on = false;
    view {
        Column {
            Text {
                width: 40dp;
                height: 20dp;
                scale: 1.5f32;
                rotation: 90deg;
                transform_origin: top_start;
                transition.rotation: Transition { duration: 100ms };
            }
            Text {
                width: 40dp;
                height: 20dp;
                scale: if on { 2.0f32 } else { 1.0f32 };
                transform_origin: if on { Alignment2D::end } else { Alignment2D::center };
                on click { on = !on; }
            }
        }
    }
}
"#;

#[test]
fn a_scale_rotation_and_origin_export_as_css_and_the_origin_follows_the_direction() {
    let page = export(TURNED, false).unwrap();
    let css = &page.styles;
    for want in [
        "scale: 1.5;",
        "rotate: 90deg;",
        "transform-origin: left top;",
        ":dir(rtl) { transform-origin: right top; }",
        "rotate 0.1s",
        "transform-origin: var(--v",
    ] {
        assert!(css.contains(want), "{want}: {css}");
    }
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vscale("), "{script}");
    assert!(script.contains("P.vorigin("), "{script}");
}

const FLIPPED: &str = r#"
export component Flipped {
    state over = false;
    view {
        Column {
            Text {
                width: 40dp;
                height: 20dp;
                rotation_x: 10deg;
                perspective: 400dp;
                backface_visible: false;
            }
            Text {
                width: 40dp;
                height: 20dp;
                rotation_y: if over { 180deg } else { 0deg };
                backface_visible: !over;
                transition.rotation_y: Transition { duration: 100ms };
                on click { over = !over; }
            }
        }
    }
}
"#;

#[test]
fn a_turn_out_of_the_screen_exports_as_a_3d_transform() {
    let page = export(FLIPPED, false).unwrap();
    let css = &page.styles;
    for want in [
        "transform: perspective(400px) rotateX(10deg);",
        "backface-visibility: hidden;",
        "backface-visibility: visible;",
        "transform: rotateY(var(--v",
        "transform 0.1s",
    ] {
        assert!(css.contains(want), "{want}: {css}");
    }
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.vrotate("), "{script}");
}

const WIDE: &str = r#"
import viso::color;

export component Wide {
    state bright = false;
    view {
        Column {
            Text { width: 40dp; height: 20dp; background: color::p3(0.0, 1.0, 0.0); }
            Text {
                width: 40dp; height: 20dp
                background: if bright { color::linear(2.0, 2.0, 2.0) } else { #ff0000 }
                on click { bright = !bright; }
            }
        }
    }
}
"#;

#[test]
fn a_color_past_srgb_exports_as_linear_srgb() {
    let page = export(WIDE, false).unwrap();
    assert!(
        page.styles.contains("color(srgb-linear -0.2"),
        "{}",
        page.styles
    );
}

const SHAKEN: &str = r#"
export component Shaken {
    state ended = false;
    view {
        Column {
            Button("Shake") {
                width: 40dp; height: 20dp; 
                on click {
                    let shake = card.animate(Animate::rotation(10deg), Transition { duration: 80ms });
                    if shake.is_running() { shake.finish(); }
                }
            }
            node card: Text("card") {
                width: 40dp; height: 20dp; 
                on animation_end(e) { ended = e.finished; }
            }
        }
    }
}
"#;

#[test]
fn an_animation_exports_as_a_web_animation_and_its_end_as_an_event() {
    let page = export(SHAKEN, false).unwrap();
    let script = page.script.as_deref().unwrap();
    for want in [
        ".node(7, ",
        ".node(10, ",
        ".node(9, ",
        "el.animate(",
        "viso-animationend",
    ] {
        assert!(script.contains(want), "{want}: {script}");
    }
}

const OPENER: &str = r#"
import viso::url::{host, path, query}
import viso::text::parse_int

export component Opener {
    state opened = "nothing";
    view {
        Column {
            on open_url(e) {
                let id = parse_int(path(e.url)[0]) ?? 0;
                opened = "{host(e.url)} {id} {query(e.url, "tab") ?? "-"}";
            }
            Text("{opened}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_link_the_page_opens_with_is_parsed_by_the_url_natives_in_script() {
    let page = export(OPENER, false).unwrap();
    let script = page.script.as_deref().unwrap();
    for want in ["$.url.host(", "$.url.path(", "$.url.query(", "$.int("] {
        assert!(script.contains(want), "{want}: {script}");
    }
}

const SHELLED: &str = r#"
import viso::shell::{AppShortcut, set_window_title, set_badge, clear_badge, set_app_shortcuts}

export component Shelled {
    state count = 0;
    view {
        Column {
            on app_shortcut(e) { set_window_title("Picked {e.id}"); }
            Button("More") {
                on click {
                    count = count + 1;
                    set_badge(count);
                    set_app_shortcuts([AppShortcut::new("compose", "New").subtitle("Draft")]);
                }
            }
            Button("Clear") { on click { clear_badge(); } }
        }
    }
}
"#;

#[test]
fn the_shell_natives_title_the_page_and_badge_an_installed_app() {
    let page = export(SHELLED, false).unwrap();
    let script = page.script.as_deref().unwrap();
    for want in ["document.title = ", "$.badge(r", "$.badge(0n)", "rec(["] {
        assert!(script.contains(want), "{want}: {script}");
    }
}

const ASKING: &str = r#"
import viso::dialog::{alert, confirm, action_sheet}

export component Asking {
    state said = "none";
    task remove() -> Bool {
        await confirm({ title: "Delete?", action: "Delete", destructive: true })
    }
    task photo() -> I64 {
        await action_sheet({ options: ["Take", "Remove"], destructive: Some(1) }) ?? -1
    }
    task saved() -> Bool { await alert({ title: "Saved" }); true }
    view {
        Column {
            Text("said={said}")
            Button("Remove") { on click { start remove() { success(yes) { said = "delete {yes}"; } }; } }
            Button("Photo") { on click { start photo() { success(i) { said = "picked {i}"; } }; } }
            Button("Save") { on click { start saved() { success(_ok) { said = "saved"; } }; } }
        }
    }
}
"#;

#[test]
fn a_dialog_is_a_modal_dialog_element_its_task_awaits() {
    let page = export(ASKING, false).unwrap();
    let script = page.script.clone().unwrap();
    for want in [
        "await $.dialog(tk, 1, ",
        "await $.dialog(tk, 2, ",
        "await $.dialog(tk, 0, ",
    ] {
        assert!(script.contains(want), "{want}: {script}");
    }
    assert!(page.styles.contains(".vx-dialog::backdrop"));
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    // Each answer, read off the page once the task wrote it: the action of
    // a confirmation, a sheet's second option, a sheet cancelled by Escape,
    // then the alert, asked while the sheet before it still showed.
    let driven = format!(
        "{script}\n\
         const press = (label, scope = document.querySelector(\"dialog[open]\") ?? document) => [...scope.querySelectorAll(\"button\")].find((b) => b.textContent === label).click();\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].map((t) => t.textContent).join(\"|\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => press(\"Remove\"));\n\
         at(200, () => {{ log.push(document.querySelectorAll(\"dialog[open]\").length); press(\"Delete\"); }});\n\
         at(300, () => {{ log.push(said()); press(\"Photo\"); }});\n\
         at(400, () => press(\"Remove\"));\n\
         at(500, () => {{ log.push(said()); press(\"Photo\"); press(\"Save\", document.getElementById(\"viso-root\")); }});\n\
         at(600, () => {{ document.querySelector(\"dialog[open]\").dispatchEvent(new Event(\"cancel\", {{ cancelable: true }})); }});\n\
         at(700, () => {{ log.push(said()); log.push(document.querySelector(\"dialog[open] h2\")?.textContent); press(\"OK\"); }});\n\
         at(800, () => {{ log.push(said()); log.push(document.querySelectorAll(\"dialog\").length); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-dialogs", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"1/said=delete true/said=picked 1/said=picked -1/Saved/said=saved/0\""
        ),
        "{dom}"
    );
}

const CODED: &str = r#"
export component Coded {
    state code = "";
    state tries = 0;
    state wrong = false;
    view {
        Column {
            CodeField {
                label: "Sign-in code";
                invalid: wrong;
                bind value <=> code;
                on changed(e) { wrong = false; }
                on submitted { tries += 1; wrong = code != "246810"; }
            }
            CodeField { length: 4; input: text; secure: true; }
            Text("code={code} tries={tries} wrong={wrong}")
        }
    }
}
"#;

#[test]
fn a_code_field_exports_as_an_input_over_its_cells_its_script_fills() {
    let page = export(CODED, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-code",
        "autocomplete=\"one-time-code\"",
        "inputmode=\"numeric\"",
        "pattern=\"[0-9]*\"",
        "maxlength=\"6\"",
        "aria-label=\"Sign-in code\"",
        "data-length=\"4\"",
        "data-letters=\"true\"",
        "type=\"password\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    assert_eq!(
        index.matches("class=\"vx-code-cell\"").count(),
        10,
        "{index}"
    );
    assert!(
        page.styles.contains("@keyframes vx-shake"),
        "{}",
        page.styles
    );
    let script = page.script.clone().unwrap();
    assert!(script.contains("P.code("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    // Typing, a wrong code filled, a paste of a message replacing it, the
    // letters field keeping letters and digits; the cells read off each time.
    let driven = format!(
        "{script}\n\
         const [first, second] = document.querySelectorAll(\".vx-code\");\n\
         const input = (el) => el.querySelector(\"input\");\n\
         const type = (el, text) => {{ input(el).value += text; input(el).dispatchEvent(new InputEvent(\"input\", {{ bubbles: true }})); }};\n\
         const paste = (el, text) => {{ const data = new DataTransfer(); data.setData(\"text\", text); input(el).dispatchEvent(new ClipboardEvent(\"paste\", {{ clipboardData: data, bubbles: true, cancelable: true }})); }};\n\
         const cells = (el) => [...el.querySelectorAll(\".vx-code-cell\")].map((c) => c.textContent || \"_\").join(\"\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].map((t) => t.textContent).join(\"|\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ input(first).focus(); type(first, \"1x2\"); }});\n\
         at(200, () => {{ log.push(cells(first), said()); type(first, \"1111\"); }});\n\
         at(300, () => {{ log.push(cells(first), said(), first.dataset.invalid); paste(first, \"Your code: 246-810\"); }});\n\
         at(400, () => {{ log.push(cells(first), said(), first.dataset.invalid ?? \"valid\"); type(second, \"a1-B2c\"); }});\n\
         at(500, () => {{ log.push(cells(second)); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-code-field", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"12____/code=12 tries=0 wrong=false/121111/code=121111 tries=1 wrong=true/true/246810/code=246810 tries=2 wrong=false/valid/\u{2022}\u{2022}\u{2022}\u{2022}\""
        ),
        "{dom}"
    );
}

const POPPED: &str = r#"
export component Popped {
    state open = false;
    state closes = 0;
    view {
        Column {
            padding: 40dp;
            gap: 40dp;
            Popup {
                placement: bottom_start;
                arrow: Option::Some(#dfe3ea);
                bind open <=> open;
                on changed(e) { closes += 1; }
                Button("More") { width: 100dp; height: 30dp; on click { open = !open; } }
                Column {
                    width: 160dp;
                    padding: 8dp;
                    background: #dfe3ea;
                    Text("Rename")
                }
            }
            Tooltip("Saves your work") {
                placement: top;
                delay: 200ms;
                Button("Save") { width: 100dp; height: 30dp; }
            }
            Text("open={open} closes={closes}")
        }
    }
}
"#;

#[test]
fn a_popup_exports_as_popovers_placed_by_its_script_and_a_tooltip_as_a_styled_bubble() {
    let page = export(POPPED, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-popup",
        "data-placement=\"1\"",
        "data-arrow=",
        "vx-tooltip",
        "data-tip=\"Saves your work\"",
        "data-side=\"1\"",
        "--vx-tip-delay: 200ms",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    assert!(page.styles.contains(".vx-popover"), "{}", page.styles);
    let script = page.script.clone().unwrap();
    assert!(script.contains("P.popup("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    // Open by the anchor, placed below its start; a press outside closes it
    // and reports it; Escape closes it too; the anchor closes it unreported.
    let driven = format!(
        "{script}\n\
         const popup = document.querySelector(\".vx-popup\");\n\
         const [anchor, content] = popup.children;\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].map((t) => t.textContent).join(\"|\");\n\
         const down = (el) => el.dispatchEvent(new PointerEvent(\"pointerdown\", {{ bubbles: true }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => anchor.click());\n\
         at(200, () => {{ const a = anchor.getBoundingClientRect(), c = content.getBoundingClientRect(); log.push(content.matches(\":popover-open\"), Math.round(c.left - a.left), c.top > a.bottom, document.activeElement === content, said()); down(document.body); }});\n\
         at(300, () => {{ log.push(content.matches(\":popover-open\"), said()); anchor.click(); }});\n\
         at(400, () => {{ content.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Escape\", bubbles: true }})); }});\n\
         at(500, () => {{ log.push(content.matches(\":popover-open\"), said()); anchor.click(); }});\n\
         at(600, () => {{ down(anchor); anchor.click(); }});\n\
         at(700, () => {{ log.push(content.matches(\":popover-open\"), said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-popup", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"true/0/true/true/Rename|open=true closes=0/false/Rename|open=false closes=1/false/Rename|open=false closes=2/false/Rename|open=false closes=2\""
        ),
        "{dom}"
    );
}

const MENUS: &str = r#"
export component Menus {
    state cuts = 0;
    state bold = false;
    state mailed = false;
    state pasted = false;
    state opened = "";
    view {
        Column {
            padding: 40dp;
            gap: 30dp;
            Row {
                gap: 40dp;
                Menu {
                    Button("Edit") { width: 80dp; height: 30dp; }
                    MenuItem("Cu&t") {
                        shortcut: KeyChord { key: Key::char('x'), primary: true };
                        on triggered { cuts += 1; }
                    }
                    MenuItem("Bold") { bind checked <=> bold; }
                    Separator {}
                    MenuItem("Share") {
                        MenuItem("Mail") { on triggered { mailed = true; } }
                    }
                }
                MenuBar {
                    MenuItem("File") {
                        MenuItem("Open") { on triggered { opened = "file"; } }
                    }
                    MenuItem("View") {
                        MenuItem("Zoom") { on triggered { opened = "zoom"; } }
                    }
                }
            }
            ContextMenu {
                Text("Right-click here") { width: 300dp; height: 100dp; }
                MenuItem("Paste") { on triggered { pasted = true; } }
            }
            Text("cuts={cuts} bold={bold} mailed={mailed} pasted={pasted} opened={opened}")
        }
    }
}
"#;

#[test]
fn menus_export_as_popover_panels_their_script_opens_and_picks_in() {
    let page = export(MENUS, false).unwrap();
    let index = &page.index;
    for want in [
        "data-menu=\"anchored\"",
        "data-menu=\"context\"",
        "data-menu=\"bar\"",
        "role=\"menubar\"",
        "role=\"menu\"",
        "role=\"menuitemcheckbox\"",
        "role=\"separator\"",
        "aria-haspopup=\"menu\"",
        "data-chord=\"primary+KeyX\"",
        "data-access=\"t\"",
        "<span class=\"vx-menu-label\">Cut</span>",
        "popover=\"manual\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    assert!(page.styles.contains(".vx-menu-panel"), "{}", page.styles);
    let script = page.script.clone().unwrap();
    assert!(script.contains("menuing("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const [menu, context, bar] = [\"anchored\", \"context\", \"bar\"].map((m) => document.querySelector(`[data-menu=\"${{m}}\"]`));\n\
         const anchor = menu.firstElementChild;\n\
         const panel = menu.querySelector(\".vx-menu-panel\");\n\
         const item = (name) => [...document.querySelectorAll(\".vx-menu-item, .vx-menu-title\")].find((i) => i.querySelector(\".vx-menu-label\").textContent === name);\n\
         const shows = (el) => el.matches(\":popover-open\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const key = (k) => document.activeElement.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: k, bubbles: true, cancelable: true }}));\n\
         const over = (el) => el.dispatchEvent(new PointerEvent(\"pointerover\", {{ bubbles: true, pointerType: \"mouse\" }}));\n\
         const down = (el) => el.dispatchEvent(new PointerEvent(\"pointerdown\", {{ bubbles: true }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => anchor.click());\n\
         at(200, () => {{ const a = anchor.getBoundingClientRect(), p = panel.getBoundingClientRect(); log.push(shows(panel), p.top >= a.bottom, Math.round(p.left - a.left), document.activeElement === item(\"Cut\"), item(\"Cut\").querySelector(\".vx-menu-key\").textContent.length > 0); item(\"Cut\").click(); }});\n\
         at(300, () => {{ log.push(shows(panel), said()); anchor.click(); }});\n\
         at(400, () => {{ key(\"ArrowDown\"); key(\"Enter\"); }});\n\
         at(500, () => {{ log.push(shows(panel), said(), item(\"Bold\").getAttribute(\"aria-checked\")); anchor.click(); }});\n\
         at(600, () => {{ key(\"End\"); key(\"ArrowRight\"); }});\n\
         at(700, () => {{ const sub = item(\"Share\").querySelector(\".vx-menu-panel\"); const s = item(\"Share\").getBoundingClientRect(), m = sub.getBoundingClientRect(); log.push(shows(sub), m.left >= s.right - 12, document.activeElement === item(\"Mail\")); key(\"Escape\"); log.push(shows(sub), document.activeElement === item(\"Share\"), shows(panel)); key(\"ArrowRight\"); key(\"Enter\"); }});\n\
         at(800, () => {{ log.push(shows(panel), said()); anchor.click(); }});\n\
         at(900, () => {{ down(document.body); log.push(shows(panel)); const t = context.firstElementChild.getBoundingClientRect(); context.firstElementChild.dispatchEvent(new MouseEvent(\"contextmenu\", {{ bubbles: true, cancelable: true, button: 2, clientX: t.left + 50, clientY: t.top + 20 }})); }});\n\
         at(1000, () => {{ const c = context.querySelector(\".vx-menu-panel\"), t = context.firstElementChild.getBoundingClientRect(), r = c.getBoundingClientRect(); log.push(shows(c), Math.round(r.left - t.left), Math.round(r.top - t.top)); item(\"Paste\").click(); }});\n\
         at(1100, () => {{ log.push(said()); item(\"File\").click(); }});\n\
         at(1200, () => {{ const [f, v] = [item(\"File\"), item(\"View\")].map((t) => t.querySelector(\".vx-menu-panel\")); log.push(shows(f), shows(v)); over(item(\"View\")); log.push(shows(f), shows(v), item(\"View\").getAttribute(\"aria-expanded\")); key(\"ArrowLeft\"); log.push(shows(f), shows(v)); item(\"Open\").click(); }});\n\
         at(1300, () => {{ log.push(said(), [...bar.querySelectorAll(\".vx-menu-panel\")].some(shows)); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-menus", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"true/true/0/true/true/false/cuts=1 bold=false mailed=false pasted=false opened=/false/cuts=1 bold=true mailed=false pasted=false opened=/true/true/true/true/false/true/true/false/cuts=1 bold=true mailed=true pasted=false opened=/false/true/50/20/cuts=1 bold=true mailed=true pasted=true opened=/true/false/false/true/true/true/false/cuts=1 bold=true mailed=true pasted=true opened=file/false\""
        ),
        "{dom}"
    );
}

const CHOSEN: &str = r#"
export component Chosen {
    state fruit: Option<U32> = Option::None;
    state more = false;
    view {
        Column {
            padding: 20dp;
            gap: 20dp;
            Select {
                label: "Fruit";
                placeholder: "Pick one";
                options: if more { ["Apple", "Pear", "Plum"] } else { ["Apple", "Pear"] };
                bind selected <=> fruit;
            }
            Button("More") { on click { more = true; } }
            Button("Plum") { on click { fruit = Option::Some(2); } }
            Text("fruit={fruit ?? 9}")
        }
    }
}
"#;

#[test]
fn a_select_exports_as_the_pages_select_its_placeholder_never_offered() {
    let page = export(CHOSEN, false).unwrap();
    let index = &page.index;
    for want in [
        "<select class=\"",
        "vx-select",
        "aria-label=\"Fruit\"",
        "<option value=\"\" disabled hidden selected>Pick one</option>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("P.choice("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const select = document.querySelector(\"select\");\n\
         const [more, plum] = document.querySelectorAll(\"button\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const pick = (i) => {{ select.selectedIndex = i; select.dispatchEvent(new Event(\"change\", {{ bubbles: true }})); }};\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(select.value === \"\", said()); pick(2); }});\n\
         at(200, () => {{ log.push(said(), select.selectedIndex); more.click(); }});\n\
         at(300, () => {{ log.push(select.options.length, select.selectedIndex); plum.click(); }});\n\
         at(400, () => {{ log.push(said(), select.selectedIndex); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-select", &[], chrome);
    assert!(
        dom.contains("data-log=\"true/fruit=9/fruit=1/2/4/2/fruit=2/3\""),
        "{dom}"
    );
}

const COLORS: &str = r#"
export component Colors {
    state colors: List<U32> = [2];
    state picks = 0;
    view {
        Column {
            padding: 20dp;
            gap: 20dp;
            MultiSelect {
                label: "Colors";
                placeholder: "None";
                options: ["Red", "Green", "Blue"];
                bind chosen <=> colors;
                on changed(e) { picks += 1; }
            }
            Button("Green") { on click { colors = [1]; } }
            Text("n={colors.len()} picks={picks}")
        }
    }
}
"#;

#[test]
fn a_multi_select_exports_as_a_popover_of_check_boxes_its_script_names_what_they_check() {
    let page = export(COLORS, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-multi",
        "data-after=\"3\"",
        "data-placeholder=\"None\"",
        "<button type=\"button\" class=\"vx-multi-field\" aria-haspopup=\"true\" aria-expanded=\"false\" aria-label=\"Colors\"><span class=\"vx-multi-caption vx-multi-none\">None</span>",
        "popover=\"manual\" role=\"group\"",
        "<label class=\"vx-multi-option\"><input type=\"checkbox\"><span>Blue</span></label>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("picking("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const field = document.querySelector(\".vx-multi-field\");\n\
         const panel = document.querySelector(\".vx-multi-panel\");\n\
         const boxes = () => [...panel.querySelectorAll(\"input\")];\n\
         const green = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Green\");\n\
         const caption = () => field.querySelector(\".vx-multi-caption\").textContent;\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(caption()); field.click(); }});\n\
         at(200, () => {{ log.push(panel.matches(\":popover-open\"), document.activeElement === boxes()[2]); boxes()[0].click(); }});\n\
         at(300, () => {{ log.push(caption(), said()); panel.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Escape\", bubbles: true }})); }});\n\
         at(400, () => {{ log.push(panel.matches(\":popover-open\"), document.activeElement === field); green.click(); }});\n\
         at(500, () => {{ log.push(caption(), boxes().map((b) => (b.checked ? 1 : 0)).join(\"\"), said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-multi-select", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"Blue/true/true/Red, Blue/n=2 picks=1/false/true/Green/010/n=1 picks=1\""
        ),
        "{dom}"
    );
}

const LABELLED: &str = r#"
export component Labelled {
    state labels: List<String> = ["rust"];
    state edits = 0;
    view {
        Column {
            padding: 20dp;
            gap: 20dp;
            TagField {
                width: 360dp;
                label: "Labels";
                placeholder: "Add a label";
                max: 3;
                bind tags <=> labels;
                on changed(e) { edits += 1; }
            }
            Button("Reset") { on click { labels = ["a"]; } }
            Text("n={labels.len()} edits={edits}")
        }
    }
}
"#;

#[test]
fn a_tag_field_exports_as_chips_before_an_input_its_script_adds_and_removes_them() {
    let page = export(LABELLED, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-tags",
        "role=\"group\"",
        "aria-label=\"Labels\"",
        "data-separator=\",\"",
        "data-max=\"3\"",
        "<input type=\"text\" class=\"vx-tags-input\" placeholder=\"Add a label\" aria-label=\"Labels\">",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("tagging("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const root = document.querySelector(\".vx-tags\");\n\
         const input = root.querySelector(\"input\");\n\
         const reset = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Reset\");\n\
         const chips = () => [...root.querySelectorAll(\".vx-tag-label\")].map((s) => s.textContent).join(\",\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const type = (text) => {{ input.value += text; input.dispatchEvent(new InputEvent(\"input\", {{ bubbles: true }})); }};\n\
         const press = (key) => input.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key, bubbles: true }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(chips()); type(\"ui, rust,\"); }});\n\
         at(200, () => {{ log.push(chips(), input.value === \"\", said()); type(\"web\"); press(\"Enter\"); }});\n\
         at(300, () => {{ log.push(chips(), said()); press(\"Backspace\"); }});\n\
         at(400, () => {{ log.push(chips()); root.querySelector(\".vx-tag-remove\").click(); }});\n\
         at(500, () => {{ log.push(chips(), said()); reset.click(); }});\n\
         at(600, () => {{ log.push(chips(), said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-tag-field", &[], chrome);
    assert!(
        dom.contains("data-log=\"rust/rust,ui/true/n=2 edits=1/rust,ui,web/n=3 edits=2/rust,ui/ui/n=1 edits=4/a/n=1 edits=4\""),
        "{dom}"
    );
}

const PULSED: &str = r#"
export component Pulsed {
    state scaled = false;
    state faded = false;
    view {
        Column {
            Button("Pulse") {
                width: 40dp; height: 20dp; 
                on click {
                    let track = Keyframes {
                        stops: [
                            Keyframe { at: 0.5f32, value: Animate::scale(2.0f32), easing: ease_out },
                            Keyframe { at: 1.0f32, value: Animate::scale(1.0f32) },
                        ],
                        duration: 10000ms,
                        repeat: Repeat::times(3),
                        direction: PlayDirection::alternate,
                    };
                    card.play(track);
                }
            }
            Button("Spin") {
                width: 40dp; height: 20dp; 
                on click {
                    let track = Keyframes {
                        stops: [Keyframe { at: 1.0f32, value: Animate::opacity(0.0f32) }],
                        repeat: Repeat::forever,
                    };
                    let spin = card.play(track);
                    if spin.is_running() { spin.finish(); }
                }
            }
            node card: Text("card") {
                width: 40dp; height: 20dp; 
                on animation_end(e) {
                    scaled = match e.target { Animate::scale(_) => e.finished, _ => scaled };
                    faded = match e.target { Animate::opacity(_) => e.finished, _ => faded };
                }
            }
            Text("scaled={scaled}")
            Text("faded={faded}")
        }
    }
}
"#;

#[test]
fn a_track_plays_as_a_web_animation_through_its_stops() {
    let page = export(PULSED, false).unwrap();
    let script = page.script.clone().unwrap();
    assert!(script.contains(".node(11, "), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    // Headless Chrome's virtual time does not run an animation's timeline,
    // so what it plays is read off the animation itself.
    let clicks = "\nsetTimeout(() => document.querySelectorAll('button').forEach((b) => b.click()), 50);\n\
        setTimeout(() => document.body.append('played=' + document.getAnimations().map((a) => {\n\
          const t = a.effect.getTiming();\n\
          return a.effect.getKeyframes().map((k) => k.offset + ':' + k.scale + ':' + k.easing).join(' ') + '|' + t.iterations + '|' + t.direction;\n\
        }).join(';') + '.'), 100);\n";
    let dom = run_in_chrome(&page, &(script + clicks), "export-pulsed", &[], chrome);
    // Shown before its first stop, eased into each from the one before.
    assert!(
        dom.contains("played=0:none:linear(0 0%, ")
            && dom.contains(" 0.5:2:linear 1:1:linear|3|alternate."),
        "{dom}"
    );
    assert!(
        dom.contains(">faded=true<"),
        "a track forever finishes where it is: {dom}"
    );
    assert!(
        dom.contains(">scaled=false<"),
        "and leaves the other playing: {dom}"
    );
}

const GUARDED: &str = r#"
export component Guarded {
    state on = true;
    view {
        Column {
            Button("Off") { width: 40dp; height: 20dp; enabled: false }
            Text { width: 40dp; height: 20dp; enabled: on; on click { on = !on; } }
            TextInput { width: 100dp; height: 20dp; autofocus: true; }
        }
    }
}
"#;

#[test]
fn enabled_and_autofocus_export_as_a_guarded_subtree_and_the_autofocus_attribute() {
    let page = export(GUARDED, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains("data-viso-off aria-disabled=\"true\" disabled"),
        "{index}"
    );
    assert!(index.contains(" autofocus"), "{index}");
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.enabled("), "{script}");
    assert!(script.contains("closest(\"[data-viso-off]\")"), "{script}");
}

const PICKED: &str = r#"
style Tab for Text {
    opacity: 0.5f32;
    when selected { opacity: 1.0f32; }
}
export component Picked {
    state tab: U32 = 0;
    view {
        Tabs {
            bind selected <=> tab;
            Text { width: 40dp; height: 20dp; styles: [Tab]; }
            Text { width: 40dp; height: 20dp; styles: [Tab]; }
        }
    }
}
"#;

#[test]
fn a_selected_style_follows_the_strip_s_selection_attributes() {
    let page = export(PICKED, false).unwrap();
    let css = &page.styles;
    assert!(
        css.contains(r#":is([aria-selected="true"],[role="radio"][aria-checked="true"])"#),
        "{css}"
    );
}

const DRAGGED: &str = r#"
style Grab for Text {
    when dragging { opacity: 0.5f32; }
}
export component Dragged {
    state shift = Offset { x: 0dp, y: 0dp };
    view {
        Text {
            width: 40dp;
            height: 20dp;
            styles: [Grab];
            translate: shift;
            on drag_move(event) { shift = event.total; }
            on long_press(event) { shift = Offset { x: 0dp, y: 0dp }; }
        }
    }
}
"#;

#[test]
fn a_drag_and_a_long_press_export_as_pointer_gestures_and_the_winner_as_dragging() {
    let page = export(DRAGGED, false).unwrap();
    assert!(
        page.styles.contains("[data-viso-dragging]"),
        "{}",
        page.styles
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains(", 16, false, "), "{script}");
    assert!(script.contains("setPointerCapture"), "{script}");
    assert!(script.contains(", 18, false, "), "{script}");
}

const TAPPED: &str = r#"
export component Tapped {
    state taps = 0;
    state doubles = 0;
    view {
        Column {
            Row {
                width: 40dp; height: 20dp;
                on tap { taps += 1; }
                on double_tap(event) { doubles += 1; }
            }
            Text("taps={taps}")
            Text("doubles={doubles}")
        }
    }
}
"#;

#[test]
fn a_double_tap_exports_as_dblclick_and_the_tap_waits_it_out() {
    let page = export(TAPPED, false).unwrap();
    let script = page.script.clone().unwrap();
    assert!(script.contains(", 23, false, "), "{script}");
    assert!(script.contains("\"dblclick\""), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let taps = "\nconst row = () => document.querySelector('body div div');\n\
        const press = (type, detail) => row().dispatchEvent(new MouseEvent(type, { bubbles: true, detail }));\n\
        setTimeout(() => press('click', 1), 50);\n\
        setTimeout(() => document.body.append('early=' + document.body.textContent.includes('taps=1') + '.'), 100);\n\
        setTimeout(() => { press('click', 1); press('click', 2); press('dblclick', 2); }, 700);\n\
        setTimeout(() => document.body.append('late=' + document.body.textContent.includes('taps=1') + '.'), 1400);\n";
    let dom = run_in_chrome(&page, &(script + taps), "export-tapped", &[], chrome);
    assert!(dom.contains("early=false."), "the tap waits: {dom}");
    assert!(dom.contains("late=true."), "and runs alone: {dom}");
    assert!(dom.contains(">doubles=1<"), "{dom}");
}

const SWIPED: &str = r#"
export component Swiped {
    state lefts = 0;
    state ends = 0;
    view {
        Column {
            Row {
                width: 200dp; height: 100dp;
                on swipe(event) { lefts += match event.direction { SwipeDirection::left => 1, _ => 0 }; }
                on drag_end(event) { ends += 1; }
            }
            Text("lefts={lefts}")
            Text("ends={ends}")
        }
    }
}
"#;

#[test]
fn a_swipe_exports_as_a_drag_that_lifts_fast() {
    let page = export(SWIPED, false).unwrap();
    let script = page.script.clone().unwrap();
    assert!(script.contains(", 24, false, "), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let stroke = "\nconst row = () => document.querySelector('body div div');\n\
        const at = (type, x) => row().dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType: 'mouse', isPrimary: true, button: type === 'pointermove' ? -1 : 0, clientX: x, clientY: 50 }));\n\
        [[50, 'pointerdown', 150], [60, 'pointermove', 130], [70, 'pointermove', 100], [80, 'pointermove', 70], [90, 'pointerup', 70],\n\
         [300, 'pointerdown', 150], [400, 'pointermove', 140], [500, 'pointermove', 130], [600, 'pointerup', 130]]\n\
          .forEach(([t, type, x]) => setTimeout(() => at(type, x), t));\n";
    let dom = run_in_chrome(&page, &(script + stroke), "export-swiped", &[], chrome);
    assert!(dom.contains(">ends=2<"), "{dom}");
    assert!(
        dom.contains(">lefts=1<"),
        "the slow drag is no swipe: {dom}"
    );
}

const PINCHED: &str = r#"
export component Pinched {
    state zoom: F32 = 1.0;
    state ends = 0;
    view {
        Column {
            Row {
                width: 200dp; height: 200dp;
                on pinch_move(event) { zoom = event.scale; }
                on pinch_end(event) { ends += 1; }
            }
            Text("zoom={zoom}")
            Text("ends={ends}")
        }
    }
}
"#;

#[test]
fn a_pinch_exports_as_two_touches_and_a_control_wheel() {
    let page = export(PINCHED, false).unwrap();
    let script = page.script.clone().unwrap();
    assert!(script.contains(", 26, false, "), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let pinch = "\nconst row = () => document.querySelector('body div div');\n\
        const touch = (type, id, x) => row().dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: id, pointerType: 'touch', isPrimary: id === 2, button: type === 'pointermove' ? -1 : 0, clientX: x, clientY: 50 }));\n\
        const wheel = (dy) => row().dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: dy, clientX: 50, clientY: 50 }));\n\
        setTimeout(() => { touch('pointerdown', 2, 50); touch('pointerdown', 3, 100); touch('pointermove', 3, 140); touch('pointermove', 3, 150); touch('pointerup', 3, 150); touch('pointerup', 2, 50); }, 50);\n\
        setTimeout(() => document.body.append('touched=' + document.body.textContent.includes('zoom=2') + '.'), 100);\n\
        setTimeout(() => { wheel(-100); wheel(100); }, 200);\n";
    let dom = run_in_chrome(&page, &(script + pinch), "export-pinched", &[], chrome);
    assert!(dom.contains("touched=true."), "{dom}");
    assert!(
        dom.contains(">zoom=1<"),
        "the wheel zooms in and back: {dom}"
    );
    assert!(dom.contains(">ends=2<"), "and rests: {dom}");
}

#[test]
fn a_drag_axis_exports_as_the_axis_a_touch_drags_along() {
    const AXIS: &str = r#"
export component Axed {
    state n = 0;
    view {
        Column {
            Row { width: 40dp; height: 20dp; drag_axis: row; on drag_start(e) { n += 1; } }
        }
    }
}
"#;
    let page = export(AXIS, false).unwrap();
    assert!(
        page.index.contains("data-drag-axis=\"row\""),
        "{}",
        page.index
    );
    let script = page.script.unwrap();
    assert!(script.contains("pan-y"), "the page still scrolls across it");
}

const VIEWED: &str = r#"
export component Viewed {
    state most: F32 = 3.0;
    view {
        Column {
            InteractiveViewer {
                width: 200dp; height: 100dp;
                max_scale: most;
                pan_margin: 10dp;
                Column { width: 100%; height: 100%; background: #336699; }
            }
        }
    }
}
"#;

#[test]
fn an_interactive_viewer_exports_as_a_clipped_box_its_script_pans_and_zooms() {
    let page = export(VIEWED, false).unwrap();
    assert!(
        page.index.contains("data-pan-margin=\"10\""),
        "{}",
        page.index
    );
    let all = format!("{}{}", page.index, page.styles);
    assert!(all.contains("overflow: hidden"), "{all}");
    let script = page.script.clone().unwrap();
    assert!(script.contains("viewer("), "{script}");
    assert!(
        script.contains("P.data("),
        "the bound limit follows its state"
    );
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let zoom = "\nconst box = () => document.querySelector('[data-pan-margin]');\n\
        const at = () => box().firstElementChild.style.transform;\n\
        { const r = box().getBoundingClientRect(); box().dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2, clientX: r.left, clientY: r.top })); }\n\
        setTimeout(() => document.body.append('zoomed=' + at() + '.'), 900);\n\
        setTimeout(() => { box().dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: 500 })); document.body.append('wheeled=' + at() + '.'); }, 1000);\n";
    let dom = run_in_chrome(&page, &(script + zoom), "export-viewed", &[], chrome);
    // Before the first frame: the first size report, of the size it was
    // fitted at, does not end the glide.
    assert!(
        dom.contains("zoomed=translate(0px, 0px) scale(2.5)."),
        "a double click zooms about where it lands: {dom}"
    );
    assert!(
        dom.contains("wheeled=translate(0px, -160px) scale(2.5)."),
        "a wheel pans to the bound and the margin past it: {dom}"
    );
}

const SWIPED_ROW: &str = r#"
export component Inbox {
    state deleted = 0;
    view {
        Column {
            SwipeRow {
                width: 300dp; height: 40dp;
                full_swipe: FullSwipe::trailing;
                on full_swiped(e) { if e.edge == SwipeEdge::trailing { deleted += 1; } }
                Column { width: 100%; height: 100%; }
                SwipeActions {
                    edge: SwipeEdge::trailing;
                    Button("Flag") { width: 70dp; height: 40dp }
                    Button("Delete") { width: 70dp; height: 40dp; on click { deleted += 10; } }
                }
            }
            Text("deleted={deleted}")
        }
    }
}
"#;

#[test]
fn a_swipe_row_exports_as_a_clipped_row_its_script_slides_open() {
    let page = export(SWIPED_ROW, false).unwrap();
    assert!(
        page.index.contains("data-swipe-edge=\"1\"") && page.index.contains("data-full-swipe"),
        "{}",
        page.index
    );
    let all = format!("{}{}", page.index, page.styles);
    assert!(all.contains("overflow: hidden"), "{all}");
    let script = page.script.clone().unwrap();
    assert!(script.contains("swipeRow("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let swipe = "\nconst row = () => document.querySelector('[data-full-swipe]');\n\
        const content = () => row().firstElementChild;\n\
        const at = (type, x) => content().dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType: 'mouse', isPrimary: true, button: type === 'pointermove' ? -1 : 0, clientX: x, clientY: 20 }));\n\
        const drag = (t, from, to) => { setTimeout(() => at('pointerdown', from), t); for (let k = 1; k <= 5; k++) setTimeout(() => at('pointermove', from + (to - from) * k / 5), t + 100 * k); setTimeout(() => at('pointerup', to), t + 600); };\n\
        drag(50, 250, 150);\n\
        setTimeout(() => document.body.append('opened=' + content().style.transform + '.'), 1500);\n\
        setTimeout(() => [...row().querySelectorAll('button')].find((b) => b.textContent === 'Delete').click(), 1600);\n\
        setTimeout(() => document.body.append('shut=' + content().style.transform + '.'), 2500);\n\
        drag(2600, 290, 20);\n\
        setTimeout(() => document.body.append('armed=' + [...row().querySelectorAll('button')].map((b) => b.style.transform).join(',') + '.'), 3150);\n";
    let dom = run_in_chrome(&page, &(script + swipe), "export-swipe-row", &[], chrome);
    assert!(
        dom.contains("opened=translateX(-140px)."),
        "a slow drag past half the actions opens on them: {dom}"
    );
    assert!(
        dom.contains("shut=translateX(0px)."),
        "an action shuts it: {dom}"
    );
    assert!(
        dom.contains(">deleted=11<"),
        "the action ran, then a full swipe: {dom}"
    );
    assert!(
        dom.contains("armed=translateX(-70px),translateX(-70px)."),
        "past the mark Delete slid in to the content's edge, Flag under it: {dom}"
    );
}

const SHEETED: &str = r#"
export component Page {
    state shown = false;
    state rest: U32 = 1;
    state asks = 0;
    view {
        Column {
            Button("Open") { on click { shown = true; } }
            Text("rest={rest} shown={shown} asks={asks}.")
            Sheet {
                bind open <=> shown;
                bind detent <=> rest;
                detents: [50dp, 100%];
                on changed(event) { asks += 1; }
                Column { width: 300dp; height: 200dp; background: #336699; }
            }
        }
    }
}
"#;

#[test]
fn a_sheet_exports_as_a_dialog_its_script_slides_to_detents_and_off() {
    let page = export(SHEETED, false).unwrap();
    assert!(
        page.index.contains("<dialog")
            && page.index.contains("data-sheet-edge=\"0\"")
            && page.index.contains("data-detents=\"50px 100%\""),
        "{}",
        page.index
    );
    let script = page.script.clone().unwrap();
    assert!(script.contains("sheet("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let slide = "\nconst dialog = () => document.querySelector('dialog');\n\
        const panel = () => dialog().firstElementChild;\n\
        const at = (type, y) => panel().dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType: 'mouse', isPrimary: true, button: type === 'pointermove' ? -1 : 0, clientX: 20, clientY: y }));\n\
        const said = (what) => document.body.append(what + ' ' + document.querySelector('span').textContent + ' ' + panel().style.transform + ' ' + dialog().open + '|');\n\
        setTimeout(() => document.querySelector('button').click(), 50);\n\
        setTimeout(() => said('opened'), 700);\n\
        setTimeout(() => { const y = panel().getBoundingClientRect().top + 100; at('pointerdown', y); for (let k = 1; k <= 5; k++) setTimeout(() => at('pointermove', y + 22 * k), 100 * k); setTimeout(() => at('pointerup', y + 110), 900); }, 800);\n\
        setTimeout(() => said('dragged'), 2400);\n\
        setTimeout(() => dialog().dispatchEvent(new Event('cancel', { cancelable: true })), 2500);\n\
        setTimeout(() => said('closed'), 3300);\n";
    let dom = run_in_chrome(&page, &(script + slide), "export-sheet", &[], chrome);
    assert!(
        dom.contains("opened rest=1 shown=true asks=0. translateY(0px) true|"),
        "it opens to all of its panel: {dom}"
    );
    assert!(
        dom.contains("dragged rest=0 shown=true asks=0. translateY(150px) true|"),
        "a drag down brings it to its lesser detent: {dom}"
    );
    assert!(
        dom.contains("closed rest=0 shown=false asks=1."),
        "Escape closes it: {dom}"
    );
    assert!(dom.contains(" false|"), "out, it closes: {dom}");
}

const REORDERED: &str = r#"
export component Groceries {
    state moved = 0;
    view {
        Column {
            Column {
                width: 300dp;
                on reordered(e) { moved = (e.from as I64) * 10 + (e.to as I64) + 100; }
                Row { width: 300dp; height: 40dp; ReorderHandle { width: 40dp; height: 40dp; semantics.label: "Move milk"; } }
                Row { width: 300dp; height: 40dp; ReorderHandle { width: 40dp; height: 40dp; semantics.label: "Move eggs"; } }
                Row { width: 300dp; height: 40dp; ReorderHandle { width: 40dp; height: 40dp; semantics.label: "Move bread"; } }
            }
            Text("moved={moved}")
        }
    }
}
"#;

#[test]
fn a_reorderable_list_exports_with_handles_its_script_carries_rows_by() {
    let page = export(REORDERED, false).unwrap();
    assert!(
        page.index.contains("data-reorder-handle") && page.index.contains("role=\"button\""),
        "{}",
        page.index
    );
    let script = page.script.clone().unwrap();
    assert!(script.contains(", 29, false, "), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let carry = "\nconst handles = () => [...document.querySelectorAll('[data-reorder-handle]')];\n\
        const at = (type, y) => handles()[0].dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType: 'mouse', isPrimary: true, button: type === 'pointermove' ? -1 : 0, clientX: 20, clientY: y }));\n\
        const key = (k) => document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: k }));\n\
        const first = () => handles()[0].getBoundingClientRect().top;\n\
        setTimeout(() => { const y = first() + 20; at('pointerdown', y); for (let k = 1; k <= 5; k++) at('pointermove', y + 10 * k); at('pointerup', y + 50); }, 50);\n\
        setTimeout(() => document.body.append('carried=' + document.body.textContent.includes('moved=101') + '.'), 600);\n\
        setTimeout(() => { handles()[2].focus(); key(' '); key('ArrowUp'); key('ArrowUp'); key('Enter'); }, 700);\n";
    let dom = run_in_chrome(&page, &(script + carry), "export-reordered", &[], chrome);
    assert!(
        dom.contains("carried=true."),
        "a drag carries the first row on a place: {dom}"
    );
    assert!(
        dom.contains(">moved=120<"),
        "the keyboard carries the last up: {dom}"
    );
}

const CLIPPED: &str = r#"
export component Clipped {
    state on = true;
    view {
        Column {
            Column { width: 40dp; height: 20dp; corner_radius: 4dp; clip: true; }
            Column { width: 40dp; height: 20dp; clip: on; }
        }
    }
}
"#;

#[test]
fn clip_exports_as_hidden_overflow() {
    let page = export(CLIPPED, false).unwrap();
    let all = format!("{}{}", page.index, page.styles);
    assert!(all.contains("overflow: hidden"), "{all}");
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.clip("), "{script}");
}

const POINTED: &str = r#"
export component Pointed {
    state busy = false;
    view {
        Column {
            Column { width: 40dp; height: 20dp; cursor: pointer; }
            Column { width: 40dp; height: 20dp; cursor: if busy { Cursor::wait } else { Cursor::resize_col }; }
        }
    }
}
"#;

#[test]
fn a_cursor_exports_as_the_css_cursor() {
    let page = export(POINTED, false).unwrap();
    let all = format!("{}{}", page.index, page.styles);
    assert!(all.contains("cursor: pointer"), "{all}");
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.cursor("),
        "a changing cursor is set as it changes"
    );
}

const NOTED: &str = r#"
export component Noted {
    state loud = false;
    view {
        Column {
            Text {
                font_style: italic;
                font_weight: bold;
                spans: [
                    Span { text: "a<b " },
                    Span { text: "x", color: Option::Some(#ff0000), underline: true },
                    Span { text: "2", font_size: Option::Some(75%), raise: Option::Some(0.5em) },
                ];
            }
            Text { spans: [Span { text: "now", underline: loud }]; on click { loud = !loud; } }
        }
    }
}
"#;

#[test]
fn a_text_s_spans_weight_and_slant_export_as_styled_spans() {
    let page = export(NOTED, false).unwrap();
    let all = format!("{}{}", page.index, page.styles);
    assert!(all.contains("font-style: italic"), "{all}");
    assert!(all.contains("font-weight: 700"), "{all}");
    assert!(all.contains("a&lt;b "), "piece text is escaped: {all}");
    assert!(
        all.contains("text-decoration-line: underline"),
        "a piece's lines: {all}"
    );
    assert!(all.contains("vertical-align: 0.5em"), "{all}");
    assert!(
        all.contains("font-size: 0.75em"),
        "a `%` size is of the text's: {all}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.spans("),
        "pieces that change are rebuilt as they change"
    );
}

const LINKED: &str = r#"
export component Doc {
    state followed = 0;
    view {
        Column {
            Text { spans: [Span { text: "see " }, Span { text: "docs", link: Option::Some("/a?b&c") }]; }
            Text {
                spans: [Span { text: "site", link: Option::Some("https://viso.dev") }];
                on link(e) { followed += 1; }
            }
        }
    }
}
"#;

#[test]
fn a_span_s_link_exports_as_an_anchor_and_on_link_hears_its_clicks() {
    let still = LINKED.replace("on link(e) { followed += 1; }", "");
    let page = export(&still, true).unwrap();
    assert!(
        page.index.contains(r#"<a href="/a?b&amp;c""#),
        "a constant link is an escaped anchor: {}",
        page.index
    );
    let page = export(LINKED, false).unwrap();
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("route === 19"),
        "a link's clicks reach `on link`"
    );
}

const SELECTABLE: &str = r#"
export component Note {
    state pick = false;
    view {
        Column {
            Text("always") { selectable: true }
            Text("sometimes") { selectable: pick; on click { pick = !pick; } }
        }
    }
}
"#;

#[test]
fn a_selectable_text_exports_as_one_the_browser_lets_select() {
    let page = export(SELECTABLE, false).unwrap();
    assert!(
        page.styles.contains("user-select: none"),
        "other text is not"
    );
    assert!(page.index.contains("vx-selectable"), "{}", page.index);
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.selectable("),
        "a changing one follows its state"
    );
}

const LOGIN: &str = r#"

export component Login {
    state hidden = true;
    view {
        Column {
            TextInput { width: 100dp; height: 20dp; placeholder: "Password"; secure: true; }
            TextInput { width: 100dp; height: 20dp; placeholder: "Name"; secure: hidden; }
            CheckBox("Remember") { width: 20dp; height: 20dp }
        }
    }
}
"#;

#[test]
fn a_field_s_placeholder_and_masking_and_a_check_s_caption_export() {
    let page = export(LOGIN, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains("type=\"password\" placeholder=\"Password\""),
        "{index}"
    );
    assert!(index.contains("placeholder=\"Name\""), "{index}");
    assert!(
        index.contains("type=\"checkbox\" aria-label=\"Remember\""),
        "{index}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.secure(e[0], f"), "{script}");
}

const NOTES: &str = r#"
export component Notes {
    state lines = true;
    view {
        Column {
            TextInput { width: 100dp; height: 40dp; value: "a"; multiline: true; }
            TextInput { width: 100dp; height: 20dp; multiline: true; secure: true; }
            TextInput { width: 100dp; height: 20dp; multiline: lines; }
        }
    }
}
"#;

#[test]
fn a_multi_line_field_exports_as_a_textarea_and_one_that_turns_multi_line_cannot() {
    let findings = export(NOTES, false).unwrap_err();
    assert!(
        findings
            .iter()
            .any(|(need, at, message)| *need == Need::Unsupported
                && at == "lines"
                && message.contains("holds lines")),
        "{findings:#?}"
    );
    let page = export(&NOTES.replace("multiline: lines;", ""), false).unwrap();
    let index = &page.index;
    assert!(index.contains(">a</textarea>"), "{index}");
    assert_eq!(
        index.matches("<textarea").count(),
        1,
        "a secure field holds one line: {index}"
    );
}

const AMOUNTS: &str = r#"
export component Amounts {
    state kind = InputKind::digits;
    view {
        Column {
            TextInput { width: 100dp; height: 20dp; input: decimal; max_length: 8; }
            TextInput { width: 100dp; height: 20dp; input: email; }
            TextInput { width: 100dp; height: 20dp; input: kind; }
        }
    }
}
"#;

#[test]
fn what_a_field_holds_exports_as_its_keyboard_and_pattern() {
    let page = export(AMOUNTS, false).unwrap();
    let index = &page.index;
    assert!(index.contains(r#"inputmode="decimal""#), "{index}");
    assert!(index.contains(r#"pattern="-?[0-9]*[.]?[0-9]*""#), "{index}");
    assert!(index.contains(r#"maxlength="8""#), "{index}");
    assert!(index.contains(r#"inputmode="email""#), "{index}");
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.kind("),
        "a changing kind is kept current"
    );
}

const FILLS: &str = r#"
export component Login {
    state hint: Option<Autofill> = Some(Autofill::username);
    view {
        Column {
            TextInput { width: 100dp; height: 20dp; autofill: new_password; secure: true; }
            TextInput { width: 100dp; height: 20dp; autofill: hint; }
        }
    }
}
"#;

#[test]
fn what_a_field_may_be_filled_with_exports_as_its_autocomplete() {
    let page = export(FILLS, false).unwrap();
    let index = &page.index;
    assert!(index.contains(r#"autocomplete="new-password""#), "{index}");
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.fill("),
        "a changing hint is kept current"
    );
}

#[test]
fn a_refused_field_exports_as_aria_invalid() {
    let page = export(
        r#"
export component Refused {
    state bad = false
    view {
        Column {
            TextInput { width: 100dp; height: 20dp; invalid: true }
            TextInput { width: 100dp; height: 20dp; invalid: bad }
        }
    }
}
"#,
        false,
    )
    .unwrap();
    assert!(
        page.index.contains(r#"aria-invalid="true""#),
        "{}",
        page.index
    );
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.invalid("),
        "a changing one is kept current"
    );
}

const VOLUME: &str = r#"
export component Volume {
    state volume: F64 = 2.5;
    view {
        Column {
            NumberField {
                width: 100dp;
                height: 20dp;
                value: volume;
                min: 0.0;
                max: 10.0;
                step: 0.5;
                on changed(e) { volume = e.value; }
            }
            NumberField { width: 100dp; height: 20dp; min: 0.0; max: 99.0; }
        }
    }
}
"#;

#[test]
fn a_number_field_exports_as_a_spin_button_that_steps() {
    let page = export(VOLUME, false).unwrap();
    let index = &page.index;
    assert!(index.contains(r#"role="spinbutton""#), "{index}");
    assert!(index.contains(r#"inputmode="decimal""#), "{index}");
    assert!(index.contains(r#"aria-valuemin="0.0""#), "{index}");
    assert!(index.contains(r#"aria-valuemax="10.0""#), "{index}");
    assert!(index.contains(r#"data-step="0.5""#), "{index}");
    assert!(
        index.contains(r#"pattern="[0-9]*""#),
        "whole and unsigned: {index}"
    );
    assert!(
        index.contains(r#"aria-valuemax="99" data-step="1" data-places="0" value="0""#),
        "no number shows its origin: {index}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.number("), "the number is kept current");
}

const COUNTER: &str = r#"
export component Counter {
    state count = 0;
    view {
        Column {
            Text("{count}") { width: 100dp; height: 20dp }
            Button("Add") {
                width: 100dp;
                height: 32dp;
                on click { count += 1; }
            }
        }
    }
}
"#;

#[test]
fn static_refuses_what_changes_at_its_place() {
    let findings = export(COUNTER, true).unwrap_err();
    let needs: Vec<_> = findings
        .iter()
        .map(|(n, at, _)| (*n, at.as_str()))
        .collect();
    assert_eq!(
        needs,
        [
            (Need::Dynamic, "\"{count}\""),
            (Need::Dynamic, "on click { count += 1; }"),
        ],
        "{findings:#?}"
    );
}

#[test]
fn what_changes_is_driven_by_the_page_script() {
    let page = export(COUNTER, false).unwrap();
    let script = page.script.as_deref().unwrap();
    assert!(
        page.index
            .contains("<script src=\"app.js\" defer></script>")
    );
    assert!(
        script.starts_with("// Generated from Viso source."),
        "{script}"
    );
    assert!(script.contains("let S = [0n];"), "{script}");
    // The text re-evaluates only when `count` changes.
    assert!(
        script.contains("u.push([[0], () => P.text(e[0], f"),
        "{script}"
    );
    assert!(
        script.contains("on(e[1], 0, false, 14, (p) => f"),
        "{script}"
    );
    assert!(script.contains("$.ck(\"i64\", "), "{script}");
    assert!(script.ends_with("start(m0);\n})();\n"));
}

const REGIONS: &str = r#"
export component Todo {
    state items: List<String> = ["a", "b"];
    state open = true;
    view {
        Column {
            if open {
                Text("Open") { width: 100dp; height: 20dp }
            } else {
                Text("Closed") { width: 100dp; height: 20dp }
            }
            for item in items key item {
                Text(item) { width: 100dp; height: 20dp }
            }
        }
    }
}
"#;

#[test]
fn regions_mount_from_templates() {
    let findings = export(REGIONS, true).unwrap_err();
    assert!(
        findings.iter().all(|(need, at, _)| *need == Need::Dynamic
            && (at.starts_with("if") || at.starts_with("for"))),
        "{findings:#?}"
    );
    let page = export(REGIONS, false).unwrap();
    assert!(
        page.index.contains(
            "<template data-v><template><span class=\"vx-text s1\">Open</span></template>\
             <template><span class=\"vx-text s1\">Closed</span></template></template>"
        ),
        "{}",
        page.index
    );
    let script = page.script.unwrap();
    assert!(script.contains("{ k: 0, sel: (sc) => f"), "{script}");
    assert!(script.contains("{ k: 2, items: (sc) => f"), "{script}");
    assert!(
        script.contains("r.push(region(e[0], G[0], sc, m));"),
        "{script}"
    );
    // The text of each item reads its binding.
    assert!(script.contains("P.text(e[0], f"), "{script}");
}

#[test]
fn a_virtual_list_is_a_list_of_its_rows() {
    let page = export(
        "export component Feed {
            state items = [1, 2, 3];
            view {
                VirtualList {
                    width: 200dp;
                    height: 100dp;
                    for i in items key i {
                        Column { width: 200dp; height: 20dp; Button(\"go\") }
                    }
                }
            }
        }",
        false,
    )
    .unwrap();
    assert!(page.index.contains("role=\"list\""), "{}", page.index);
    assert!(
        page.index.contains("role=\"listitem\"><button"),
        "{}",
        page.index
    );
    assert!(!page.index.contains("<button role="), "{}", page.index);
}

#[test]
fn a_shader_has_no_html_form() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/10-custom-shader");
    let source = std::fs::read_to_string(example.join("src/ripples.vs")).unwrap();
    let findings = export_in(&source, Some(&example.join("assets")), false).unwrap_err();
    assert!(
        findings
            .iter()
            .any(|(need, at, message)| *need == Need::GpuOnly
                && at.starts_with("ShaderView")
                && message.contains("shader")),
        "{findings:#?}"
    );
}

#[test]
fn a_paint_has_no_html_form() {
    let source = "shader Glow {
    instance strength: F32;
    texture picture: Texture2D<Vec4F32>;
    sampler smooth: Sampler;
    fragment() -> Vec4F32 {
        return sample(picture, smooth, uv) * strength;
    }
}
export component Card {
    view { Text(\"hi\") { paint: Glow { strength: 0.5 }; } }
}";
    let findings = export_in(source, None, false).unwrap_err();
    assert!(
        findings
            .iter()
            .any(|(need, at, message)| *need == Need::GpuOnly
                && at.starts_with("Text")
                && message.contains("`paint`")),
        "{findings:#?}"
    );
}

/// A view translated into German and Traditional Chinese beside English,
/// exported with a script or `static_only`.
fn translated(static_only: bool) -> HtmlExport {
    use viso_dsl::i18n::{CatalogFile, Messages};
    let file = |locale: &str, text: &str| CatalogFile {
        locale: locale.into(),
        path: format!("i18n/{locale}.toml"),
        text: text.into(),
    };
    let messages = Messages::compile(
        "en",
        &[
            file(
                "en",
                "[inbox]\ntitle = \"Inbox\"\nunread = \"{count, plural, one {# unread} other {# unread}}\"\n",
            ),
            file(
                "de",
                "[inbox]\ntitle = \"Posteingang\"\nunread = \"{count, plural, one {# ungelesen} other {# ungelesene}}\"\n",
            ),
            file("zh-Hant", "inbox = { title = \"收件匣\" }\n"),
        ],
    );
    let profile = TargetProfile {
        messages: Some(Rc::new(messages)),
        ..TargetProfile::default()
    };
    let source = "import viso::i18n::{tr};\nexport component Inbox {\n    view {\n        Column {\n            Text(tr(\"inbox.title\"))\n            Text(tr(\"inbox.unread\", count: 1))\n        }\n    }\n}\n";
    let compiled = compile_file_for(source, &origin(), Natives::standard(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    html(&compiled, &options(static_only)).unwrap()
}

#[test]
fn a_page_ships_every_locale_and_speaks_its_readers() {
    // A page with no script is written in the source's language.
    let fixed = translated(true);
    assert!(fixed.script.is_none());
    assert!(fixed.index.contains(">Inbox<"), "{}", fixed.index);
    assert!(fixed.index.contains(">1 unread<"), "{}", fixed.index);

    let page = translated(false);
    let script = page.script.expect("translated text is the script's");
    assert!(
        script.contains("Ls: [\"en\", \"de\", \"zh-Hant\"]"),
        "{script}"
    );
    assert!(script.contains("settle(T);"), "{script}");
    assert!(
        !page.index.contains(">Inbox<"),
        "the reader's language is not known when the page is written: {}",
        page.index
    );
    // The page script's messages, read as a browser in each language would.
    let Ok(node) = which("node") else {
        eprintln!("no `node` on PATH: the locale choice is not run");
        return;
    };
    let messages = script
        .lines()
        .find(|line| line.starts_with("const T = "))
        .expect("the messages");
    for (languages, title, unread) in [
        ("[\"de-AT\", \"en\"]", "Posteingang", "1 ungelesen"),
        ("[\"zh-TW\"]", "收件匣", "1 unread"),
        ("[\"fr-FR\", \"de\"]", "Posteingang", "1 ungelesen"),
        ("[\"fr-FR\"]", "Inbox", "1 unread"),
    ] {
        let program = format!(
            "{}\n{messages}\nObject.defineProperty(globalThis, \"navigator\", {{ value: {{ languages: {languages} }}, configurable: true }});\nsettle(T);\n\
             console.log(T.L + \"|\" + translate(T, \"inbox.title\", []) + \"|\" + translate(T, \"inbox.unread\", [1n]));\n",
            include_str!("../src/export/values.js")
        );
        let out = std::process::Command::new(&node)
            .args(["-e", &program])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let fields: Vec<&str> = said.trim().split('|').collect();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fields[1..], [title, unread], "{languages}: {said}");
    }
}

#[test]
fn a_page_writes_dates_and_times_as_its_reader_does() {
    use viso_dsl::i18n::{CatalogFile, Messages};
    let messages = Messages::compile(
        "en",
        &[CatalogFile {
            locale: "en".into(),
            path: "i18n/en.toml".into(),
            text: "when = \"{at, date, full}, {at, time, short}; {d, date, short}; {n, number, integer}\"\n".into(),
        }],
    );
    let profile = TargetProfile {
        messages: Some(Rc::new(messages)),
        ..TargetProfile::default()
    };
    let source = "import viso::i18n::{tr};\nexport component Agenda {\n    state day = Date { year: 2026, month: 10, day: 26 };\n    view { Text(tr(\"when\", at: DateTime { date: day, time: Time { hour: 16, minute: 5 } }, d: day, n: 2.5)) }\n}\n";
    let compiled = compile_file_for(source, &origin(), Natives::standard(), profile);
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let script = html(&compiled, &options(false))
        .unwrap()
        .script
        .expect("a script");
    assert!(script.contains("[5, 0, \"full\"]"), "{script}");
    let Ok(node) = which("node") else {
        eprintln!("no `node` on PATH: the formats are not run");
        return;
    };
    let messages = script
        .lines()
        .find(|line| line.starts_with("const T = "))
        .expect("the messages");
    for (languages, said) in [
        (
            "[\"en-US\"]",
            "Monday, October 26, 2026, 4:05\u{202f}PM; 10/26/26; 2",
        ),
        (
            "[\"de-DE\"]",
            "Montag, 26. Oktober 2026, 16:05; 26.10.26; 2",
        ),
    ] {
        let program = format!(
            "{}\n{messages}\nObject.defineProperty(globalThis, \"navigator\", {{ value: {{ languages: {languages} }}, configurable: true }});\nsettle(T);\n\
             const d = {{ t: 0, f: [2026n, 10n, 26n] }};\n\
             console.log(translate(T, \"when\", [{{ t: 0, f: [d, {{ t: 0, f: [16n, 5n, 0n] }}] }}, d, 2.5]));\n",
            include_str!("../src/export/values.js")
        );
        let out = std::process::Command::new(&node)
            .args(["-e", &program])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Browsers' ICU differs in the space before a day period.
        let spaced = |t: &str| t.replace(['\u{202f}', '\u{a0}'], " ");
        assert_eq!(
            spaced(String::from_utf8_lossy(&out.stdout).trim()),
            spaced(said),
            "{languages}"
        );
    }
}

fn which(program: &str) -> Result<std::path::PathBuf, ()> {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(program))
                .find(|path| path.is_file())
        })
        .ok_or(())
}

/// Tasks, effects, a resource and components a region mounts, each with
/// states of its own: everything the page runs as it opens, with no input.
const RUNNING: &str = include_str!("sources/running.vs");

#[test]
fn a_page_runs_its_tasks_effects_and_resources() {
    let page = export(RUNNING, false).unwrap();
    let script = page.script.clone().expect("what runs is the script's");
    assert!(script.contains("async function"), "{script}");
    assert!(script.contains("await $.sleep(tk, "), "{script}");
    assert!(script.contains("fx(m, ["), "{script}");
    assert!(
        script.contains("const m = mount(sc, p, ["),
        "a region mounts its components' states: {script}"
    );

    let findings = export(RUNNING, true).unwrap_err();
    assert!(
        findings
            .iter()
            .any(|(need, _, message)| *need == Need::Dynamic
                && message.contains("only the page script runs")),
        "{findings:#?}"
    );

    // The page as a browser runs it.
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let dom = run_in_chrome(&page, &script, "export-running", &[], chrome);
    for shown in [
        ">log=ca2q3d5q4<",
        ">runs=2<",
        ">item=b<",
        ">item=bb<",
        ">y=12<",
        ">tally=pp<",
        ">tally=rp<",
    ] {
        assert!(dom.contains(shown), "{shown} in {dom}");
    }
    for gone in [">item=a<", ">x=", ">tally=rr<"] {
        assert!(!dom.contains(gone), "{gone} in {dom}");
    }
}

fn chrome() -> Option<std::path::PathBuf> {
    let mac = Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    if mac.is_file() {
        return Some(mac.to_path_buf());
    }
    ["google-chrome", "chromium", "chromium-browser"]
        .into_iter()
        .find_map(|name| which(name).ok())
}

/// Components reading where they sit (`env.size_class` under adaptive
/// scopes, `env.constraints`) beside the window's fields, one of them in a
/// region.
const ADAPTIVE: &str = include_str!("sources/adaptive.vs");

#[test]
fn a_page_follows_the_browsers_environment() {
    let page = export(ADAPTIVE, false).unwrap();
    let script = page
        .script
        .clone()
        .expect("the environment is the script's");
    assert!(script.contains("const env = new Env(["), "{script}");
    assert!(script.contains("env.anchor(e["), "{script}");
    assert!(page.index.contains("data-scope=\"700\""), "{}", page.index);
    assert!(page.index.contains("data-root"), "{}", page.index);

    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let dom = run_in_chrome(
        &page,
        &script,
        "export-adaptive",
        &["--window-size=1000,700"],
        chrome,
    );
    for shown in [
        ">window=expanded<",
        ">landscape<",
        ">scale=1<",
        ">based=medium<",
        ">scoped=compact<",
        ">scoped max=480dp<",
        ">regional=expanded<",
        ">regional max=1000dp<",
    ] {
        assert!(dom.contains(shown), "{shown} in {dom}");
    }
}

/// `page` as headless Chrome shows it once its timers ran.
fn run_in_chrome(
    page: &HtmlExport,
    script: &str,
    name: &str,
    flags: &[&str],
    chrome: std::path::PathBuf,
) -> String {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), &page.index).unwrap();
    std::fs::write(dir.join("styles.css"), &page.styles).unwrap();
    std::fs::write(dir.join("app.js"), script).unwrap();
    let out = std::process::Command::new(chrome)
        .args([
            "--headless",
            "--disable-gpu",
            "--no-first-run",
            "--allow-file-access-from-files",
            "--virtual-time-budget=5000",
            &format!("--user-data-dir={}", dir.join("profile").display()),
            "--dump-dom",
        ])
        .args(flags)
        .arg(format!("file://{}", dir.join("index.html").display()))
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A text field bound through a converter that writes `007` as `7`.
const DIGITS: &str = r#"
import viso::text::parse_int
record Digits {}
impl TwoWayConverter<I64, String> for Digits {
    fn to_view(model: I64) -> String { return "{model}"; }
    fn to_model(view: String) -> Option<I64> { return parse_int(view); }
}
export component Field {
    state amount = 0;
    view {
        Column {
            TextInput { bind value <=> amount using Digits; }
            Text("={amount}")
        }
    }
}
"#;

#[test]
fn a_converted_text_field_keeps_the_text_typed_on_the_page() {
    let page = export(DIGITS, false).unwrap();
    let script = page.script.clone().expect("the field is the script's");
    assert!(script.contains(".$echo = (t) =>"), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let typed = format!(
        "{script}\nsetTimeout(() => {{\n  const f = document.querySelector(\"input\");\n  f.value = \"007\";\n  f.dispatchEvent(new Event(\"input\", {{ bubbles: true }}));\n  setTimeout(() => {{ document.body.dataset.typed = f.value; }}, 100);\n}}, 200);\n"
    );
    let dom = run_in_chrome(&page, &typed, "export-echo", &[], chrome);
    assert!(dom.contains(">=7<"), "the state takes to_model's 7: {dom}");
    assert!(
        dom.contains("data-typed=\"007\""),
        "the text typed stands: {dom}"
    );
}

#[test]
fn a_style_on_a_component_node_exports_its_inputs_choice() {
    let source = r#"
component Chip {
    @styleable
    input tint: Color = #000000;
    @selector
    state open = false;
    view {
        Text { width: 20dp; height: 20dp; background: tint; on click { open = !open; } }
    }
}
style Lit for Chip { tint: #102030; when open { tint: #ff0000; } }
export component C { view { Column { Chip { styles: [Lit]; } } } }
"#;
    let page = export(source, false).expect("exports");
    let script = page.script.expect("a script");
    assert!(
        page.styles.contains("background: var(--v1-background)"),
        "{}",
        page.styles
    );
    assert!(
        script.contains("u.push([[0], () => P.vfill(e[0]"),
        "the tint follows `open`: {script}"
    );
}

#[test]
fn a_node_that_wears_no_focus_ring_exports_without_the_browser_s_outline() {
    const RINGS: &str = r#"
export component Rings {
    state plain = true;
    view {
        Column {
            Button("Own") { focus_ring: false }
            Button("Bound") { focus_ring: plain; on click { plain = false; } }
        }
    }
}
"#;
    let page = export(RINGS, false).unwrap();
    assert!(page.index.contains("outline: none"), "{}", page.index);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.ring(e["), "{script}");
}

#[test]
fn an_access_key_exports_as_the_element_s_accesskey() {
    const KEYS: &str = r#"
export component Keys {
    state key = "o";
    view {
        Column {
            Button("Save") { access_key: "s" }
            Button("Open") { access_key: key; on click { key = "p"; } }
        }
    }
}
"#;
    let page = export(KEYS, false).unwrap();
    assert!(page.index.contains(r#"accesskey="s""#), "{}", page.index);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.key(e["), "{script}");
}

#[test]
fn a_radio_group_s_caption_options_export_their_circles() {
    const RADIOS: &str = r#"
export component Sizes {
    state size: U32 = 0;
    view {
        RadioGroup {
            bind selected <=> size;
            Text("Small")
            Row { Text("Composed") }
        }
    }
}
"#;
    let page = export(RADIOS, false).unwrap();
    assert_eq!(page.index.matches("vx-radio").count(), 1, "{}", page.index);
    assert!(
        page.styles.contains(".vx-radio[aria-checked"),
        "{}",
        page.styles
    );
}

#[test]
fn a_disclosure_exports_as_details_with_its_header_as_summary() {
    const PANEL: &str = r#"
export component Panel {
    state open = false;
    view {
        Disclosure {
            bind expanded <=> open;
            Text("More")
            Text("Body")
        }
    }
}
"#;
    let page = export(PANEL, false).unwrap();
    let index = &page.index;
    assert!(index.contains("<details"), "{index}");
    assert!(
        index.contains("<summary class=\"vx-text vx-chevron s1\">More</summary>"),
        "the header is the summary, which browsers expose as its button, drawing \
         the chevron that turns with it: {index}"
    );
    let styles = &page.styles;
    assert!(
        styles.contains("details[open] > .vx-chevron::before { transform: rotate(135deg); }"),
        "{styles}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.open(e["), "{script}");
    assert!(
        script.contains(", 9, (p) =>"),
        "the toggle reports `changed`: {script}"
    );
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let turn = "\nconst turned = () => getComputedStyle(document.querySelector('summary'), '::before').transform;\n\
        setTimeout(() => { document.body.append('shut=' + turned() + '.'); document.querySelector('summary').click(); }, 200);\n\
        setTimeout(() => document.body.append('turning=' + document.getAnimations().map((a) =>\n\
          a.transitionProperty + ' ' + a.effect.getKeyframes().map((k) => k.transform).join(' to ')).join() + '.'), 250);\n";
    let dom = run_in_chrome(
        &page,
        &(script.to_owned() + turn),
        "export-chevron",
        &[],
        chrome,
    );
    assert!(
        dom.contains("shut=matrix(0.707107, 0.707107, -0.707107, 0.707107, 0, 0).")
            && dom.contains("turning=transform rotate(45deg) to rotate(135deg)."),
        "the chevron points to the end edge while shut and turns down as it opens: {dom}"
    );
}

#[test]
fn a_modal_exports_as_a_dialog_layer_and_a_toast_as_a_hidden_status() {
    const PAGE: &str = r#"
export component Page {
    state shown = false;
    view {
        Column {
            Modal {
                bind open <=> shown;
                Text("Sure?")
            }
            Toast {
                open: false;
                Text("Saved")
            }
        }
    }
}
"#;
    let page = export(PAGE, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains("<dialog class=\"vx-stack vx-layer"),
        "{index}"
    );
    assert!(
        !index.contains("role=\"dialog\""),
        "a dialog element is one: {index}"
    );
    assert!(index.contains("vx-layer vx-toast"), "{index}");
    assert!(index.contains("role=\"status\""), "{index}");
    assert!(
        index.contains(" hidden"),
        "a closed toast is hidden: {index}"
    );
    assert!(
        !index.contains("aria-live"),
        "a status speaks politely of itself: {index}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.layer(e["), "{script}");
    assert!(script.contains(", 10, (p) =>"), "{script}");
    assert!(page.styles.contains("dialog.vx-layer:not([open])"));
}

#[test]
fn a_list_in_lanes_is_a_css_grid() {
    let page = export(
        "component Board {
            view {
                VirtualList {
                    min_column: 96dp;
                    gap: 8dp;
                    column_gap: 4dp;
                    masonry: true;
                    for i in 0..20 key i {
                        Text(\"card\") { height: 40dp; sticky: i == 0 }
                    }
                }
            }
        }",
        false,
    )
    .unwrap();
    assert!(page.index.contains("vx-lanes"), "{}", page.index);
    let css = &page.styles;
    for decl in [
        "display: grid",
        "grid-template-columns: repeat(auto-fill, minmax(min(96px, 100%), 1fr))",
        "grid-template-rows: masonry",
        "row-gap: 8px",
        "column-gap: 4px",
    ] {
        assert!(css.contains(decl), "{decl} in {css}");
    }
    assert!(css.contains(".vx-lanes > [style*=\"sticky\"] { grid-column: 1 / -1; }"));
}

#[test]
fn a_page_trims_the_whitespace_the_runtime_does() {
    let Ok(node) = which("node") else {
        eprintln!("no `node` on PATH: the page's trim is not run");
        return;
    };
    let codes: Vec<u32> = (0..=0x3000).chain([0xfeff]).collect();
    let list: Vec<String> = codes.iter().map(u32::to_string).collect();
    let program = format!(
        "{}\nconsole.log([{}].map((c) => {{ const w = String.fromCharCode(c); return $.trim(w + \"x\" + w).length; }}).join(' '));\n",
        include_str!("../src/export/values.js"),
        list.join(",")
    );
    let out = std::process::Command::new(&node)
        .args(["-e", &program])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8_lossy(&out.stdout);
    let lengths: Vec<usize> = said.trim().split(' ').map(|n| n.parse().unwrap()).collect();
    assert_eq!(lengths.len(), codes.len());
    for (&code, &js) in codes.iter().zip(&lengths) {
        let Some(c) = char::from_u32(code) else {
            continue;
        };
        let rust = format!("{c}x{c}").trim().chars().count();
        assert_eq!(js, rust, "U+{code:04X}");
    }
}

#[test]
fn a_page_eases_as_the_runtime_does() {
    let Ok(node) = which("node") else {
        eprintln!("no `node` on PATH: the page's curves are not run");
        return;
    };
    let program = format!(
        "{}\nconst out = [];\nfor (let tag = 0; tag < 34; tag++) for (let k = 0; k <= 40; k++) out.push(curveAt(tag, k / 40));\nconsole.log(out.join(' '));\nconsole.log(easing(2n));\nconsole.log(easing({{ t: 34, f: [0.2, 0, 1.4, 1] }}));\nfor (const f of [[300, 10, 1], [157.9, 25.1, 1], [100, 40, 2], [100, 0, 1]]) {{ const e = {{ t: 35, f }}; const [w, z] = springOf(e); const xs = [spring(e)[1]]; for (let i = 0; i <= 20; i++) xs.push(1 - springAt(w, z, i / 40)[0]); console.log(xs.join(' ')); }}\n",
        include_str!("../src/export/easing.js")
    );
    let out = std::process::Command::new(&node)
        .args(["-e", &program])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let mut lines = said.lines();
    let values: Vec<f32> = lines
        .next()
        .unwrap()
        .split(' ')
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(values.len(), 34 * 41);
    for tag in 0..34u32 {
        let curve = viso_math::Easing::named(tag).unwrap();
        for k in 0..=40 {
            let js = values[tag as usize * 41 + k];
            let rust = curve.apply(k as f32 / 40.0);
            assert!(
                (js - rust).abs() < 1e-4,
                "{curve:?} at {k}/40: {js} vs {rust}"
            );
        }
    }
    assert!(lines.next().unwrap().starts_with("linear(0, "));
    assert_eq!(lines.next(), Some("cubic-bezier(0.2, 0, 1, 1)"));
    for (k, c, m) in [
        (300.0, 10.0, 1.0),
        (157.9, 25.1, 1.0),
        (100.0, 40.0, 2.0),
        (100.0, 0.0, 1.0),
    ] {
        let spring = viso_math::Spring::new(k, c, m);
        let js: Vec<f32> = lines
            .next()
            .unwrap()
            .split(' ')
            .map(|v| v.parse().unwrap())
            .collect();
        let settle = spring.settle_time(1e-3);
        assert!(
            (js[0] - settle).abs() < settle * 1e-3,
            "{spring:?}: {} vs {settle}",
            js[0]
        );
        for i in 0..=20 {
            let rust = spring.step(i as f32 / 40.0);
            assert!(
                (js[i + 1] - rust).abs() < 1e-4,
                "{spring:?} at {i}/40: {} vs {rust}",
                js[i + 1]
            );
        }
    }
}

#[test]
fn a_navigation_stack_exports_its_pages_folded_but_one_and_turns_them_with_web_animations() {
    const STACK: &str = r#"
export component Pages {
    state page: U32 = 0;
    view {
        NavigationStack {
            width: 200dp;
            height: 100dp;
            page_transition: PageTransition::shared_axis;
            bind current <=> page;
            Button("Next") { width: 40dp; height: 20dp; on click { page = 1; } }
            Text("Second")
        }
    }
}
"#;
    let page = export(STACK, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains("role=\"navigation\"") || index.contains("<nav"),
        "{index}"
    );
    assert!(index.contains("data-turn=\"2\""), "{index}");

    assert!(
        page.styles
            .contains("[data-vx-away] { display: none !important; }")
    );
    let script = page.script.clone().unwrap();
    assert!(script.contains("P.page(e["), "{script}");
    assert!(
        script.contains(", 22, false, 13, (p) =>"),
        "the stack hears its back gesture: {script}"
    );
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    // Headless Chrome's virtual time does not run an animation's timeline,
    // so how the pages move is read off their animations, and which pages
    // fold then: the page is dumped later, maybe once they have landed.
    let turn = "\nsetTimeout(() => document.querySelector('button').click(), 50);\n\
        setTimeout(() => document.body.append('moved=' + document.getAnimations().map((a) =>\n\
          a.effect.getKeyframes().map((k) => k.transform + '/' + k.opacity).join(' ') + '|' + a.effect.getTiming().duration\n\
        ).join(';') + '. away=' + document.querySelectorAll('[data-vx-away]').length + '!'), 100);\n";
    let still = run_in_chrome(&page, &script, "export-pages-still", &[], chrome.clone());
    assert_eq!(
        still.matches("data-vx-away").count(),
        1,
        "the page it does not show folds: {still}"
    );
    let dom = run_in_chrome(&page, &(script + turn), "export-pages", &[], chrome);
    assert!(
        dom.contains("moved=translateX(30px)/0 translateX(0px)/1|300;translateX(0px)/1 translateX(-30px)/0|300."),
        "the arriving page moves in, the leaving one out: {dom}"
    );
    assert!(
        dom.contains(" away=0!"),
        "both pages show as they move: {dom}"
    );
}

#[test]
fn a_hero_exports_its_tag_and_flies_between_the_pages() {
    const HEROES: &str = r#"
export component Pages {
    state page: U32 = 0;
    view {
        NavigationStack {
            width: 400dp;
            height: 300dp;
            page_transition: PageTransition::fade;
            bind current <=> page;
            Button("Open") { width: 40dp; height: 40dp; hero: "card"; on click { page = 1; } }
            Text("Card") { width: 80dp; height: 80dp; hero: "card" }
        }
    }
}
"#;
    let page = export(HEROES, false).unwrap();
    assert_eq!(
        page.index.matches("data-hero=\"card\"").count(),
        2,
        "{}",
        page.index
    );
    let script = page.script.clone().unwrap();
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let turn = "\nsetTimeout(() => document.querySelector('button').click(), 50);\n\
        setTimeout(() => document.body.append('flights=' + document.getAnimations().map((a) =>\n\
          a.effect.getKeyframes().map((k) => k.transform && k.transform.includes('scale(0.5)') ? 'fly' : k.opacity).join(' ')\n\
        ).join(';') + '.'), 100);\n";
    let dom = run_in_chrome(&page, &(script + turn), "export-heroes", &[], chrome);
    assert!(
        dom.contains(";fly ;0 0."),
        "the arriving hero flies from the other's place at its scale, which hides: {dom}"
    );
}

const CARRIED: &str = r#"
export component Board {
    state taken = "";
    state kind: U32 = 9;
    state enters = 0;
    state ended: Option<DropOperation> = None;
    view {
        Column {
            Stack {
                width: 100dp;
                height: 40dp;
                drag: "7";
                drag_kind: "card";
                on drop_end(e) { ended = e.operation; }
                DragPreview { Column { width: 100dp; height: 40dp; } }
            }
            Column {
                width: 300dp;
                height: 100dp;
                drop_accepts: ["text", "card"];
                drop_operation: DropOperation::copy;
                on drop_enter(e) { enters += 1; }
                on drop(e) { taken = e.text; kind = e.kind; }
            }
            Text("taken={taken} kind={kind} enters={enters} ended={ended == Some(DropOperation::copy)}")
        }
    }
}
"#;

#[test]
fn a_drag_source_and_a_drop_target_export_to_the_browser_s_drag_and_drop() {
    let page = export(CARRIED, false).unwrap();
    assert!(
        page.index.contains("data-drag=\"7\"")
            && page.index.contains("draggable=\"true\"")
            && page.index.contains("data-drag-kind=\"card\"")
            && page.index.contains("data-drop-accepts=\"text\ncard\"")
            && page.index.contains("data-drop-operation=\"1\"")
            && page.index.contains("data-drag-preview"),
        "{}",
        page.index
    );
    let script = page.script.clone().unwrap();
    assert!(script.contains("dragDrop();"), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let carry = "\nconst dt = new DataTransfer();\n\
        const on = (el, type) => { const r = el.getBoundingClientRect(); el.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: dt, clientX: r.left + 10, clientY: r.top + 10 })); };\n\
        const source = () => document.querySelector('[data-drag]');\n\
        const zone = () => document.querySelector('[data-drop-accepts]');\n\
        setTimeout(() => { on(source(), 'dragstart'); on(zone(), 'dragenter'); on(zone(), 'dragover'); }, 50);\n\
        setTimeout(() => document.body.append('over=' + zone().hasAttribute('data-viso-drop-over') + ' lifted=' + source().hasAttribute('data-viso-dragging') + '.'), 200);\n\
        setTimeout(() => { on(zone(), 'drop'); on(source(), 'dragend'); }, 300);\n";
    let dom = run_in_chrome(&page, &(script + carry), "export-carried", &[], chrome);
    assert!(
        dom.contains("over=true lifted=true."),
        "the zone takes the card's kind: {dom}"
    );
    assert!(
        dom.contains("taken=7 kind=1 enters=1 ended=true"),
        "the drop hands over its text as its kind, and the source hears it copied: {dom}"
    );
}

const PROGRESS: &str = r##"
export component Progress {
    state done: Option<F32> = Option::None;
    view {
        Column {
            ProgressBar { value: Option::Some(30.0); max: 120.0; label: "Uploading"; tint: Option::Some(#ff0000); }
            ProgressRing { label: "Syncing"; }
            ProgressBar { value: done; on click { done = Option::Some(0.5); } semantics.label: "Saving"; }
            Spinner {}
        }
    }
}
"##;

#[test]
fn progress_exports_as_a_progressbar_whose_fill_is_its_fraction() {
    let page = export(PROGRESS, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains(
            "class=\"vx-progress s1\" aria-valuemin=\"0\" aria-valuemax=\"120\" role=\"progressbar\" aria-valuenow=\"30\" aria-label=\"Uploading\""
        ),
        "{index}"
    );
    assert!(
        index.contains("class=\"vx-ring s2\" aria-valuemin=\"0\" aria-valuemax=\"1\" role=\"progressbar\" aria-label=\"Syncing\""),
        "{index}"
    );
    assert!(
        index.contains("class=\"vx-spinner s2\" role=\"progressbar\""),
        "{index}"
    );
    let css = &page.styles;
    assert!(css.contains("--vx-at: 0.25;"), "{css}");
    assert!(css.contains("color: #ff0000;"), "{css}");
    assert!(
        css.contains(".vx-progress:not([aria-valuenow])::before"),
        "{css}"
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.progress("), "{script}");
    assert!(script.contains("\"value\")"), "{script}");
}

const LINK_LABEL: &str = r##"
export component Links {
    state to: String = "https://example.org/b";
    view {
        Column {
            LinkLabel("Docs") { url: "https://example.org/docs" }
            LinkLabel("Next") { url: to; on click { to = "https://example.org/c"; } }
        }
    }
}
"##;

#[test]
fn a_link_label_exports_as_an_anchor_to_its_url() {
    let page = export(LINK_LABEL, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains("<a class=\"vx-text vx-link")
            && index.contains("href=\"https://example.org/docs\""),
        "{index}"
    );
    assert!(index.contains(">Docs</a>"), "{index}");
    assert!(page.styles.contains(".vx-link {"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.href("), "{script}");
}

const PLATES: &str = r##"
export component Plates {
    state unread: Option<I32> = Option::Some(5);
    state who: String = "Grace Hopper";
    view {
        Column {
            Badge { count: Option::Some(120); }
            Badge { label: "New"; }
            Badge { count: unread; on click { unread = Option::None; } }
            Avatar { name: "Ada Lovelace"; }
            Avatar { name: who; tint: Option::Some(#ff0000); on click { who = "Alan"; } }
        }
    }
}
"##;

#[test]
fn badges_and_avatars_export_as_pills_and_circles_their_script_keeps_current() {
    let page = export(PLATES, false).unwrap();
    let index = &page.index;
    assert!(index.contains(">99+</span>"), "{index}");
    assert!(index.contains("vx-badge vx-dot"), "{index}");
    assert!(index.contains("aria-label=\"New\""), "{index}");
    assert!(index.contains(">AL</span>"), "{index}");
    assert!(
        index.contains("role=\"img\" aria-label=\"Ada Lovelace\""),
        "{index}"
    );
    let ada = viso_schema::plate::avatar_rgb("Ada Lovelace");
    assert!(
        page.styles
            .contains(&format!("background-color: #{ada:06x}")),
        "{}",
        page.styles
    );
    assert!(page.styles.contains(".vx-badge {"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.badge("), "{script}");
    assert!(script.contains("P.avatar("), "{script}");
}

const CHIPS: &str = r##"
export component Chips {
    state veggie: Bool = true;
    state tags: I32 = 2;
    state editing: Bool = false;
    view {
        Row {
            Chip { label: "Vegetarian"; bind selected <=> veggie; }
            Chip { label: "rust"; removable: true; on removed { tags = tags - 1; } }
            Chip { label: "Help"; on click { editing = !editing; } }
            Chip { label: "draft"; removable: editing; }
        }
    }
}
"##;

#[test]
fn chips_export_as_buttons_pressed_while_selected_with_a_cross_when_removable() {
    let page = export(CHIPS, false).unwrap();
    let index = &page.index;
    // The script presses the bound chip as it mounts.
    assert!(
        index.contains("type=\"button\" aria-pressed=\"false\" data-v>Vegetarian<"),
        "{index}"
    );
    assert!(!index.contains("role=\"checkbox\""), "{index}");
    assert!(
        index.contains("data-removable=\"true\" data-v>rust</button>"),
        "{index}"
    );
    assert!(index.contains(">Help</button>"), "{index}");
    assert!(page.styles.contains(".vx-chip {"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.pressed("), "{script}");
    assert!(script.contains("P.data("), "{script}");
}

const SHORTCUTS: &str = r##"
export component Shortcuts {
    state saves = 0;
    state primary = true;
    view {
        Column {
            KeyShortcut {
                chord: KeyChord { key: Key::char('s'), primary: true };
                on triggered { saves += 1; }
            }
            KeyShortcut {
                chord: KeyChord { key: Key::escape, shift: true };
                scope: ShortcutScope::window;
                on triggered { saves = 0; }
            }
            Text("saved")
        }
    }
}
"##;

#[test]
fn key_shortcuts_export_as_hidden_elements_the_page_offers_keys() {
    let page = export(SHORTCUTS, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains(r#"data-chord="primary+KeyS""#) && index.contains(" hidden"),
        "{index}"
    );
    assert!(
        index.contains(r#"data-chord="shift+Escape""#) && index.contains(r#"data-scope="window""#),
        "{index}"
    );
    let changing = SHORTCUTS.replace("primary: true", "primary: primary");
    let found = export(&changing, false).err().map(|f| format!("{f:?}"));
    assert!(
        found.is_some_and(|f| f.contains("chord changes while the page is open")),
        "a chord reading state cannot export"
    );
}

const STEPPERS: &str = r##"
export component Steppers {
    state guests: F64 = 2.0;
    view {
        Column {
            Stepper { value: 0.0; min: 0.0; max: 3.0; label: "Fixed"; }
            Stepper { bind value <=> guests; min: 1.0; max: 12.0; step: 1.0; wrap: true; }
        }
    }
}
"##;

#[test]
fn steppers_export_as_spin_buttons_their_script_steps() {
    let page = export(STEPPERS, false).unwrap();
    let index = &page.index;
    assert!(
        index.contains("role=\"spinbutton\" tabindex=\"0\" aria-valuemin=\"0\" aria-valuemax=\"3\" aria-valuenow=\"0\""),
        "{index}"
    );
    assert!(
        index.contains("class=\"vx-step vx-spent\" data-by=\"-1\">\u{2212}</button>"),
        "the minus of one at its least is spent: {index}"
    );
    assert!(index.contains("aria-label=\"Fixed\""), "{index}");
    assert!(index.contains("data-wrap=\"true\""), "{index}");
    assert!(page.styles.contains(".vx-stepper {"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.stepper("), "{script}");
}

const SEGMENTED: &str = r##"
export component Ranges {
    state range: U32 = 1;
    view {
        Column {
            SegmentedControl {
                bind selected <=> range;
                tint: Option::Some(#3366ee);
                Text("Day")
                Text("Week")
            }
        }
    }
}
"##;

#[test]
fn a_segmented_control_exports_as_a_radio_group_its_script_slides_a_thumb_in() {
    let page = export(SEGMENTED, false).unwrap();
    let index = &page.index;
    assert!(index.contains("vx-segmented"), "{index}");
    assert!(index.contains("role=\"radiogroup\""), "{index}");
    assert_eq!(index.matches("vx-segment ").count(), 2, "{index}");
    assert!(!index.contains("vx-radio"), "{index}");
    assert!(page.styles.contains("--vx-ink:"), "{}", page.styles);
    assert!(
        page.styles.contains(".vx-segmented::before {"),
        "{}",
        page.styles
    );
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.selected("), "{script}");
}

const SLIDERS: &str = r##"
export component Mixer {
    state level: F32 = 0.25;
    view {
        Column {
            Slider {
                bind value <=> level;
                axis: column;
                marks: true;
                step: Option::Some(0.25);
                tint: Option::Some(#3366ee);
            }
            Knob { min: 0.0; max: 10.0; value: 7.5; }
        }
    }
}
"##;

#[test]
fn a_slider_runs_up_tinted_and_a_knob_turns_to_its_fraction() {
    let page = export(SLIDERS, false).unwrap();
    let index = &page.index;
    assert_eq!(index.matches("type=\"range\"").count(), 2, "{index}");
    assert!(index.contains("vx-vertical"), "{index}");
    assert!(index.contains("vx-knob"), "{index}");
    assert!(page.styles.contains("--vx-ink:"), "{}", page.styles);
    assert!(page.styles.contains("--vx-at: 0.75"), "{}", page.styles);
    assert!(page.styles.contains(".vx-knob {"), "{}", page.styles);
}

const PICKERS: &str = r##"
export component Paint {
    state fill: Color = #3366ee80;
    state clear = true;
    view {
        Column {
            ColorPicker { label: "Fill"; bind value <=> fill; alpha: clear; }
            ColorPicker { value: #ff0000; alpha: false; }
        }
    }
}
"##;

#[test]
fn a_colour_picker_exports_as_a_colour_input_and_an_opacity_range() {
    let page = export(PICKERS, false).unwrap();
    let index = &page.index;
    assert_eq!(index.matches("type=\"color\"").count(), 2, "{index}");
    assert!(index.contains("value=\"#ff0000\""), "{index}");
    assert!(index.contains("role=\"group\""), "{index}");
    assert!(index.contains("aria-label=\"Fill\""), "{index}");
    // The second takes no opacity: its range is hidden.
    assert_eq!(index.matches("vx-color-alpha").count(), 2, "{index}");
    assert_eq!(index.matches(" hidden>").count(), 1, "{index}");
    assert!(page.styles.contains(".vx-color {"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.picker("), "{script}");
}

const LISTED: &str = r##"
export component Find {
    state fruit = "Cherry";
    state query = "";
    state hits: List<String> = [];
    view {
        Column {
            ComboBox {
                label: "Fruit";
                options: ["Apple", "Banana", "Cherry"];
                bind value <=> fruit;
            }
            ComboBox { label: "City"; free_text: true; placeholder: "Where"; options: ["Bern"]; }
            SearchField {
                label: "Find";
                debounce: 250ms;
                suggestions: hits;
                bind value <=> query;
                on submitted { query = ""; }
            }
        }
    }
}
"##;

#[test]
fn combo_boxes_and_search_fields_export_as_inputs_over_a_datalist() {
    let page = export(LISTED, false).unwrap();
    let index = &page.index;
    assert_eq!(index.matches("role=\"combobox\"").count(), 2, "{index}");
    assert_eq!(index.matches("type=\"search\"").count(), 1, "{index}");
    assert_eq!(index.matches("<datalist").count(), 3, "{index}");
    assert!(index.contains("value=\"Cherry\""), "{index}");
    assert!(index.contains("<option value=\"Banana\">"), "{index}");
    assert!(index.contains("aria-label=\"Fruit\""), "{index}");
    assert!(index.contains("placeholder=\"Where\""), "{index}");
    assert!(index.contains("placeholder=\"Search\""), "{index}");
    assert!(index.contains("data-free=\"true\""), "{index}");
    assert!(index.contains("data-debounce=\"250\""), "{index}");
    assert!(page.styles.contains(".vx-combo"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("P.listed("), "{script}");
}

#[test]
fn a_tiled_image_exports_as_a_repeating_background_or_mask() {
    let source = r#"
export component Patterns {
    view {
        Column {
            Image { url: "https://example.org/a.png"; fit: tile; width: 64dp; height: 64dp; }
            Image { url: "https://example.org/b.png"; fit: tile; tint: #ff0000; width: 64dp; height: 64dp; }
        }
    }
}
"#;
    let page = export_in(source, None, false).unwrap();
    assert!(!page.index.contains("<img"), "{}", page.index);
    assert!(page.index.contains("vx-pattern"), "{}", page.index);
    let styles = &page.styles;
    for want in [
        "background-image: url(\"https://example.org/a.png\")",
        "mask-image: url(\"https://example.org/b.png\")",
        "mask-repeat: repeat",
        "mask-size: auto",
        ".vx-pattern { display: block; background: 0 0 repeat; }",
    ] {
        assert!(styles.contains(want), "{want}: {styles}");
    }
}

#[test]
fn a_camera_view_exports_as_a_video_its_script_gives_the_camera_stream() {
    let source = r#"
export component Preview {
    state on = true;
    state front = true;
    view {
        Column {
            CameraView { facing: CameraFacing::back; mirror: false; on playing_changed(p) { on = p; } }
            CameraView { device: "cam-2"; bind playing <=> on; fit: fill; }
            CameraView { facing: if front { CameraFacing::front } else { CameraFacing::back }; }
        }
    }
}
"#;
    let page = export_in(source, None, false).unwrap();
    let index = &page.index;
    for want in [
        "<video",
        "vx-video",
        "data-vx-facing=\"environment\"",
        "data-vx-mirror=\"0\"",
        "data-vx-device=\"cam-2\"",
        "playsinline",
        " muted",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    assert!(page.styles.contains("object-fit: cover"), "{}", page.styles);
    assert!(page.styles.contains("object-fit: fill"), "{}", page.styles);
    let script = page.script.as_deref().unwrap();
    for want in [
        "camera(",
        "\"capture\")",
        "\"facing\")",
        "getUserMedia",
        ", 40, ",
    ] {
        assert!(script.contains(want), "{want}: {script}");
    }
    assert!(
        export_in(source, None, true).is_err(),
        "a static page captures from no camera"
    );
}

#[test]
fn a_video_exports_as_a_video_element_its_script_steers_and_hears() {
    let dir = std::env::temp_dir().join(format!("viso-export-video-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("clips")).unwrap();
    std::fs::write(
        dir.join("clips/intro.mp4"),
        include_bytes!("../../media/tests/fixtures/three.mp4"),
    )
    .unwrap();
    let source = r#"
export component Clip {
    state playing = false;
    state at = 0ms;
    state full = false;
    view {
        Column {
            Video(asset("clips/intro.mp4")) {
                width: 64dp; height: 48dp;
                controls: true;
                bind fullscreen <=> full;
                fit: cover;
                looping: true; muted: true; volume: 0.5;
                bind playing <=> playing;
                on progress(p) { at = p.position; }
            }
            Video { url: "https://example.com/live.m3u8"; playing: true; muted: true; }
        }
    }
}
"#;
    let page = export_in(source, Some(&dir), false).unwrap();
    let static_only = export_in(source, Some(&dir), true);
    std::fs::remove_dir_all(&dir).unwrap();
    let index = &page.index;
    for want in [
        "<video",
        "vx-video",
        "src=\"assets/clips/intro.mp4\"",
        "src=\"https://example.com/live.m3u8\"",
        "playsinline",
        " loop",
        " muted",
        " autoplay",
        " controls",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    assert!(page.styles.contains("object-fit: cover"), "{}", page.styles);
    assert_eq!(page.assets, ["clips/intro.mp4"]);
    let script = page.script.as_deref().unwrap();
    for want in [
        "\"volume\")",
        "\"autoplay\")",
        "\"fullscreen\")",
        ", 38, ",
        ", 40, ",
        ", 41, ",
    ] {
        assert!(script.contains(want), "{want}: {script}");
    }
    assert!(static_only.is_err(), "a static page sets no volume");
}

#[test]
fn an_image_exports_its_url_as_its_src() {
    let source = r#"
export component Photo {
    state at = "https://example.org/b.png";
    view {
        Column {
            Image { url: "https://example.org/a.png"; width: 32dp; height: 32dp; }
            Image { url: at; width: 32dp; height: 32dp; on click { at = "https://example.org/c.png"; } }
        }
    }
}
"#;
    let page = export(source, false).unwrap();
    assert!(
        page.index.contains("src=\"https://example.org/a.png\""),
        "{}",
        page.index
    );
    assert!(page.assets.is_empty());
    let script = page.script.as_deref().unwrap();
    assert!(script.contains("https://example.org/c.png"), "{script}");
}

#[test]
fn a_wrap_is_a_wrapping_flex_box() {
    let page = export(
        r#"
export component Tags {
    view {
        Wrap {
            gap: 8dp;
            row_gap: 4dp;
            Text("a") { width: 40dp; height: 20dp }
            Text("b") { width: fill; height: 20dp }
        }
    }
}
"#,
        true,
    )
    .unwrap();
    let css = &page.styles;
    assert!(
        css.contains("flex-wrap: wrap; row-gap: 4px; column-gap: 8px;"),
        "{css}"
    );
    assert!(css.contains("flex: none; width: 40px;"), "{css}");
    assert!(
        css.contains("flex: none; width: 100%;"),
        "a fill takes a line: {css}"
    );
}

#[test]
fn a_computed_reading_env_exports_into_the_environment() {
    let page = export(
        r#"
export component Roomy {
    computed roomy: Bool = env.size_class != SizeClass::Compact
    view {
        Column {
            if roomy { Text("roomy") } else { Text("tight") }
        }
    }
}
"#,
        false,
    )
    .unwrap();
    let script = page.script.as_deref().expect("a script");
    assert!(script.contains("const env = new Env(["), "{script}");
}

#[test]
fn a_view_nested_past_the_budget_is_refused_where_it_went_past() {
    // Nesting a parse refuses no source can write, so the depth comes from
    // components inlined in one another, four levels each.
    let mut source = String::from("component L0 { view { Text(\"leaf\") } }\n");
    for i in 1..=100 {
        source += &format!(
            "component L{i} {{ view {{ Column {{ Column {{ Column {{ L{} {{ }} }} }} }} }} }}\n",
            i - 1
        );
    }
    source += "export component Deep { view { L100 { } } }\n";
    // Inlining a hundred nested components recurses through the compiler,
    // which a debug build's default stack does not hold.
    let findings = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || export(&source, true).expect_err("past the budget"))
        .unwrap()
        .join()
        .unwrap();
    let budget: Vec<_> = findings
        .iter()
        .filter(|(need, ..)| *need == Need::Budget)
        .collect();
    assert_eq!(budget.len(), 1, "{findings:?}");
    assert!(budget[0].2.contains("nest deeper than 256"), "{findings:?}");
    assert!(budget[0].1.starts_with("Column"), "{findings:?}");
}

#[test]
fn meters_export_as_aria_meters_and_a_qr_code_as_an_image_carrying_its_text() {
    let page = export(
        r#"
export component Meters {
    state level: F32 = 0.5
    view {
        Column {
            LevelMeter { value: level; axis: Axis::column; label: "Input" }
            NeedleMeter { value: 30.0; label: "Speed" }
            QrCode("https://viso.dev") { }
        }
    }
}
"#,
        false,
    )
    .unwrap();
    let index = &page.index;
    assert!(index.contains("vx-level vx-upright"), "{index}");
    assert!(index.contains(r#"role="meter""#), "{index}");
    assert!(index.contains(r#"aria-valuemax="100""#), "{index}");
    assert!(index.contains(r#"aria-valuenow="30""#), "{index}");
    assert!(page.styles.contains("--vx-at: 0.3;"), "{}", page.styles);
    assert!(index.contains(r#"data-text="https://viso.dev""#), "{index}");
    assert!(index.contains(r#"aria-label="QR code""#), "{index}");
    let script = page.script.as_deref().unwrap();
    assert!(
        script.contains("P.progress("),
        "a changing level is kept current"
    );
}

const BOOKED: &str = r#"
export component Booked {
    state day: Option<Date> = Some(Date { year: 2026, month: 11, day: 12 });
    state due: Option<Date> = None;
    state at: Option<Time> = Some(Time { hour: 9, minute: 30 });
    state size: U32 = 1;
    state picks = 0;
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Calendar {
                label: "Day";
                min: Some(Date { year: 2026, month: 11, day: 3 });
                week_numbers: true;
                bind value <=> day;
                on changed(e) { picks += 1; }
            }
            DatePicker { label: "Due"; bind value <=> due; }
            TimePicker { label: "Alarm"; minute_step: 15; bind value <=> at; }
            WheelPicker { label: "Size"; options: ["S", "M", "L"]; bind selected <=> size; }
            Button("Later") { on click { day = Some(Date { year: 2026, month: 12, day: 25 }); } }
            Text("picks={picks} size={size} due={due != None} late={day == Some(Date { year: 2026, month: 11, day: 20 })} ten={at == Some(Time { hour: 10, minute: 15 })}")
        }
    }
}
"#;

#[test]
fn dates_and_a_wheel_export_as_a_drawn_month_the_page_s_date_and_time_fields_and_a_snapping_column()
{
    let page = export(BOOKED, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-calendar",
        "aria-label=\"Day\"",
        "data-min=\"2026-11-03\"",
        "data-weeks=\"true\"",
        "<input type=\"date\" class=\"vx-dated-input\" aria-label=\"Due\">",
        "<input type=\"time\" class=\"vx-dated-input\" step=\"900\" aria-label=\"Alarm\">",
        "role=\"slider\"",
        "aria-label=\"Size\"",
        "<div class=\"vx-wheel-list\"><div class=\"vx-wheel-option\">S</div><div class=\"vx-wheel-option\">M</div><div class=\"vx-wheel-option\">L</div></div>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("calendaring("), "{script}");
    assert!(script.contains("wheeling("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const cal = document.querySelector(\".vx-calendar\");\n\
         const title = () => cal.querySelector(\".vx-cal-title\").textContent;\n\
         const picked = () => cal.querySelector(\"[aria-selected=true]\")?.dataset.day;\n\
         const day = (iso) => cal.querySelector(`.vx-cal-day[data-day=\"${{iso}}\"]`);\n\
         const [date, time] = document.querySelectorAll(\".vx-dated-input\");\n\
         const wheel = document.querySelector(\".vx-wheel\");\n\
         const later = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Later\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const change = (input, value) => {{ input.value = value; input.dispatchEvent(new Event(\"change\", {{ bubbles: true }})); }};\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(title(), picked(), time.value, day(\"2026-11-02\").disabled, cal.querySelectorAll(\"th.vx-cal-week\").length); day(\"2026-11-20\").click(); }});\n\
         at(200, () => {{ log.push(picked(), said()); later.click(); }});\n\
         at(300, () => {{ log.push(title(), picked(), said()); change(date, \"2027-01-05\"); change(time, \"10:15\"); }});\n\
         at(400, () => {{ log.push(said()); wheel.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"ArrowDown\", bubbles: true }})); }});\n\
         at(500, () => {{ log.push(said(), wheel.getAttribute(\"aria-valuetext\")); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-dates", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"November 2026/2026-11-12/09:30/true/7/2026-11-20/picks=1 size=1 due=false late=true ten=false/December 2026/2026-12-25/picks=1 size=1 due=false late=false ten=false/picks=1 size=1 due=true late=false ten=true/picks=1 size=2 due=true late=false ten=true/L\""
        ),
        "{dom}"
    );
}

const STAYED: &str = r#"
export component Stayed {
    state stay: Option<DateRange> = Some(DateRange {
        start: Date { year: 2026, month: 11, day: 2 },
        end: Date { year: 2026, month: 11, day: 4 },
    });
    state trip: Option<DateRange> = None;
    state picks = 0;
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            RangeCalendar {
                label: "Stay";
                min_days: 2;
                max_days: 7;
                bind value <=> stay;
                on changed(e) { picks += 1; }
            }
            DateRangePicker { label: "Trip"; bind value <=> trip; }
            Text("picks={picks} long={stay == Some(DateRange { start: Date { year: 2026, month: 11, day: 10 }, end: Date { year: 2026, month: 11, day: 14 } })} trip={trip != None}")
        }
    }
}
"#;

#[test]
fn date_ranges_export_as_a_banded_month_and_two_of_the_page_s_date_fields() {
    let page = export(STAYED, false).unwrap();
    let index = &page.index;
    for want in [
        "data-range=\"true\"",
        "data-min-days=\"2\"",
        "data-max-days=\"7\"",
        "vx-date-range",
        "aria-label=\"Trip\"",
        "<input type=\"date\" class=\"vx-dated-input\" data-part=\"start\" aria-label=\"Start\">",
        "<input type=\"date\" class=\"vx-dated-input\" data-part=\"end\" aria-label=\"End\">",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("calendaring("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const cal = document.querySelector(\".vx-calendar\");\n\
         const day = (n) => cal.querySelector(`.vx-cal-day[data-day=\"2026-11-${{String(n).padStart(2, \"0\")}}\"]`);\n\
         const count = (sel) => cal.querySelectorAll(sel).length;\n\
         const sel = () => count(\"[aria-selected=true]\");\n\
         const down = (n) => day(n).dispatchEvent(new PointerEvent(\"pointerdown\", {{ bubbles: true, button: 0 }}));\n\
         const over = (n) => day(n).dispatchEvent(new PointerEvent(\"pointerover\", {{ bubbles: true }}));\n\
         const [start, end] = document.querySelectorAll(\".vx-date-range > .vx-dated-input\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const change = (input, value) => {{ input.value = value; input.dispatchEvent(new Event(\"change\", {{ bubbles: true }})); }};\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(cal.querySelector(\".vx-cal-title\").textContent, sel(), count(\".vx-cal-band\")); down(10); }});\n\
         at(200, () => {{ log.push(cal.dataset.end === undefined, sel(), day(16).classList.contains(\"vx-cal-near\"), day(17).classList.contains(\"vx-cal-near\")); over(13); log.push(count(\".vx-cal-preview\")); down(14); }});\n\
         at(300, () => {{ log.push(said(), sel()); day(14).dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"ArrowRight\", shiftKey: true, bubbles: true }})); }});\n\
         at(400, () => {{ log.push(said(), cal.dataset.end); change(start, \"2026-12-01\"); change(end, \"2026-12-03\"); }});\n\
         at(500, () => {{ log.push(said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-date-ranges", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"November 2026/3/3/true/1/false/true/4/picks=1 long=true trip=false/5/picks=2 long=false trip=false/2026-11-15/picks=2 long=false trip=true\""
        ),
        "{dom}"
    );
}

const PRICED: &str = r#"
export component Priced {
    state price = ValueRange { low: 100.0, high: 300.0 };
    state moves = 0;
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            RangeSlider {
                width: 400dp;
                label: "Price";
                min: 0.0;
                max: 500.0;
                step: 10.0;
                min_gap: 50.0;
                thumb_labels: ["Min price", "Max price"];
                bind value <=> price;
                on changed(e) { moves += 1; }
            }
            RangeSlider { label: "Fit" }
            Button("Cheap") { on click { price = ValueRange { low: 0.0, high: 80.0 }; } }
            Text("moves={moves} low={price.low} high={price.high}")
        }
    }
}
"#;

#[test]
fn a_range_slider_exports_as_two_of_the_page_s_range_inputs_over_one_track() {
    let page = export(PRICED, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-range-slider",
        "role=\"group\"",
        "aria-label=\"Price\"",
        "data-min-gap=\"50\"",
        "<input type=\"range\" class=\"vx-range-thumb\" data-part=\"low\" min=\"0\" max=\"500\" step=\"10\"",
        "aria-label=\"Max price\"",
        "<input type=\"range\" class=\"vx-range-thumb\" data-part=\"high\" min=\"0\" max=\"1\" step=\"any\" value=\"1\" aria-label=\"Maximum\">",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("ranging("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const [el, fit] = document.querySelectorAll(\".vx-range-slider\");\n\
         const [lo, hi] = el.querySelectorAll(\".vx-range-thumb\");\n\
         const cheap = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Cheap\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const box = () => el.getBoundingClientRect();\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(box().width, fit.getBoundingClientRect().width, el.style.getPropertyValue(\"--vx-lo\")); lo.value = \"400\"; lo.dispatchEvent(new Event(\"input\", {{ bubbles: true }})); }});\n\
         at(200, () => {{ log.push(lo.value, said()); const b = box(); el.dispatchEvent(new PointerEvent(\"pointerdown\", {{ bubbles: true, button: 0, pointerId: 1, clientX: b.left + b.width * 0.96, clientY: b.top + b.height / 2 }})); }});\n\
         at(300, () => {{ log.push(hi.value, said()); cheap.click(); }});\n\
         at(400, () => {{ log.push(lo.value, hi.value, said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-range-slider", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"400/160/0.2/250/moves=1 low=250 high=300/480/moves=2 low=250 high=480/0/80/moves=2 low=0 high=80\""
        ),
        "{dom}"
    );
}

const KIT: &str = r#"
export component Kit {
    state stars: U32 = 2
    state page: U32 = 1
    state went = 9
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Rating { label: "Score"; clearable: true; bind value <=> stars }
            Pagination { count: 20; bind current <=> page }
            Breadcrumb { steps: ["Home", "Docs", "Guide", "Widgets", "Rating"]; max_shown: 4; on selected_changed(e) { went = e.value as I64 } }
            Button("Last") { on click { page = 20 } }
            Text("stars={stars} page={page} went={went}")
        }
    }
}
"#;

#[test]
fn a_rating_a_pagination_and_a_breadcrumb_export_as_stars_page_buttons_and_a_path() {
    let page = export(KIT, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-rating",
        "role=\"slider\"",
        "aria-label=\"Score\"",
        "data-clearable=\"true\"",
        "<span class=\"vx-star\"></span>",
        "<nav class=\"vx-flex vx-pagination",
        "data-count=\"20\"",
        "aria-label=\"Previous page\"",
        "<nav class=\"vx-flex vx-breadcrumb",
        "<button type=\"button\" class=\"vx-crumb\" data-at=\"0\">Home</button>",
        "<button type=\"button\" class=\"vx-crumb-more\" aria-label=\"Show the whole path\">…</button>",
        "<button type=\"button\" class=\"vx-crumb\" data-at=\"1\" hidden>Docs</button>",
        "<span class=\"vx-crumb-current\" aria-current=\"page\">Rating</span>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["rating(", "paging(", "crumbing("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const rate = document.querySelector(\".vx-rating\");\n\
         const lit = () => rate.querySelectorAll(\".vx-on\").length;\n\
         const star = (n) => rate.querySelectorAll(\".vx-star\")[n - 1];\n\
         const pages = document.querySelector(\".vx-pagination\");\n\
         const shown = () => [...pages.querySelectorAll(\".vx-pages > *\")].map((n) => n.getAttribute(\"aria-current\") ? `[${{n.textContent}}]` : n.textContent).join(\" \");\n\
         const crumbs = document.querySelector(\".vx-breadcrumb\");\n\
         const seen = () => [...crumbs.children].filter((n) => !n.hidden && !n.classList.contains(\"vx-crumb-sep\")).map((n) => n.textContent).join(\" \");\n\
         const last = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Last\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(lit(), shown(), seen()); star(4).click(); }});\n\
         at(200, () => {{ log.push(lit(), said()); star(4).click(); }});\n\
         at(300, () => {{ log.push(lit(), said()); rate.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"End\", bubbles: true }})); }});\n\
         at(400, () => {{ log.push(said()); pages.querySelector(\"[data-page='3']\").click(); }});\n\
         at(500, () => {{ log.push(shown(), said()); last.click(); }});\n\
         at(600, () => {{ log.push(shown(), pages.querySelector(\"[data-by='1']\").disabled, said()); crumbs.querySelector(\".vx-crumb-more\").click(); }});\n\
         at(700, () => {{ log.push(seen()); crumbs.querySelector(\"[data-at='2']\").click(); }});\n\
         at(800, () => {{ log.push(said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-small-kit", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"2/[1] 2 3 4 5 … 20/Home … Widgets Rating/4/stars=4 page=1 went=9/0/stars=0 page=1 went=9/stars=5 page=1 went=9/1 2 [3] 4 5 … 20/stars=5 page=3 went=9/1 … 16 17 18 19 [20]/true/stars=5 page=20 went=9/Home Docs Guide Widgets Rating/stars=5 page=20 went=2\""
        ),
        "{dom}"
    );
}

const NOTICES: &str = r#"
export component Notices {
    state loading = true
    state warn = false
    state shown = true
    state acted = 0
    state closed = 0
    state tried = 0
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Placeholder {
                loading: loading
                label: "Loading profile"
                Skeleton { shape: text; lines: 2; width: fit; height: fit }
                Text("Ada Lovelace")
            }
            Skeleton { shape: circle; width: 40dp; height: 40dp; look: pulse }
            Skeleton { width: fit; height: fit; look: if warn { ShimmerLook::pulse } else { ShimmerLook::wave } }
            if shown {
                Banner("Saved") {
                    message: "Changed {acted} times"
                    tone: if warn { Tone::warning } else { Tone::success }
                    action: "Undo"
                    dismissible: true
                    on triggered { acted += 1 }
                    on removed { closed += 1; shown = false }
                }
            }
            EmptyState("No mail") { glyph: "@"; message: "Nothing yet"; action: "Refresh"; on triggered { tried += 1 } }
            Button("Load") { on click { loading = false; warn = true } }
            Text("acted={acted} closed={closed} tried={tried}")
        }
    }
}
"#;

#[test]
fn skeletons_a_placeholder_a_banner_and_an_empty_state_export_as_shimmering_blocks_and_notices() {
    let page = export(NOTICES, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-placeholder",
        "data-label=\"Loading profile\"",
        "vx-skeleton",
        "data-shape=\"text\"",
        "data-fit-width",
        "<span class=\"vx-skel-line\"></span><span class=\"vx-skel-line\"></span>",
        "data-shape=\"circle\"",
        "data-look=\"pulse\"",
        "vx-empty-state",
        "role=\"group\"",
        "aria-label=\"No mail\"",
        "<span class=\"vx-notice-glyph\" aria-hidden=\"true\">@</span>",
        "<span class=\"vx-notice-title\">No mail</span>",
        "<button type=\"button\" class=\"vx-notice-action\">Refresh</button>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["placeholding(", "P.loading(", "P.notice(", "P.skeleton("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const holder = document.querySelector(\".vx-placeholder\");\n\
         const [skeleton, content] = holder.children;\n\
         const [, circle, block] = document.querySelectorAll(\".vx-skeleton\");\n\
         const banner = () => document.querySelector(\".vx-banner\");\n\
         const empty = document.querySelector(\".vx-empty-state\");\n\
         const load = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Load\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].at(-1).textContent;\n\
         const size = (n) => {{ const r = n.getBoundingClientRect(); return `${{r.width}}x${{r.height}}`; }};\n\
         const shows = (n) => getComputedStyle(n).display !== \"none\";\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(skeleton.getAttribute(\"role\"), skeleton.getAttribute(\"aria-label\"), shows(skeleton), shows(content), [...skeleton.children].map(size).join(\" \"), size(circle), size(block), block.dataset.look ?? \"wave\", banner().dataset.tone, banner().getAttribute(\"aria-live\"), banner().querySelector(\".vx-notice-message\").textContent); banner().querySelector(\".vx-notice-action\").click(); }});\n\
         at(200, () => {{ log.push(said(), banner().querySelector(\".vx-notice-message\").textContent); load.click(); }});\n\
         at(300, () => {{ log.push(shows(skeleton), shows(content), holder.getAttribute(\"aria-busy\"), block.dataset.look, banner().dataset.tone, banner().getAttribute(\"aria-live\")); banner().querySelector(\".vx-notice-close\").click(); }});\n\
         at(400, () => {{ log.push(said(), banner() === null); empty.querySelector(\".vx-notice-action\").click(); }});\n\
         at(500, () => {{ log.push(said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-notices", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"progressbar/Loading profile/true/false/200x12 120x12/40x40/120x16/wave/success/polite/Changed 0 times/acted=1 closed=0 tried=0/Changed 1 times/false/true//pulse/warning/assertive/acted=1 closed=1 tried=0/true/acted=1 closed=1 tried=1\""
        ),
        "{dom}"
    );
}

const RAIL: &str = r#"
export component Rail {
    state delivered = false
    state glyph = IconName::plus
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Timeline {
                events: [
                    TimelineEntry { title: "Ordered", time: "Mon 9:12", state: TimelineState::done },
                    TimelineEntry { title: "Shipped", detail: "In transit", state: TimelineState::current },
                    TimelineEntry { title: "Delivered", state: if delivered { TimelineState::done } else { TimelineState::pending } },
                ]
            }
            Row {
                gap: 8dp;
                Icon(check) { semantics.label: "Done" }
                Icon(more) { width: 32dp; height: 32dp; tint: #e64980 }
                Icon(glyph) { semantics.label: "Changing" }
            }
            Button("Deliver") { on click { delivered = true; glyph = IconName::minus } }
        }
    }
}
"#;

#[test]
fn a_timeline_and_icons_export_as_a_list_on_a_rail_and_inline_svgs() {
    let page = export(RAIL, false).unwrap();
    let index = &page.index;
    for want in [
        "<ol class=\"vx-flex vx-timeline",
        "aria-label=\"Timeline\"",
        "<svg class=\"vx-leaf vx-icon",
        "viewBox=\"0 0 16 16\"",
        "<path d=\"M3.5 8.5 L6.5 11.5 L12.5 4.5\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    assert!(page.styles.contains("--vx-icon-ink:"), "{}", page.styles);
    let script = page.script.clone().unwrap();
    for want in ["P.timeline(", "P.icon("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const rail = document.querySelector(\".vx-timeline\");\n\
         const entries = () => [...rail.querySelectorAll(\".vx-tl-entry\")].map((li) => `${{li.dataset.state}}:${{li.querySelector(\".vx-tl-title\").textContent}}`).join(\" \");\n\
         const lines = () => [...rail.querySelectorAll(\".vx-tl-line\")].map((n) => getComputedStyle(n).display !== \"none\").join(\" \");\n\
         const [done, more, changing] = document.querySelectorAll(\".vx-icon\");\n\
         const size = (n) => {{ const r = n.getBoundingClientRect(); return `${{r.width}}x${{r.height}}`; }};\n\
         const deliver = [...document.querySelectorAll(\"button\")].find((b) => b.textContent === \"Deliver\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(entries(), lines(), size(done), size(more), getComputedStyle(more).color, more.querySelector(\"path\").getAttribute(\"fill\"), changing.querySelector(\"path\").getAttribute(\"d\")); deliver.click(); }});\n\
         at(200, () => {{ log.push(entries(), changing.querySelector(\"path\").getAttribute(\"d\")); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-rail", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"done:Ordered current:Shipped pending:Delivered/true true false/16x16/32x32/rgb(230, 73, 128)/currentColor/M8 3.5 L8 12.5 M3.5 8 L12.5 8/done:Ordered current:Shipped done:Delivered/M3.5 8 L12.5 8\""
        ),
        "{dom}"
    );
}

const FAQ: &str = r#"
fn said(at: Option<U32>) -> String {
    if at == None { "none" } else if at == Some(0) { "0" } else if at == Some(1) { "1" } else { "2" }
}

export component Faq {
    state open: Option<U32> = None
    state other: Option<U32> = Some(0)
    state topics = ["Billing", "Privacy"]
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Accordion {
                bind open <=> open
                Disclosure { Text("Shipping"); Text("Two to five days.") }
                Disclosure { Text("Returns"); Text("Thirty days.") }
                Disclosure { Text("Warranty"); Text("Two years.") }
            }
            Accordion {
                bind open <=> other
                for topic in topics key topic {
                    Disclosure { Text(topic); Text("About {topic}.") }
                }
            }
            Text("{said(open)} {said(other)}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn an_accordion_exports_as_details_sharing_a_name_that_report_the_one_open() {
    let page = export(FAQ, false).unwrap();
    let index = &page.index;
    for want in ["vx-accordion", "<details", "<summary"] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["sectioning(", "P.sections("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const [first, second] = document.querySelectorAll(\".vx-accordion\");\n\
         const sections = (a) => [...a.children].filter((c) => c.tagName === \"DETAILS\");\n\
         const head = (a, i) => sections(a)[i].querySelector(\":scope > summary\");\n\
         const opened = (a) => sections(a).map((d) => d.open ? 1 : 0).join(\"\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(said(), opened(first), opened(second)); head(first, 0).click(); }});\n\
         at(200, () => {{ log.push(said(), opened(first)); head(first, 1).click(); }});\n\
         at(300, () => {{ log.push(said(), opened(first)); head(first, 1).click(); }});\n\
         at(400, () => {{ log.push(said(), opened(first)); head(second, 1).click(); }});\n\
         at(500, () => {{ log.push(said(), opened(second)); head(first, 0).focus(); head(first, 0).dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"ArrowDown\", bubbles: true }})); }});\n\
         at(600, () => {{ log.push(document.activeElement === head(first, 1)); document.activeElement.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"End\", bubbles: true }})); }});\n\
         at(700, () => {{ log.push(document.activeElement === head(first, 2)); document.activeElement.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Home\", bubbles: true }})); }});\n\
         at(800, () => {{ log.push(document.activeElement === head(first, 0), sections(first)[0].name !== \"\" && sections(first)[0].name !== sections(second)[0].name); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-faq", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"none 0/000/10/0 0/100/1 0/010/none 0/000/none 1/01/true/true/true/true\""
        ),
        "{dom}"
    );
}

const WALK: &str = r#"
export component Walk {
    state tour: Option<U32> = None
    state ended = 0
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Button("Start") { on click { tour = Some(0) } }
            Tour {
                bind step <=> tour
                on ended { ended += 1 }
                Column {
                    gap: 12dp
                    TourStep("Search") {
                        text: "Find anything from here."
                        Text("search box") { width: 160dp; height: 30dp; }
                    }
                    TourStep("Inbox") {
                        text: "Your messages land here."
                        Text("inbox") { width: 160dp; height: 30dp; }
                    }
                }
            }
            Text("{tour == None} {ended}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_tour_exports_as_bubbles_beside_its_steps_that_walk_them_in_order() {
    let page = export(WALK, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-tour",
        "vx-tour-step",
        "class=\"vx-tour-bubble vx-popover\" popover=\"manual\" role=\"dialog\" tabindex=\"-1\" aria-label=\"Search\"",
        "<div class=\"vx-tour-text\">Your messages land here.</div>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["touring(", "P.tour("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const tour = document.querySelector(\".vx-tour\");\n\
         const bubbles = [...tour.querySelectorAll(\".vx-tour-bubble\")];\n\
         const steps = [...tour.querySelectorAll(\".vx-tour-step\")];\n\
         const shown = () => bubbles.map((b) => b.matches(\":popover-open\") ? 1 : 0).join(\"\");\n\
         const open = () => bubbles.find((b) => b.matches(\":popover-open\"));\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const press = (cls) => open().querySelector(cls).click();\n\
         const key = (k) => document.activeElement.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: k, bubbles: true }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(said(), shown()); document.querySelector(\".vx-button\").click(); }});\n\
         at(200, () => {{ const b = open(), a = steps[0].getBoundingClientRect(); log.push(said(), shown(), b.querySelector(\".vx-tour-count\").textContent, b.querySelector(\".vx-tour-back\").disabled, document.activeElement === b, b.getBoundingClientRect().top >= a.bottom); press(\".vx-tour-next\"); }});\n\
         at(300, () => {{ log.push(shown(), open().querySelector(\".vx-tour-next\").textContent); key(\"ArrowLeft\"); }});\n\
         at(400, () => {{ log.push(shown()); key(\"ArrowRight\"); }});\n\
         at(500, () => {{ log.push(shown()); press(\".vx-tour-next\"); }});\n\
         at(600, () => {{ log.push(said(), shown()); document.querySelector(\".vx-button\").click(); }});\n\
         at(700, () => {{ log.push(shown()); key(\"Escape\"); }});\n\
         at(800, () => {{ log.push(said(), shown()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-walk", &[], chrome);
    assert!(
        dom.contains("data-log=\"true 0/00/false 0/10/1 of 2/true/true/true/01/Done/10/01/true 1/00/10/true 1/00\""),
        "{dom}"
    );
}

const PANES: &str = r#"
export component Panes {
    state split: SplitAt = SplitAt::fraction(0.25)
    state moves = 0
    view {
        Column {
            width: 700dp;
            Splitter {
                width: 606dp
                height: 200dp
                label: "Panes"
                bind at <=> split
                min_lead: 100dp
                min_trail: 150dp
                on changed(e) { moves += 1 }
                Column { Text("lead") {} }
                Column { Text("trail") {} }
            }
            Button("Even") { on click { split = SplitAt::fraction(0.5) } }
            Text("{moves}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_splitter_exports_as_panes_either_side_of_a_bar_that_moves_and_reports() {
    let page = export(PANES, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-splitter",
        "vx-split-bar",
        "role=\"separator\"",
        "aria-label=\"Panes\"",
        "data-min-lead=\"100\"",
        "data-min-trail=\"150\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["splitting(", "P.split("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const bar = document.querySelector(\".vx-split-bar\");\n\
         const lead = () => Math.round(bar.previousElementSibling.getBoundingClientRect().width);\n\
         const trail = () => Math.round(bar.nextElementSibling.getBoundingClientRect().width);\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const x = () => {{ const r = bar.getBoundingClientRect(); return r.left + r.width / 2; }};\n\
         const y = () => {{ const r = bar.getBoundingClientRect(); return r.top + r.height / 2; }};\n\
         const ptr = (type, cx) => bar.dispatchEvent(new PointerEvent(type, {{ bubbles: true, button: 0, buttons: 1, clientX: cx, clientY: y(), pointerId: 1 }}));\n\
         const key = (k) => bar.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: k, bubbles: true }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(bar.getBoundingClientRect().width, lead(), trail(), bar.getAttribute(\"aria-valuenow\")); const from = x(); ptr(\"pointerdown\", from); ptr(\"pointermove\", from + 150); ptr(\"pointerup\", from + 150); }});\n\
         at(200, () => {{ log.push(lead(), said(), bar.getAttribute(\"aria-valuenow\")); const from = x(); ptr(\"pointerdown\", from); ptr(\"pointermove\", from - 400); ptr(\"pointerup\", from - 400); }});\n\
         at(300, () => {{ log.push(lead()); key(\"End\"); }});\n\
         at(400, () => {{ log.push(trail()); key(\"Home\"); key(\"ArrowRight\"); }});\n\
         at(500, () => {{ log.push(lead()); document.querySelector(\".vx-button\").click(); }});\n\
         at(600, () => {{ log.push(lead(), bar.getAttribute(\"aria-orientation\")); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-panes", &[], chrome);
    assert!(
        dom.contains("data-log=\"6/150/450/25/300/1/50/100/150/110/300/vertical\""),
        "{dom}"
    );
}

const MAIL: &str = r#"
export component Mail {
    state reading = false
    state backs = 0
    view {
        Column {
            AdaptiveSplit {
                side_by_side: SizeClass::Medium
                list_width: 240dp
                height: 120dp
                Column { Text("Wide list") }
                Column { Text("Wide detail") }
            }
            AdaptiveScope {
                basis: 400dp
                width: 400dp
                height: 120dp
                AdaptiveSplit {
                    bind detail <=> reading
                    on changed(e) { if !e.value { backs += 1 } }
                    Column { Button("Open") { on click { reading = true } } }
                    Column { Button("Reply") {} }
                }
            }
            Text("{backs} {reading}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn an_adaptive_split_exports_as_panes_beside_or_in_front_of_each_other() {
    let page = export(MAIL, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-adaptive-split",
        "vx-pane-divider",
        "data-side=\"1\"",
        "data-list-width=\"240\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["adapting(", "P.adaptive("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const [wide, narrow] = document.querySelectorAll(\".vx-adaptive-split\");\n\
         const panes = (el) => {{ const d = el.querySelector(\":scope > .vx-pane-divider\"); return [d.previousElementSibling, d, d.nextElementSibling]; }};\n\
         const shown = (el) => el.getClientRects().length > 0;\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const button = (text) => [...document.querySelectorAll(\".vx-button\")].find((b) => b.textContent === text);\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{\n\
           const [list, divider, detail] = panes(wide);\n\
           log.push(Math.round(list.getBoundingClientRect().width), Math.round(divider.getBoundingClientRect().width), shown(detail), wide.hasAttribute(\"data-stacked\"));\n\
           const [l, , d] = panes(narrow);\n\
           log.push(narrow.hasAttribute(\"data-stacked\"), shown(l), shown(d), Math.round(l.getBoundingClientRect().width));\n\
           button(\"Open\").click();\n\
         }});\n\
         at(200, () => {{ const [l, , d] = panes(narrow); log.push(shown(l), shown(d), said()); button(\"Reply\").dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Escape\", bubbles: true }})); }});\n\
         at(300, () => {{ const [l, , d] = panes(narrow); log.push(shown(l), shown(d), said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(
        &page,
        &driven,
        "export-adaptive-split",
        &["--window-size=1000,700"],
        chrome,
    );
    assert!(
        dom.contains(
            "data-log=\"240/1/true/false/true/true/false/400/false/true/0 true/true/false/1 false\""
        ),
        "{dom}"
    );
}

const PLACES: &str = r#"
export component Places {
    state tab: U32 = 0
    state picks = 0
    state more = false
    view {
        Column {
            AdaptiveNavigation {
                height: 120dp
                destinations: [
                    NavigationDestination { label: "Home", icon: Some(IconName::search) },
                    NavigationDestination { label: "Away" },
                ]
                Column { Text("Wide home") }
                Column { Text("Wide away") }
            }
            AdaptiveScope {
                basis: 700dp
                width: 700dp
                height: 120dp
                AdaptiveNavigation {
                    destinations: [
                        NavigationDestination { label: "One" },
                        NavigationDestination { label: "Two" },
                    ]
                    Column { Text("Mid one") }
                    Column { Text("Mid two") }
                }
            }
            AdaptiveScope {
                basis: 400dp
                width: 400dp
                height: 160dp
                AdaptiveNavigation {
                    destinations: if more {
                        [
                            NavigationDestination { label: "Near" },
                            NavigationDestination { label: "Far" },
                            NavigationDestination { label: "Farther" },
                        ]
                    } else {
                        [NavigationDestination { label: "Near" }, NavigationDestination { label: "Far" }]
                    }
                    bind selected <=> tab
                    on selected_changed(e) { picks += 1 }
                    Column { Text("Near page") }
                    Column { Text("Far page") }
                    Column { Text("Farther page") }
                }
            }
            Button("More") { on click { more = true } }
            Text("{tab} {picks}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn adaptive_navigation_exports_as_a_strip_beside_the_page_selected() {
    let page = export(PLACES, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-adaptive-nav",
        "vx-nav-strip",
        "role=\"tablist\"",
        "class=\"vx-nav-item\" role=\"tab\" data-at=\"1\"",
        "vx-nav-icon",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["navigating(", "P.nav("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const [wide, mid, narrow] = document.querySelectorAll(\".vx-adaptive-nav\");\n\
         const strip = (el) => el.querySelector(\":scope > .vx-nav-strip\");\n\
         const pages = (el) => [...[...el.children].find((c) => c !== strip(el)).children].filter((c) => c.tagName !== \"TEMPLATE\");\n\
         const items = (el) => [...strip(el).querySelectorAll(\".vx-nav-item\")];\n\
         const shown = (el) => el.getClientRects().length > 0;\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const w = (el) => Math.round(el.getBoundingClientRect().width);\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{\n\
           log.push(wide.dataset.layout, w(strip(wide)), shown(pages(wide)[0]), shown(pages(wide)[1]), items(wide)[0].getAttribute(\"aria-selected\"), wide.querySelectorAll(\".vx-nav-icon path\").length);\n\
           log.push(mid.dataset.layout, w(strip(mid)), Math.round(pages(mid)[0].getBoundingClientRect().left - mid.getBoundingClientRect().left));\n\
           const s = strip(narrow).getBoundingClientRect(), p = pages(narrow)[0].getBoundingClientRect();\n\
           log.push(narrow.dataset.layout, items(narrow).length, s.top >= p.bottom - 1, w(pages(narrow)[0]));\n\
           items(narrow)[1].click();\n\
         }});\n\
         at(200, () => {{ log.push(shown(pages(narrow)[0]), shown(pages(narrow)[1]), said()); items(narrow)[1].dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Home\", bubbles: true }})); }});\n\
         at(300, () => {{ log.push(shown(pages(narrow)[0]), said()); [...document.querySelectorAll(\".vx-button\")].pop().click(); }});\n\
         at(400, () => {{ log.push(items(narrow).length); items(narrow)[2].click(); }});\n\
         at(500, () => {{ log.push(shown(pages(narrow)[2]), said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(
        &page,
        &driven,
        "export-adaptive-nav",
        &["--window-size=1000,700"],
        chrome,
    );
    assert!(
        dom.contains(
            "data-log=\"sidebar/240/true/false/true/1/rail/80/80/bar/2/true/400/false/true/1 1/true/0 2/3/true/2 3\""
        ),
        "{dom}"
    );
}

const ORDERS: &str = r#"
export component Orders {
    state rows: List<List<String>> = [
        ["Ada", "Lisbon", "30"],
        ["Chen", "Osaka", "4"],
        ["Brook", "Lagos", "200"],
    ]
    state picked: List<I64> = []
    state sorts = 0
    state opened: I64 = -1
    view {
        Column {
            DataGrid(rows) {
                height: 200dp
                label: "Orders"
                columns: [
                    GridColumn { title: "Name", width: 120dp, sortable: true },
                    GridColumn { title: "City", width: 100dp },
                    GridColumn { title: "Total", width: 80dp, sortable: true, align: TextAlign::end },
                ]
                bind selected <=> picked
                on sorted(s) { sorts += 1 }
                on activated(cell) { opened = cell.row }
            }
            Button("More") { on click { rows.push(["Abe", "Oslo", "1"]) } }
            Text("{picked.len()} {sorts} {opened}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_data_grid_exports_as_rows_that_sort_select_and_activate() {
    let page = export(ORDERS, false).unwrap();
    let index = &page.index;
    for want in ["vx-data-grid", "role=\"grid\""] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["gridding(", "P.grid("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const grid = document.querySelector(\".vx-data-grid\");\n\
         const rows = () => [...grid.querySelectorAll(\".vx-grid-row:not(.vx-grid-head)\")].map((r) => r.firstChild.textContent + (r.getAttribute(\"aria-selected\") === \"true\" ? \"*\" : \"\")).join(\",\");\n\
         const header = (i) => grid.querySelectorAll(\".vx-grid-header\")[i];\n\
         const row = (name) => [...grid.querySelectorAll(\".vx-grid-row\")].find((r) => r.firstChild.textContent === name);\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(rows(), header(2).textContent, getComputedStyle(row(\"Ada\").children[2]).textAlign); row(\"Ada\").click(); }});\n\
         at(200, () => {{ log.push(rows(), said()); header(2).click(); }});\n\
         at(300, () => {{ log.push(rows(), header(2).getAttribute(\"aria-sort\"), said()); header(1).click(); header(2).click(); }});\n\
         at(400, () => {{ log.push(rows(), said()); row(\"Ada\").children[1].dispatchEvent(new MouseEvent(\"click\", {{ bubbles: true, detail: 2 }})); }});\n\
         at(500, () => {{ log.push(said()); document.querySelector(\".vx-button\").click(); }});\n\
         at(600, () => {{ log.push(rows()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-data-grid", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"Ada,Chen,Brook/Total/end/Ada*,Chen,Brook/1 0 -1/Chen,Ada*,Brook/ascending/1 1 -1/Brook,Ada*,Chen/1 2 -1/1 2 0/Brook,Ada*,Chen,Abe\""
        ),
        "{dom}"
    );
}

const COMMANDS: &str = r#"
export component Commands {
    state open = false
    state ran = "none"
    state runs = 0
    view {
        Column {
            Button("Commands") { on click { open = true } }
            Text("{ran} {runs} {open}") { width: 200dp; height: 20dp; }
            CommandPalette {
                bind open <=> open
                label: "Editor commands"
                placeholder: "Search commands"
                commands: [
                    PaletteCommand { id: "file.save", title: "Save", category: "File", shortcut: Some(KeyChord { key: Key::function(2) }) },
                    PaletteCommand { id: "file.save_all", title: "Save All", category: "File" },
                    PaletteCommand { id: "view.zoom", title: "Zoom In", category: "View" },
                    PaletteCommand { id: "file.close", title: "Close", category: "File", enabled: false, shortcut: Some(KeyChord { key: Key::function(3) }) },
                ]
                on triggered(id) { ran = id; runs += 1 }
            }
        }
    }
}
"#;

#[test]
fn a_command_palette_exports_as_a_layer_that_finds_and_runs_commands() {
    let page = export(COMMANDS, false).unwrap();
    assert!(page.index.contains("vx-command-palette"), "{}", page.index);
    let script = page.script.clone().unwrap();
    for want in ["paletting(", "P.palette("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const palette = document.querySelector(\".vx-command-palette\");\n\
         const layer = palette.querySelector(\".vx-palette-layer\");\n\
         const field = palette.querySelector(\".vx-palette-field\");\n\
         const rows = () => [...palette.querySelectorAll(\".vx-palette-row\")].map((r) => r.firstChild.textContent + (r.getAttribute(\"aria-selected\") === \"true\" ? \"*\" : \"\") + (r.children[1] ? \"[\" + r.children[1].textContent + \"]\" : \"\")).join(\",\");\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const press = (to, key) => to.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key, code: key, bubbles: true, cancelable: true }}));\n\
         const button = document.querySelector(\".vx-button\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(layer.hidden, said()); button.click(); }});\n\
         at(200, () => {{ log.push(rows(), document.activeElement === field, field.placeholder, said()); field.value = \"all\"; field.dispatchEvent(new Event(\"input\")); }});\n\
         at(300, () => {{ log.push(rows(), palette.querySelector(\".vx-palette-hit\").textContent); press(field, \"Enter\"); }});\n\
         at(400, () => {{ log.push(said(), layer.hidden); button.click(); }});\n\
         at(500, () => {{ log.push(rows()); press(field, \"ArrowDown\"); log.push(rows()); press(field, \"Escape\"); }});\n\
         at(600, () => {{ log.push(said(), layer.hidden); button.click(); }});\n\
         at(700, () => {{ layer.dispatchEvent(new PointerEvent(\"pointerdown\", {{ bubbles: true, cancelable: true }})); }});\n\
         at(800, () => {{ log.push(said(), layer.hidden); press(document.body, \"F2\"); }});\n\
         at(900, () => {{ log.push(said()); press(document.body, \"F3\"); }});\n\
         at(1000, () => {{ log.push(said()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-command-palette", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"true/none 0 false/File: Save*[F2],File: Save All,View: Zoom In/true/Search commands/none 0 true/File: Save All*/A/file.save_all 1 false/true/File: Save All*,File: Save[F2],View: Zoom In/File: Save All,File: Save*[F2],View: Zoom In/file.save_all 1 false/true/file.save_all 1 false/true/file.save 2 false/file.save 2 false\""
        ),
        "{dom}"
    );
}

const STANDARD_KIT: &str = r#"
export component Kit {
    state chord: Option<KeyChord> = None
    state food: Option<I64> = None
    state team: List<I64> = [1]
    state props: List<InspectorProperty> = [
        InspectorProperty { key: "wrap", name: "Wrap", value: PropertyValue::flag(false), group: "Text" },
        InspectorProperty { key: "size", name: "Size", value: PropertyValue::number { value: 12.0, min: 8.0, max: 72.0 }, group: "Text" },
        InspectorProperty { key: "align", name: "Align", value: PropertyValue::choice { options: ["Start", "End"] } },
    ]
    state edited = "none"
    state played: F32 = 0.0
    state level: F32 = 0.0
    computed described: String = match chord {
        Some(k) => if k.shift { "shifted" } else { "plain" }
        None => "none"
    }
    computed wrapped: String = match props[0].value {
        PropertyValue::flag(on) => if on { "wrapped" } else { "unwrapped" }
        _ => "?"
    }
    computed quarter: String = if played > 0.45 && played < 0.55 { "half" } else if played > 0.99 { "all" } else { "{played}" }
    view {
        Column {
            width: 800dp
            HotkeyEditor { label: "Shortcut"; bind chord <=> chord }
            Text("chord {described}") { width: 200dp; height: 20dp }
            Button("Clear chord") { on click { chord = None } }
            TreeSelect {
                label: "Food"
                entries: [
                    TreeEntry { key: 1, label: "Fruit", folder: true },
                    TreeEntry { key: 2, label: "Apple", parent: Some(1) },
                    TreeEntry { key: 4, label: "Veg", folder: true },
                    TreeEntry { key: 5, label: "Leek", parent: Some(4) },
                ]
                bind selected <=> food
            }
            Text("food {food ?? -1}") { width: 200dp; height: 20dp }
            Button("Leek") { on click { food = Some(5) } }
            Transfer(["Ada", "Grace", "Linus"]) { left_title: "People"; right_title: "Team"; bind right <=> team }
            Text("team {team.len()} {team[0]}") { width: 200dp; height: 20dp }
            PropertyInspector { width: 360dp; bind properties <=> props; on edited(e) { edited = e.key } }
            Text("edited {edited} {wrapped}") { width: 200dp; height: 20dp }
            Waveform([0.1, -0.5, 0.9, -0.3]) { width: 400dp; label: "Message"; seekable: true; bind played <=> played }
            Text("played {quarter}") { width: 200dp; height: 20dp }
            VoiceWave(level) { label: "Listening" }
            Button("Louder") { on click { level = 0.9 } }
            Button("Half") { on click { played = 0.5 } }
        }
    }
}
"#;

#[test]
fn the_standard_kit_widgets_export_as_page_built_controls() {
    let page = export(STANDARD_KIT, false).unwrap();
    for want in [
        "vx-hotkey",
        "vx-tree-select",
        "vx-transfer",
        "vx-inspector",
        "vx-wave",
        "vx-voice",
    ] {
        assert!(page.index.contains(want), "{want}: {}", page.index);
    }
    let script = page.script.clone().unwrap();
    for want in ["kit(", "P.kit("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const one = (c) => document.querySelector(c);\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].map((t) => t.textContent).join(\";\");\n\
         const button = (name) => [...document.querySelectorAll(\".vx-button\")].find((b) => b.textContent === name);\n\
         const press = (to, key, code, more) => to.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key, code, bubbles: true, cancelable: true, ...more }}));\n\
         const hotkey = one(\".vx-hotkey\"), select = one(\".vx-tree-select\"), field = one(\".vx-tree-select-field\");\n\
         const rows = () => [...select.querySelectorAll(\".vx-tree-row\")].map((r) => r.textContent + (r.getAttribute(\"aria-expanded\") === \"true\" ? \"+\" : \"\")).join(\",\");\n\
         const row = (name) => [...document.querySelectorAll(\".vx-tree-row, .vx-transfer-row\")].find((r) => r.textContent === name);\n\
         const sides = () => [...document.querySelectorAll(\".vx-transfer-rows\")].map((l) => l.textContent).join(\"|\");\n\
         const wave = one(\".vx-wave\"), voice = one(\".vx-voice\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(said(), hotkey.textContent, hotkey.getAttribute(\"aria-label\")); hotkey.click(); log.push(hotkey.textContent); press(hotkey, \"Shift\", \"ShiftLeft\", {{ shiftKey: true }}); log.push(hotkey.textContent); press(hotkey, \"K\", \"KeyK\", {{ shiftKey: true }}); }});\n\
         at(200, () => {{ log.push(said(), hotkey.textContent === (/Mac/.test(navigator.platform) ? \"⇧K\" : \"Shift+K\")); button(\"Clear chord\").click(); }});\n\
         at(300, () => {{ log.push(said(), hotkey.textContent, field.textContent); field.click(); log.push(rows()); row(\"Fruit\").click(); log.push(rows()); row(\"Apple\").click(); }});\n\
         at(400, () => {{ log.push(said(), field.textContent, one(\".vx-tree-select-panel\").matches(\":popover-open\")); button(\"Leek\").click(); }});\n\
         at(500, () => {{ log.push(field.textContent, sides()); row(\"Ada\").click(); one(\".vx-transfer-move\").click(); }});\n\
         at(600, () => {{ log.push(said(), sides()); window.wrap = one(\".vx-inspector input[type=checkbox]\"); log.push(document.querySelectorAll(\".vx-inspector-group\").length, one(\".vx-inspector select\").value); wrap.click(); }});\n\
         at(700, () => {{ log.push(said(), wrap === one(\".vx-inspector input[type=checkbox]\"), wave.getAttribute(\"role\"), wave.querySelectorAll(\"rect\").length > 0); press(wave, \"End\", \"End\"); }});\n\
         at(800, () => {{ log.push(said(), wave.getAttribute(\"aria-valuenow\")); button(\"Half\").click(); }});\n\
         at(900, () => {{ log.push(said(), wave.getAttribute(\"aria-valuenow\"), voice.children.length, voice.firstChild.offsetHeight); button(\"Louder\").click(); }});\n\
         at(1300, () => {{ log.push(voice.$level > 0.8, voice.clientHeight); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-kit", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"chord none;food -1;team 1 1;edited none unwrapped;played 0/None/Shortcut/Type a shortcut…/Type a shortcut…/chord shifted;food -1;team 1 1;edited none unwrapped;played 0/true/chord none;food -1;team 1 1;edited none unwrapped;played 0/None/Choose…/Fruit,Veg/Fruit+,Apple,Veg/chord none;food 2;team 1 1;edited none unwrapped;played 0/Fruit / Apple/false/Veg / Leek/AdaLinus|Grace/chord none;food 5;team 2 0;edited none unwrapped;played 0/Linus|AdaGrace/1/0/chord none;food 5;team 2 0;edited wrap wrapped;played 0/true/slider/true/chord none;food 5;team 2 0;edited wrap wrapped;played all/1/chord none;food 5;team 2 0;edited wrap wrapped;played half/0.5/5/7/true/28\""
        ),
        "{dom}"
    );
}

const RADIAL: &str = r#"
export component Ring {
    state picked: I64 = -1
    state items: List<RadialChoice> = [
        RadialChoice { label: "Copy" },
        RadialChoice { label: "Paste" },
        RadialChoice { label: "Share" },
        RadialChoice { label: "Delete", enabled: false },
    ]
    view {
        Column {
            RadialMenu {
                width: 300dp
                height: 300dp
                items: items
                label: "Edit"
                on selected_changed(e) { picked = e.value as I64 }
                Text("Hold here")
            }
            Text("picked {picked}")
            Button("Fewer") { on click { items = [RadialChoice { label: "Only" }] } }
        }
    }
}
"#;

#[test]
fn a_radial_menu_exports_as_a_ring_a_context_menu_opens() {
    let page = export(RADIAL, false).unwrap();
    assert!(page.index.contains("vx-radial"), "{}", page.index);
    let script = page.script.clone().unwrap();
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const one = (c) => document.querySelector(c);\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].map((t) => t.textContent).join(\";\");\n\
         const button = (name) => [...document.querySelectorAll(\".vx-button\")].find((b) => b.textContent === name);\n\
         const menu = one(\".vx-radial\"), ring = () => one(\".vx-radial-ring\");\n\
         const shown = () => ring().matches(\":popover-open\");\n\
         const items = () => [...ring().querySelectorAll(\".vx-radial-item\")].map((i) => i.textContent + (i.getAttribute(\"aria-disabled\") ? \"-\" : \"\")).join(\",\");\n\
         const lit = () => [...ring().querySelectorAll(\".vx-radial-lit\")].findIndex((p) => p.hasAttribute(\"data-lit\"));\n\
         const centre = () => {{ const r = ring().getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }};\n\
         const point = (type, dx, dy) => {{ const [x, y] = centre(); ring().dispatchEvent(new MouseEvent(type, {{ clientX: x + dx, clientY: y + dy, bubbles: true }})); }};\n\
         const press = (to, key, more) => to.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key, bubbles: true, cancelable: true, ...more }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(said(), shown(), ring().getAttribute(\"aria-label\"), items()); menu.dispatchEvent(new MouseEvent(\"contextmenu\", {{ clientX: 150, clientY: 150, bubbles: true, cancelable: true }})); log.push(shown(), centre().join(\",\")); point(\"pointermove\", 60, 2); log.push(lit()); point(\"pointermove\", -60, 2); log.push(lit()); point(\"click\", 2, 60); }});\n\
         at(200, () => {{ log.push(said(), shown()); menu.dispatchEvent(new MouseEvent(\"contextmenu\", {{ clientX: 150, clientY: 150, bubbles: true, cancelable: true }})); point(\"click\", 2, 2); log.push(shown()); press(one(\".vx-radial .vx-text\"), \"F10\", {{ shiftKey: true }}); log.push(shown(), lit(), document.activeElement.textContent); press(document.activeElement, \"ArrowLeft\"); log.push(lit()); press(document.activeElement, \"p\"); log.push(lit()); press(document.activeElement, \"Enter\"); }});\n\
         at(300, () => {{ log.push(said(), shown()); press(menu, \"ContextMenu\"); log.push(shown()); press(document.activeElement, \"Escape\"); log.push(shown()); menu.dispatchEvent(new MouseEvent(\"contextmenu\", {{ clientX: 150, clientY: 150, buttons: 2, bubbles: true, cancelable: true }})); log.push(shown()); point(\"pointermove\", 5, 140); log.push(lit()); point(\"pointerup\", 5, 140); }});\n\
         at(400, () => {{ log.push(said(), shown()); button(\"Fewer\").click(); }});\n\
         at(500, () => {{ log.push(items()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-radial", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"Hold here;picked -1/false/Edit/Copy,Paste,Share,Delete-/true/150,150/1/-1/Hold here;picked 2/false/false/true/0/Copy/2/1/Hold here;picked 1/false/true/false/true/2/Hold here;picked 2/false/Only\""
        ),
        "{dom}"
    );
}

const EDITOR: &str = r#"
export component Editor {
    state layout: DockLayout = DockLayout::split {
        axis: Axis::row,
        at: 0.25,
        first: DockLayout::tabs { panels: [0] },
        second: DockLayout::tabs { panels: [1, 2] },
    }
    state changes = 0
    view {
        Column {
            width: 800dp
            height: 600dp
            Dock {
                height: 400dp
                label: "Editor"
                bind layout <=> layout
                on changed(e) { changes += 1 }
                DockPanel("Files") { Text("files") {} }
                DockPanel("Main") { Text("main") {} }
                DockPanel("Notes") { Text("notes") {} }
            }
            Button("Gather") { on click { layout = DockLayout::tabs {} } }
            Text("{changes}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_dock_exports_as_tab_groups_that_select_resize_and_redock() {
    let page = export(EDITOR, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-dock",
        "vx-dock-panel",
        "data-title=\"Files\"",
        "aria-label=\"Editor\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["docking(", "P.dock("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const dock = document.querySelector(\".vx-dock\");\n\
         const groups = () => [...dock.querySelectorAll(\".vx-dock-group\")].map((g) => [...g.querySelectorAll(\".vx-dock-tab\")].map((t) => t.textContent + (t.getAttribute(\"aria-selected\") === \"true\" ? \"*\" : \"\")).join(\"+\")).join(\"|\");\n\
         const shown = () => [...dock.querySelectorAll(\".vx-dock-panel\")].filter((p) => p.offsetParent !== null).map((p) => p.dataset.title).join(\"+\");\n\
         const tab = (name) => [...dock.querySelectorAll(\".vx-dock-tab\")].find((t) => t.textContent === name);\n\
         const mid = (n) => {{ const r = n.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }};\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const fire = (n, type, [x, y]) => n.dispatchEvent(new PointerEvent(type, {{ bubbles: true, button: 0, buttons: 1, clientX: x, clientY: y, pointerId: 1 }}));\n\
         const drag = (n, from, to) => {{ fire(n, \"pointerdown\", from); fire(n, \"pointermove\", [(from[0] + to[0]) / 2, (from[1] + to[1]) / 2]); fire(n, \"pointermove\", to); fire(n, \"pointerup\", to); }};\n\
         const first = () => Math.round(dock.querySelector(\".vx-dock-group\").getBoundingClientRect().width);\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(groups(), shown(), first()); const t = tab(\"Notes\"); fire(t, \"pointerdown\", mid(t)); fire(t, \"pointerup\", mid(t)); }});\n\
         at(200, () => {{ log.push(groups(), shown(), said()); const bar = dock.querySelector(\".vx-dock-bar\"); const [x, y] = mid(bar); drag(bar, [x, y], [x + 100, y]); }});\n\
         at(300, () => {{ log.push(first(), said()); const files = dock.querySelector(\".vx-dock-area\").getBoundingClientRect(); const t = tab(\"Notes\"); drag(t, mid(t), [files.left + files.width / 2, files.bottom - 10]); }});\n\
         at(400, () => {{ log.push(groups(), shown(), said()); tab(\"Main\").dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Enter\", bubbles: true }})); document.querySelector(\".vx-button\").click(); }});\n\
         at(500, () => {{ log.push(groups(), shown(), said(), dock.querySelectorAll(\".vx-dock-bar\").length); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(
        &page,
        &driven,
        "export-dock",
        &["--window-size=1000,700"],
        chrome,
    );
    assert!(
        dom.contains("data-log=\"Files*|Main*+Notes/Files+Main/249/Files*|Main+Notes*/Files+Notes/1/349/3/Files*|Notes*|Main*/Files+Notes+Main/4/Files*+Main+Notes/Files/4/0\""),
        "{dom}"
    );
}

const FILES: &str = r#"
export component Files {
    state files: List<TreeEntry> = [
        TreeEntry { key: 1, label: "src", folder: true },
        TreeEntry { key: 2, label: "main.rs", parent: Some(1) },
        TreeEntry { key: 3, label: "lib.rs", parent: Some(1) },
        TreeEntry { key: 4, label: "assets", folder: true, loaded: false },
        TreeEntry { key: 5, label: "README.md" },
    ]
    state picked: List<I64> = []
    state opened: List<I64> = [1]
    state shown: I64 = 0
    state loads = 0
    view {
        Column {
            FileTree(files) {
                height: 200dp
                label: "Files"
                bind selected <=> picked
                bind open <=> opened
                on activated(key) { shown = key }
                on load(key) {
                    loads += 1
                    files.push(TreeEntry { key: 6, label: "logo.svg", parent: Some(key) })
                }
            }
            Button("Pick lib") { on click { picked = [3] } }
            Text("{picked.len()} {opened.len()} {shown} {loads}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_file_tree_exports_as_rows_that_select_open_and_load() {
    let page = export(FILES, false).unwrap();
    let index = &page.index;
    for want in ["vx-file-tree", "role=\"tree\""] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["treeing(", "P.tree("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const tree = document.querySelector(\".vx-file-tree\");\n\
         const rows = () => [...tree.querySelectorAll(\".vx-tree-row\")].map((r) => r.textContent + (r.getAttribute(\"aria-selected\") === \"true\" ? \"*\" : \"\")).join(\",\");\n\
         const row = (label) => [...tree.querySelectorAll(\".vx-tree-row\")].find((r) => r.textContent === label);\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const key = (k) => tree.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: k, bubbles: true }}));\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(rows(), row(\"main.rs\").getAttribute(\"aria-level\"), tree.getAttribute(\"aria-label\")); row(\"README.md\").click(); }});\n\
         at(200, () => {{ log.push(rows(), said()); key(\"Enter\"); }});\n\
         at(300, () => {{ log.push(said()); row(\"src\").querySelector(\".vx-tree-chevron\").dispatchEvent(new MouseEvent(\"click\", {{ bubbles: true }})); }});\n\
         at(400, () => {{ log.push(rows(), said()); row(\"assets\").click(); key(\"ArrowRight\"); }});\n\
         at(500, () => {{ log.push(rows(), said()); document.querySelector(\".vx-button\").click(); }});\n\
         at(600, () => {{ log.push(rows()); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-file-tree", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"src,main.rs,lib.rs,assets,README.md/2/Files/src,main.rs,lib.rs,assets,README.md*/1 1 0 0/1 1 5 0/src,assets,README.md*/1 0 5 0/src,assets*,logo.svg,README.md/1 1 5 1/src,assets,logo.svg,README.md\""
        ),
        "{dom}"
    );
}

const DOCUMENTS: &str = r###"
export component Documents {
    state notes = "# Plan\n\nSome *soft* and **firm** words, `code` and [a link](https://example.com).\n\n- [ ] Write\n- [x] Read\n  1. nested\n\n> quoted\n\n| a | b |\n|---|--:|\n| 1 | 2 |\n\n```rust\nfn main() {{}}\n```\n"
    state toggled = 0
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Markdown {
                selectable: true
                color: #336699
                font_size: 18dp
                bind source <=> notes
                on changed(e) { toggled += 1 }
            }
            Markdown("# Fixed\n\n- [ ] Untouchable\n") {}
            Html("<h2>Digest</h2><p onclick=\"x()\">One <b>two</b> <a href=\"javascript:alert(1)\">bad</a> <a href=\"https://example.com\">good</a></p><script>document.title = 'ran'</script><img src=\"https://example.com/x.png\" alt=\"pic\"><custom>kept</custom>") {}
            Button("Replace") { on click { notes = "## Swapped" } }
            Text("{toggled} {notes}") { width: 200dp; height: 20dp; }
        }
    }
}
"###;

#[test]
fn a_document_exports_as_its_source_rendered_safely_with_task_boxes_that_toggle() {
    let page = export(DOCUMENTS, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-document",
        "data-format=\"markdown\"",
        "data-format=\"html\"",
        "data-tasks",
        "data-selectable",
        "data-source=\"# Fixed",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["documenting(", "P.document("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const docs = [...document.querySelectorAll(\".vx-document\")];\n\
         const q = (d, s) => [...docs[d].querySelectorAll(s)];\n\
         const said = () => [...document.querySelectorAll(\".vx-text\")].pop().textContent;\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{\n\
           log.push(q(0, \"h1\").map((h) => h.textContent).join(), q(0, \"em\").length, q(0, \"strong\").length, q(0, \"p code\").length, q(0, \"a\")[0].href);\n\
           log.push(q(0, \"li.vx-task\").length, q(0, \"ol li\").length, q(0, \"blockquote\").length, q(0, \"td\")[1].style.textAlign, q(0, \"pre code\")[0].dataset.lang);\n\
           log.push(getComputedStyle(docs[0]).fontSize, getComputedStyle(docs[0]).color, getComputedStyle(docs[0].firstChild).userSelect);\n\
           log.push(q(1, \"h1\")[0].textContent, q(1, \"input\")[0].disabled);\n\
           log.push(q(2, \"h2\")[0].textContent, q(2, \"b\").length, q(2, \"script\").length, q(2, \"[onclick]\").length, q(2, \"a\").map((a) => a.getAttribute(\"href\") ?? \"none\").join(), q(2, \"img\").length, docs[2].textContent.includes(\"pic\"), docs[2].textContent.includes(\"kept\"), document.title === \"ran\");\n\
           q(0, \"input\")[0].click();\n\
         }});\n\
         at(200, () => {{ log.push(said().startsWith(\"1 # Plan\"), said().includes(\"- [x] Write\"), q(0, \"input\")[0].checked); document.querySelector(\".vx-button\").click(); }});\n\
         at(300, () => {{ log.push(q(0, \"h2\").map((h) => h.textContent).join(), q(0, \"h1\").length); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-documents", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"Plan/1/1/1/https://example.com//2/1/1/right/rust/18px/rgb(51, 102, 153)/text/Fixed/true/Digest/1/0/0/none,https://example.com/0/true/true/false/true/true/true/Swapped/0\""
        ),
        "{dom}"
    );
}

const TOOLS: &str = r#"
export component Tools {
    state used = -1
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            Toolbar {
                width: 220dp
                label: "Edit"
                tools: [
                    ToolbarTool { label: "Undo", priority: 5 },
                    ToolbarTool { label: "Redo", priority: 4 },
                    ToolbarTool { label: "Cut", priority: 1 },
                    ToolbarTool { label: "Copy", priority: 2 },
                    ToolbarTool { label: "Paste", priority: 3, enabled: false },
                    ToolbarTool { label: "Share" },
                ]
                on selected_changed(e) { used = e.value as I64 }
            }
            Text("{used}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_toolbar_exports_as_a_row_of_tools_that_folds_into_its_more_list() {
    let page = export(TOOLS, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-toolbar s1\"",
        "role=\"toolbar\"",
        "aria-label=\"Edit\"",
        "class=\"vx-tool\" data-at=\"0\" data-priority=\"5\">Undo</button>",
        "class=\"vx-tool\" data-at=\"4\" data-priority=\"3\" disabled>Paste</button>",
        "class=\"vx-tool-more\" aria-haspopup=\"menu\" aria-expanded=\"false\" hidden aria-label=\"More\"",
        "class=\"vx-tool-row\" data-at=\"5\" data-priority=\"0\" role=\"menuitem\" hidden>Share</button>",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    assert!(script.contains("tooling("), "{script}");
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const bar = document.querySelector(\".vx-toolbar\");\n\
         const tool = (at) => bar.querySelector(`.vx-tool[data-at='${{at}}']`);\n\
         const row = (at) => bar.querySelector(`.vx-tool-row[data-at='${{at}}']`);\n\
         const more = bar.querySelector(\".vx-tool-more\");\n\
         const panel = bar.querySelector(\".vx-tool-panel\");\n\
         const said = () => document.querySelector(\".vx-text\").textContent;\n\
         const shown = () => panel.matches(\":popover-open\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(tool(0).hidden, tool(5).hidden, more.hidden, row(5).hidden, row(0).hidden); tool(0).click(); }});\n\
         at(200, () => {{ log.push(said(), shown()); more.click(); }});\n\
         at(300, () => {{ log.push(shown(), more.getAttribute(\"aria-expanded\"), document.activeElement.classList.contains(\"vx-tool-row\")); row(5).click(); }});\n\
         at(400, () => {{ log.push(said(), shown(), more.getAttribute(\"aria-expanded\"), document.activeElement === more); more.click(); }});\n\
         at(500, () => {{ log.push(shown()); document.activeElement.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Escape\", bubbles: true }})); }});\n\
         at(600, () => {{ log.push(shown(), document.activeElement === more); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-tools", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"false/true/false/false/true/0/false/true/true/true/5/false/false/true/true/false/true\""
        ),
        "{dom}"
    );
}

const DIAL: &str = r#"
export component Dial {
    state saved = 0
    state picked = "none"
    state made = -1
    state caption = "Save"
    view {
        Column {
            padding: 20dp;
            gap: 16dp;
            SplitButton(caption) {
                on triggered { saved += 1; caption = "Saved" }
                MenuItem("Save as") { on triggered { picked = "as" } }
                Separator {}
                MenuItem("Save all") { on triggered { picked = "all" } }
            }
            SpeedDial("Create") {
                actions: ["Photo", "Note"]
                on selected_changed(e) { made = e.value as I64 }
            }
            Text("{saved} {picked} {made}") { width: 200dp; height: 20dp; }
        }
    }
}
"#;

#[test]
fn a_split_button_and_a_speed_dial_export_as_a_menu_on_a_chevron_and_a_column_of_actions() {
    let page = export(DIAL, false).unwrap();
    let index = &page.index;
    for want in [
        "vx-menu vx-split",
        "data-menu=\"anchored\"",
        "<button type=\"button\" class=\"vx-split-main\">",
        "class=\"vx-split-more\" aria-label=\"More actions\" aria-haspopup=\"menu\"",
        "vx-menu-panel",
        "vx-speed-dial",
        "class=\"vx-dial-action\" data-at=\"1\" aria-label=\"Note\"",
        "class=\"vx-dial-main\" aria-expanded=\"false\" aria-label=\"Create\"",
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    let script = page.script.clone().unwrap();
    for want in ["menuing(", "dialing(", "P.menu("] {
        assert!(script.contains(want), "{want}: {script}");
    }
    let Some(chrome) = chrome() else {
        eprintln!("no Chrome: the page is not run");
        return;
    };
    let driven = format!(
        "{script}\n\
         const split = document.querySelector(\".vx-split\");\n\
         const main = split.querySelector(\".vx-split-main\");\n\
         const more = split.querySelector(\".vx-split-more\");\n\
         const panel = split.querySelector(\".vx-menu-panel\");\n\
         const items = () => [...panel.querySelectorAll(\".vx-menu-item\")];\n\
         const dial = document.querySelector(\".vx-speed-dial\");\n\
         const acts = () => dial.querySelector(\".vx-dial-actions\");\n\
         const dialMain = dial.querySelector(\".vx-dial-main\");\n\
         const said = () => document.querySelector(\".vx-text\").textContent;\n\
         const shown = () => panel.matches(\":popover-open\");\n\
         const log = [];\n\
         const at = (ms, f) => setTimeout(f, ms);\n\
         at(100, () => {{ log.push(said(), shown(), more.getAttribute(\"aria-expanded\")); main.click(); }});\n\
         at(200, () => {{ log.push(said(), main.textContent, shown()); more.click(); }});\n\
         at(300, () => {{ log.push(shown(), more.getAttribute(\"aria-expanded\"), items().length); items()[1].click(); }});\n\
         at(400, () => {{ log.push(said(), shown(), more.getAttribute(\"aria-expanded\")); main.focus(); main.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"ArrowDown\", bubbles: true }})); }});\n\
         at(500, () => {{ log.push(shown(), document.activeElement === items()[0]); document.activeElement.dispatchEvent(new KeyboardEvent(\"keydown\", {{ key: \"Escape\", bubbles: true }})); }});\n\
         at(600, () => {{ log.push(shown(), document.activeElement === main, acts().hidden); dialMain.click(); }});\n\
         at(700, () => {{ log.push(acts().hidden, dialMain.textContent, dialMain.getAttribute(\"aria-expanded\")); dial.querySelector(\".vx-dial-action[data-at='1'] .vx-dial-caption\").click(); }});\n\
         at(800, () => {{ log.push(said(), acts().hidden, dialMain.textContent); document.body.dataset.log = log.join(\"/\"); }});\n"
    );
    let dom = run_in_chrome(&page, &driven, "export-dial", &[], chrome);
    assert!(
        dom.contains(
            "data-log=\"0 none -1/false/false/1 none -1/Saved/false/true/true/2/1 all -1/false/false/true/true/false/true/true/false/×/true/1 all 1/true/+\""
        ),
        "{dom}"
    );
}
