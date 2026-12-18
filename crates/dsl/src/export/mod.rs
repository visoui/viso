//! One-way exports of a compiled view into source another ecosystem owns:
//! an HTML page, a SolidJS project.
//!
//! An exporter reads what the compiler made of the view — the UI IR, the
//! behavior table, the Behavior IR — and never the `.vs` text. Before it
//! writes anything it classifies every node: what HTML says as it is, what
//! needs the page script, what only the Viso renderer draws. Whatever it
//! cannot say is a [`Finding`] at its source, never dropped.

mod css;
mod eval;
mod html;
mod script;
mod solid;

use std::fmt::Write as _;
use std::rc::Rc;

use crate::frontend::Compiled;
use crate::syntax::TextRange;
use crate::view_behavior::{ViewBehavior, view_behavior};

/// The line every generated file starts with, in its comment syntax.
pub const GENERATED: &str = "Generated from Viso source. This directory is an export artifact.";

/// What the view needs that an export lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// The page script: a value that changes, a handler, a region. Only a
    /// static export refuses it.
    Dynamic,
    /// The Viso renderer: a node a shader paints.
    GpuOnly,
    /// A construct the exporter has no form for.
    Unsupported,
    /// A view past a limit of the [`ExportBudget`].
    Budget,
}

/// What one export may inline, nest and write. A view past a limit is a
/// [`Need::Budget`] finding where it went past, and the walk stops there,
/// so no view exhausts the exporter's stack or memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportBudget {
    /// Nodes inlined in all.
    pub nodes: u32,
    /// How deep the nodes nest.
    pub depth: u32,
    /// Bytes of markup written.
    pub bytes: usize,
    /// Instructions the interpreter runs evaluating the view's entries.
    pub instructions: u64,
    /// Bytes of the strings, lists and records those evaluations make.
    pub strings: usize,
}

impl Default for ExportBudget {
    fn default() -> Self {
        ExportBudget {
            nodes: 200_000,
            depth: 256,
            bytes: 64 << 20,
            instructions: 1 << 28,
            strings: 16 << 20,
        }
    }
}

/// Something in the view the export cannot write, where it is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub need: Need,
    pub at: TextRange,
    pub message: String,
    pub notes: Vec<String>,
}

/// How an export is made.
#[derive(Debug, Clone)]
pub struct HtmlOptions {
    /// Write no script: what needs one is a [`Need::Dynamic`] finding.
    pub static_only: bool,
    /// The page's title.
    pub title: String,
    /// The language of its text, as a BCP 47 tag.
    pub lang: String,
}

/// An HTML export: the page, its stylesheet, its script when it has one,
/// and the assets it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlExport {
    /// `index.html`.
    pub index: String,
    /// `styles.css`.
    pub styles: String,
    /// `app.js`, when anything on the page changes.
    pub script: Option<String>,
    /// The path under the project's `assets/` of each asset the page shows,
    /// written to the same path under the export's `assets/`.
    pub assets: Vec<String>,
}

/// The view `compiled` mounts as an HTML page.
///
/// # Errors
///
/// Every place the view needs what the page cannot have, in source order.
pub fn html(compiled: &Compiled, options: &HtmlOptions) -> Result<HtmlExport, Vec<Finding>> {
    let mut prepared = prepare(compiled, &options.lang)?;
    // A page with a script follows its reader's language; a static one is
    // written in the source's.
    if !options.static_only {
        prepared.pick_locale();
    }
    let layout = prepared.eval.as_ref().map(|eval| eval.layout);
    let mut lower = html::Lower::new(
        prepared.vb.as_ref(),
        prepared.eval.as_mut(),
        &compiled.assets,
        options.static_only,
    );
    lower.view(&compiled.tree);
    if let Some(layout) = layout
        && options.static_only
        && let Some(effect) = layout.effects.first()
    {
        let at = layout.handlers[effect.body as usize].0.at;
        let what = if effect.resource.is_some() {
            "loads a `resource`"
        } else {
            "runs an `effect`"
        };
        lower.findings.push(Finding {
            need: Need::Dynamic,
            at,
            message: format!("the view {what}, which only the page script runs"),
            notes: vec!["a page without JavaScript runs nothing as it opens".to_owned()],
        });
    }
    let effects = layout.is_some_and(|layout| !layout.effects.is_empty());
    let scripted = effects || lower.out.root.marks.iter().any(|m| !m.wires.is_empty());
    if scripted {
        lower.all_assets();
    }
    let html::Lower {
        findings,
        out: page,
        ..
    } = lower;
    if !findings.is_empty() {
        return Err(sorted(findings));
    }
    let script = match (&prepared.eval, scripted) {
        (Some(eval), true) => {
            let catalog = prepared.vb.as_ref().and_then(|vb| vb.module.catalog());
            Some(
                script::script(
                    &page,
                    eval,
                    catalog,
                    GENERATED,
                    prepared.origin,
                    script::Engine::Script,
                )
                .map_err(sorted)?,
            )
        }
        _ => None,
    };
    let export = HtmlExport {
        index: index(&page, options, script.is_some()),
        styles: styles(&page),
        script,
        assets: page.assets.values().cloned().collect(),
    };
    let bytes =
        export.index.len() + export.styles.len() + export.script.as_ref().map_or(0, String::len);
    let budget = ExportBudget::default();
    if bytes > budget.bytes {
        return Err(vec![Finding {
            need: Need::Budget,
            at: TextRange::empty(0.into()),
            message: format!(
                "the exported page would be {bytes} bytes, past the export budget of {}",
                budget.bytes
            ),
            notes: vec![
                "split the view into pages, or into components the page does not inline everywhere"
                    .to_owned(),
            ],
        }]);
    }
    Ok(export)
}

/// How a `web-dom` page is made.
#[derive(Debug, Clone)]
pub struct DomOptions {
    /// The page's title.
    pub title: String,
    /// The language of its text, as a BCP 47 tag.
    pub lang: String,
}

/// A `web-dom` page: the view as HTML its reader's browser lays out, styled
/// by its stylesheet, its behavior run by the Viso VM in the app the page
/// loads, which the page script calls into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomPage {
    head: String,
    body: String,
    /// `styles.css`.
    pub styles: String,
    /// `app.js`: the DOM runtime and the page's mounts, started by
    /// `visoPage(V)` with the VM.
    pub script: String,
    /// The view's behavior module, for a page whose app runs it in place of
    /// the one it was built with.
    pub module: Vec<u8>,
    /// The build hash of the module, which the app checks its own against.
    pub build: u64,
    /// The component the view mounts.
    pub component: String,
    /// Whether the renderer draws an island of it: its app then runs the
    /// module it embeds, built with the page.
    pub island: bool,
    /// The path under the project's `assets/` of each asset the page shows,
    /// written to the same path under the page's `assets/`.
    pub assets: Vec<String>,
}

impl DomPage {
    /// `index.html`, styled by the stylesheet at `styles`, its page script
    /// at `script`, then `boot`: what loads the app and hands `visoPage`
    /// its VM.
    pub fn index(&self, styles: &str, script: &str, boot: &str) -> String {
        let mut out = String::with_capacity(self.head.len() + self.body.len() + boot.len() + 128);
        out.push_str(&self.head);
        out.push_str("<link rel=\"stylesheet\" href=\"");
        html::escape_attr(styles, &mut out);
        out.push_str("\">\n</head>\n<body>\n");
        out.push_str(&self.body);
        out.push_str("\n<script src=\"");
        html::escape_attr(script, &mut out);
        out.push_str("\" defer></script>\n");
        out.push_str(boot);
        out.push_str("</body>\n</html>\n");
        out
    }
}

/// The view `compiled` mounts as a `web-dom` page.
///
/// # Errors
///
/// Every place the view needs what a page's DOM cannot have, in source
/// order.
pub fn dom(compiled: &Compiled, options: &DomOptions) -> Result<DomPage, Vec<Finding>> {
    page(compiled, options, false)
}

/// The view `compiled` mounts as a `web-hybrid` page: a `web-dom` page whose
/// `Island` is the element the renderer draws its component in.
///
/// # Errors
///
/// As [`dom`], for what lies outside the island.
pub fn hybrid(compiled: &Compiled, options: &DomOptions) -> Result<DomPage, Vec<Finding>> {
    page(compiled, options, true)
}

fn page(compiled: &Compiled, options: &DomOptions, split: bool) -> Result<DomPage, Vec<Finding>> {
    let mut prepared = prepare(compiled, &options.lang)?;
    prepared.pick_locale();
    let lower = html::Lower::new(
        prepared.vb.as_ref(),
        prepared.eval.as_mut(),
        &compiled.assets,
        false,
    )
    .on_vm();
    let mut lower = if split { lower.split() } else { lower };
    lower.view(&compiled.tree);
    lower.all_assets();
    let html::Lower {
        findings,
        out: page,
        ..
    } = lower;
    if !findings.is_empty() {
        return Err(sorted(findings));
    }
    let (Some(vb), Some(eval)) = (&prepared.vb, &prepared.eval) else {
        return Err(vec![Finding {
            need: Need::Unsupported,
            at: prepared.origin,
            message: "the view has no component to run".to_owned(),
            notes: vec!["a `web-dom` page mounts the component `src/app.vs` exports".to_owned()],
        }]);
    };
    let catalog = vb.module.catalog();
    let script = script::script(
        &page,
        eval,
        catalog,
        GENERATED,
        prepared.origin,
        script::Engine::Vm,
    )
    .map_err(sorted)?;
    let mut head = String::new();
    head.push_str("<!DOCTYPE html>\n");
    let _ = writeln!(head, "<!-- {GENERATED} -->");
    head.push_str("<html lang=\"");
    html::escape_attr(&options.lang, &mut head);
    head.push_str("\">\n<head>\n<meta charset=\"utf-8\">\n");
    head.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n");
    head.push_str("<title>");
    html::escape_text(&options.title, &mut head);
    head.push_str("</title>\n");
    let mut body = String::new();
    html::write_html(&page.root.nodes, &page.regions, &mut body);
    Ok(DomPage {
        head,
        body,
        styles: styles(&page),
        script,
        module: vb.bytes.clone(),
        build: viso_behavior::aot::build_hash(&vb.module),
        component: vb.component.clone(),
        island: split && !vb.islands.is_empty(),
        assets: page.assets.values().cloned().collect(),
    })
}

/// How a SolidJS export is made.
#[derive(Debug, Clone)]
pub struct SolidOptions {
    /// The npm package name of the project.
    pub package: String,
    /// Its version.
    pub version: String,
    /// The page's title.
    pub title: String,
    /// The language of its text, as a BCP 47 tag.
    pub lang: String,
}

/// A SolidJS export: a Vite project whose component is the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolidExport {
    /// Each file by its path in the project, in path order.
    pub files: Vec<(String, String)>,
    /// The path under the project's `assets/` of each asset the component
    /// shows, written to the same path under the export's `src/assets/`.
    pub assets: Vec<String>,
}

/// The view `compiled` mounts as a SolidJS component in a project of its own.
///
/// # Errors
///
/// Every place the view needs what the component cannot have, in source
/// order.
pub fn solid(compiled: &Compiled, options: &SolidOptions) -> Result<SolidExport, Vec<Finding>> {
    let mut prepared = prepare(compiled, &options.lang)?;
    prepared.pick_locale();
    if let Some(eval) = prepared.eval.as_mut() {
        eval.props = true;
    }
    let mut lower = html::Lower::new(
        prepared.vb.as_ref(),
        prepared.eval.as_mut(),
        &compiled.assets,
        false,
    );
    lower.view(&compiled.tree);
    lower.all_assets();
    let html::Lower {
        findings,
        out: page,
        ..
    } = lower;
    if !findings.is_empty() {
        return Err(sorted(findings));
    }
    let catalog = prepared.vb.as_ref().and_then(|vb| vb.module.catalog());
    let files = solid::project(&solid::Input {
        page: &page,
        eval: prepared.eval.as_ref(),
        catalog,
        component: compiled.component.as_ref(),
        styles: &styles(&page),
        options,
        origin: prepared.origin,
    })
    .map_err(sorted)?;
    Ok(SolidExport {
        files,
        assets: page.assets.values().cloned().collect(),
    })
}

/// What every export reads of the view: its behavior table and the
/// interpreter over its component, once nothing it cannot run is found.
struct Prepared<'a> {
    vb: Option<ViewBehavior>,
    eval: Option<eval::Eval<'a>>,
    origin: TextRange,
}

impl Prepared<'_> {
    /// Has the page pick its locale as it loads, when the catalog has more
    /// than the source's.
    fn pick_locale(&mut self) {
        let locales = self
            .vb
            .as_ref()
            .and_then(|vb| vb.module.catalog())
            .map_or(0, |catalog| catalog.locales().count());
        if locales > 1
            && let Some(eval) = self.eval.as_mut()
        {
            eval.pick_locale();
        }
    }
}

fn prepare<'a>(compiled: &'a Compiled, lang: &str) -> Result<Prepared<'a>, Vec<Finding>> {
    let origin = compiled
        .component
        .as_ref()
        .map_or_else(|| TextRange::new(0.into(), 0.into()), |c| c.source_origin);
    let vb = match view_behavior(compiled) {
        Ok(vb) => vb,
        Err(errors) => {
            return Err(errors
                .into_iter()
                .map(|e| Finding {
                    need: Need::Unsupported,
                    at: e.at.unwrap_or(origin),
                    message: e.message,
                    notes: Vec::new(),
                })
                .collect());
        }
    };
    let mut findings = Vec::new();
    let layout = compiled
        .component
        .as_ref()
        .and_then(|c| compiled.behavior.component(&c.schema.name));
    if layout.is_some() && !compiled.behavior.systems.is_empty() {
        findings.push(Finding {
            need: Need::Unsupported,
            at: origin,
            message: "the view runs a game's systems, which only the Viso runtime schedules"
                .to_owned(),
            notes: vec!["build for the browser instead: `viso build web-gpu`".to_owned()],
        });
    }
    let eval = match (layout, &vb) {
        (Some(layout), Some(vb)) => {
            match eval::Eval::new(
                Rc::clone(&vb.module),
                &compiled.behavior,
                layout,
                &compiled.natives,
                lang,
                origin,
            ) {
                Ok(eval) => Some(eval),
                Err(finding) => {
                    findings.push(finding);
                    None
                }
            }
        }
        _ => None,
    };
    if !findings.is_empty() {
        return Err(sorted(findings));
    }
    Ok(Prepared { vb, eval, origin })
}

fn sorted(mut findings: Vec<Finding>) -> Vec<Finding> {
    findings.sort_by_key(|f| (f.at.start(), f.at.end()));
    findings.dedup();
    findings
}

fn index(page: &html::Lowered, options: &HtmlOptions, scripted: bool) -> String {
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n");
    let _ = writeln!(out, "<!-- {GENERATED} -->");
    out.push_str("<html lang=\"");
    html::escape_attr(&options.lang, &mut out);
    out.push_str("\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n");
    out.push_str("<title>");
    html::escape_text(&options.title, &mut out);
    out.push_str("</title>\n<link rel=\"stylesheet\" href=\"styles.css\">\n");
    if scripted {
        out.push_str("<script src=\"app.js\" defer></script>\n");
    }
    out.push_str("</head>\n<body>\n");
    html::write_html(&page.root.nodes, &page.regions, &mut out);
    out.push_str("\n</body>\n</html>\n");
    out
}

/// The base rules every element class reads, then the theme, then the
/// page's own.
const BASE: &str = "\
*, *::before, *::after { box-sizing: border-box; }
html, body { margin: 0; width: 100%; height: 100%; }
body { font-family: var(--typography-family); font-size: var(--typography-base-size); line-height: normal; }
.vx-flex { display: flex; align-items: flex-start; }
.vx-grid { display: grid; grid-template-columns: minmax(0, 1fr); align-items: stretch; }
.vx-stack { display: grid; grid-template: minmax(0, 1fr) / minmax(0, 1fr); }
.vx-absolute { position: relative; }
.vx-scroll { display: flex; flex-direction: column; align-items: stretch; overflow: auto; }
.vx-list > * { content-visibility: auto; contain-intrinsic-block-size: auto var(--vx-row, 30px); }
.vx-list.vx-across > * { contain-intrinsic-block-size: none; contain-intrinsic-inline-size: auto var(--vx-row, 30px); }
.vx-snap:not(.vx-list) > * > *, .vx-list.vx-snap > * { scroll-snap-align: var(--vx-snap); scroll-snap-stop: var(--vx-snap-stop, normal); }
.vx-list.vx-pages > * { flex: none; block-size: 100%; }
.vx-list.vx-pages.vx-across > * { block-size: auto; inline-size: 100%; }
.vx-lanes > [style*=\"sticky\"] { grid-column: 1 / -1; }
.vx-lanes.vx-across > [style*=\"sticky\"] { grid-column: auto; grid-row: 1 / -1; }
[data-vx-away] { display: none !important; }
summary { list-style: none; }
summary::-webkit-details-marker { display: none; }
.vx-chevron::before { content: \"\"; display: inline-block; width: 0.42em; height: 0.42em; margin-inline: 0.3em 0.5em; vertical-align: 0.12em; border: solid currentColor; border-width: 0.12em 0.12em 0 0; transform: rotate(45deg); transition: transform 150ms cubic-bezier(0.33, 1, 0.68, 1); }
details[open] > .vx-chevron::before { transform: rotate(135deg); }
.vx-chevron:dir(rtl)::before { transform: rotate(-135deg); }
details[open] > .vx-chevron:dir(rtl)::before { transform: rotate(-225deg); }
.vx-radio::before { content: \"\"; display: inline-block; box-sizing: border-box; width: 1em; height: 1em; margin-inline-end: 0.5em; vertical-align: -0.15em; border-radius: 50%; border: 0.09em solid color-mix(in srgb, currentColor 60%, transparent); box-shadow: inset 0 0 0 0 currentColor; transition: border-color 150ms cubic-bezier(0.33, 1, 0.68, 1), box-shadow 150ms cubic-bezier(0.33, 1, 0.68, 1); }
.vx-radio[aria-checked=\"true\"]::before { border-color: currentColor; box-shadow: inset 0 0 0 0.21em currentColor; }
@media (prefers-reduced-motion: reduce) { .vx-chevron::before, .vx-radio::before { transition: none; } }
.vx-text { white-space: pre; user-select: none; -webkit-user-select: none; }
.vx-text.vx-selectable { user-select: text; -webkit-user-select: text; cursor: text; }
.vx-button { font: inherit; color: inherit; background: none; border: 0; border-radius: 0; padding: 0; margin: 0; text-align: start; white-space: pre; cursor: pointer; }
.vx-input { font: inherit; color: inherit; background: transparent; border: 0; padding: 0; margin: 0; }
.vx-input[aria-invalid=\"true\"] { box-shadow: inset 0 0 0 1.5px var(--colors-error, #d93a3a); }
.vx-check, .vx-range { margin: 0; accent-color: var(--vx-ink, var(--colors-primary)); }
.vx-vertical { writing-mode: vertical-lr; direction: rtl; }
.vx-knob { appearance: none; -webkit-appearance: none; width: 40px; height: 40px; border-radius: 50%; cursor: grab; background: radial-gradient(circle, #fff 0 52%, transparent 53%), conic-gradient(from 225deg, var(--vx-ink, var(--colors-primary)) calc(var(--vx-at, 0) * 270deg), color-mix(in srgb, currentColor 25%, transparent) 0 270deg, transparent 0); }
.vx-knob::-webkit-slider-thumb { -webkit-appearance: none; width: 0; height: 0; }
.vx-knob::-moz-range-thumb { width: 0; height: 0; border: 0; }
.vx-flex.vx-range-slider { display: block; position: relative; box-sizing: border-box; touch-action: none; --vx-to: right; --vx-track: color-mix(in srgb, currentColor 25%, transparent); }
:where(.vx-range-slider) { width: 160px; height: 24px; }
:where(.vx-range-slider.vx-vertical) { width: 24px; height: 160px; }
.vx-range-slider:dir(rtl) { --vx-to: left; }
.vx-range-slider.vx-vertical { --vx-to: top; }
.vx-range-slider::before { content: \"\"; position: absolute; inset-inline: 10px; inset-block-start: calc(50% - 2px); block-size: 4px; border-radius: 2px; pointer-events: none; background: linear-gradient(to var(--vx-to), var(--vx-track) calc(var(--vx-lo, 0) * 100%), var(--vx-ink, var(--colors-primary)) 0 calc(var(--vx-hi, 1) * 100%), var(--vx-track) 0); }
.vx-range-thumb { position: absolute; inset: 0; width: 100%; height: 100%; margin: 0; appearance: none; -webkit-appearance: none; background: none; pointer-events: none; outline: none; }
.vx-range-thumb.vx-over { z-index: 1; }
.vx-range-thumb::-webkit-slider-thumb { -webkit-appearance: none; pointer-events: auto; width: 20px; height: 20px; border-radius: 50%; background: #fff; box-shadow: 0 0 0 0.5px rgba(0, 0, 0, 0.12), 0 1px 3px rgba(0, 0, 0, 0.3); cursor: grab; }
.vx-range-thumb::-moz-range-thumb { pointer-events: auto; width: 20px; height: 20px; border: 0; border-radius: 50%; background: #fff; box-shadow: 0 0 0 0.5px rgba(0, 0, 0, 0.12), 0 1px 3px rgba(0, 0, 0, 0.3); cursor: grab; }
.vx-range-thumb:focus-visible::-webkit-slider-thumb { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-range-thumb:focus-visible::-moz-range-thumb { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-flex.vx-rating { flex-direction: row; gap: 4px; align-items: center; outline: none; border-radius: 4px; }
.vx-rating:not([data-read-only]) { cursor: pointer; }
.vx-rating:focus-visible { outline: 2px solid #417ed9; outline-offset: 2px; }
.vx-star { width: 22px; height: 22px; flex: none; background: color-mix(in srgb, currentColor 30%, transparent); clip-path: polygon(50% 5%, 61.8% 40%, 98% 40%, 68.8% 61.5%, 79.4% 96%, 50% 75%, 20.6% 96%, 31.2% 61.5%, 2% 40%, 38.2% 40%); }
.vx-star.vx-on { background: var(--vx-ink, #fabb21); }
.vx-flex.vx-pagination, .vx-flex.vx-breadcrumb { flex-direction: row; align-items: center; gap: 2px; }
.vx-pages { display: flex; align-items: center; gap: 2px; }
.vx-page, .vx-page-step, .vx-crumb, .vx-crumb-more { font: inherit; font-size: 14px; color: inherit; background: none; border: 0; margin: 0; padding: 4px 8px; border-radius: 6px; cursor: pointer; }
.vx-page:hover, .vx-page-step:hover:not(:disabled), .vx-crumb:hover, .vx-crumb-more:hover { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-page[aria-current] { color: var(--colors-primary); }
.vx-page-step:disabled { opacity: 0.38; cursor: default; }
.vx-page-gap { padding: 4px 8px; font-size: 14px; }
.vx-crumb, .vx-crumb-more { color: var(--colors-primary); }
.vx-crumb-sep { font-size: 14px; opacity: 0.45; padding: 0 2px; }
.vx-crumb-current { font-size: 14px; font-weight: 600; padding: 4px 8px; }
.vx-crumb[hidden], .vx-crumb-sep[hidden] { display: none; }
.vx-skeleton { flex: none; box-sizing: border-box; border-radius: 4px; gap: 8px; --vx-skel: color-mix(in srgb, var(--colors-foreground, currentColor) 20%, transparent); --vx-skel-light: color-mix(in srgb, var(--colors-background, #fff) 50%, transparent); }
.vx-skeleton:not([data-shape=\"text\"]), .vx-skel-line { background: linear-gradient(90deg, transparent 25%, var(--vx-skel-light) 50%, transparent 75%) 150% 0 / 200% 100% no-repeat, var(--vx-skel); animation: vx-skel-wave 1.5s linear infinite; }
.vx-skeleton[data-look=\"pulse\"]:not([data-shape=\"text\"]), .vx-skeleton[data-look=\"pulse\"] .vx-skel-line { background: var(--vx-skel); animation: vx-skel-pulse 1.5s ease-in-out infinite; }
.vx-skeleton[data-shape=\"rect\"][data-fit-width] { width: 120px; min-width: 120px; }
.vx-skeleton[data-shape=\"rect\"][data-fit-height] { height: 16px; min-height: 16px; }
.vx-skeleton[data-shape=\"circle\"] { border-radius: 50%; aspect-ratio: 1; }
.vx-skeleton[data-shape=\"circle\"][data-fit-width] { width: 40px; min-width: 40px; }
.vx-skeleton[data-shape=\"text\"][data-fit-width] { width: 200px; min-width: 200px; }
.vx-skel-line { display: block; flex: none; width: 100%; height: 12px; border-radius: 4px; }
.vx-skel-line:last-child:not(:first-child) { width: 60%; }
@keyframes vx-skel-wave { to { background-position: -50% 0, 0 0; } }
@keyframes vx-skel-pulse { 50% { opacity: 0.45; } }
@media (prefers-reduced-motion: reduce) { .vx-skeleton, .vx-skel-line { animation: none !important; } }
.vx-placeholder[data-loading=\"true\"] > :not(:first-child), .vx-placeholder:not([data-loading=\"true\"]) > :first-child { display: none !important; }
.vx-flex.vx-banner { flex-direction: row; align-items: stretch; gap: 12px; padding-right: 12px; box-sizing: border-box; border-radius: 8px; --vx-tone: #2978f5; background: color-mix(in srgb, var(--vx-tone) 12%, transparent); }
.vx-banner[data-tone=\"success\"] { --vx-tone: #219e59; }
.vx-banner[data-tone=\"warning\"] { --vx-tone: #ed990d; }
.vx-banner[data-tone=\"error\"] { --vx-tone: #db3333; }
.vx-banner::before { content: \"\"; flex: none; width: 4px; border-radius: 2px; background: var(--vx-tone); }
.vx-notice-text { display: flex; flex-direction: column; gap: 2px; padding: 10px; flex: 1 1 auto; min-width: 0; }
.vx-notice-title { font-size: 15px; font-weight: 600; }
.vx-notice-message { font-size: 13px; }
.vx-notice-action, .vx-notice-close { align-self: center; flex: none; font: inherit; font-size: 14px; color: var(--vx-tone); background: none; border: 0; margin: 0; padding: 4px 8px; border-radius: 6px; cursor: pointer; }
.vx-notice-close { color: inherit; }
.vx-notice-action:hover, .vx-notice-close:hover { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-flex.vx-empty-state { align-items: center; justify-content: center; gap: 8px; padding: 24px; box-sizing: border-box; text-align: center; }
.vx-empty-state .vx-notice-glyph { font-size: 48px; line-height: 1.2; opacity: 0.6; }
.vx-empty-state .vx-notice-title { font-size: 18px; }
.vx-empty-state .vx-notice-message { font-size: 14px; opacity: 0.6; }
.vx-empty-state .vx-notice-action { color: var(--colors-on-primary, #fff); background: var(--colors-primary); }
.vx-empty-state .vx-notice-action:hover { background: color-mix(in srgb, var(--colors-primary) 88%, #000); }
.vx-split { display: inline-flex; flex-direction: row; align-items: stretch; gap: 1px; }
.vx-split-main, .vx-split-more, .vx-dial-act, .vx-dial-main { font: inherit; font-size: 14px; color: var(--colors-on-primary, #fff); background: var(--colors-primary, #417ed9); border: 0; margin: 0; border-radius: 6px; cursor: pointer; }
.vx-split-main { padding: 6px 14px; }
.vx-split-more { display: flex; align-items: center; padding: 0 8px; }
.vx-split-more > svg { width: 14px; height: 14px; }
.vx-split-main:hover, .vx-split-more:hover, .vx-dial-action:hover > .vx-dial-act, .vx-dial-main:hover { background: color-mix(in srgb, var(--colors-primary, #417ed9) 88%, #000); }
.vx-split-main:active, .vx-split-more:active, .vx-dial-action:active > .vx-dial-act, .vx-dial-main:active { background: color-mix(in srgb, var(--colors-primary, #417ed9) 76%, #000); }
.vx-flex.vx-speed-dial { align-items: flex-end; gap: 12px; }
.vx-dial-actions { display: flex; flex-direction: column; align-items: flex-end; gap: 10px; padding-inline-end: 8px; }
.vx-dial-actions[hidden] { display: none; }
.vx-dial-action { display: flex; align-items: center; gap: 10px; font: inherit; color: inherit; background: none; border: 0; margin: 0; padding: 0; cursor: pointer; }
.vx-dial-caption { font-size: 13px; }
.vx-dial-act { display: flex; align-items: center; justify-content: center; width: 40px; height: 40px; border-radius: 50%; font-size: 18px; }
.vx-dial-main { width: 56px; height: 56px; border-radius: 50%; font-size: 25px; }
.vx-flex.vx-toolbar { flex-direction: row; align-items: center; gap: 4px; padding: 4px; box-sizing: border-box; overflow: hidden; }
.vx-tool, .vx-tool-more, .vx-tool-row { flex: none; display: flex; align-items: center; height: 32px; font: inherit; font-size: 14px; color: var(--colors-on-surface, inherit); background: none; border: 0; margin: 0; padding: 0 10px; border-radius: 6px; white-space: nowrap; cursor: pointer; }
.vx-tool[hidden], .vx-tool-more[hidden], .vx-tool-row[hidden] { display: none; }
.vx-tool:disabled, .vx-tool-row:disabled { opacity: 0.4; cursor: default; }
.vx-tool:hover:not(:disabled), .vx-tool-more:hover, .vx-tool-row:hover:not(:disabled), .vx-tool-row:focus-visible { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-tool:active:not(:disabled), .vx-tool-more:active, .vx-tool-row:active:not(:disabled) { background: color-mix(in srgb, currentColor 16%, transparent); }
.vx-tool-gap { flex: 1 1 0; min-width: 0; }
.vx-tool-more { justify-content: center; width: 32px; padding: 0; }
.vx-tool-more > svg { width: 16px; height: 16px; }
.vx-popover.vx-tool-panel { flex-direction: column; padding: 4px; background: var(--colors-surface, #fff); border-radius: 8px; box-shadow: 0 6px 24px rgb(0 0 0 / 0.18); }
.vx-popover.vx-tool-panel:popover-open { display: flex; }
.vx-palette-layer { position: fixed; inset: 0; z-index: 1000; display: flex; justify-content: center; align-items: flex-start; padding-top: 48px; }
.vx-palette-layer[hidden] { display: none; }
.vx-palette { width: min(480px, calc(100vw - 32px)); box-sizing: border-box; padding: 8px; display: flex; flex-direction: column; gap: 6px; background: var(--colors-surface, #fff); color: var(--colors-on-surface, inherit); border-radius: 10px; box-shadow: 0 8px 32px rgb(0 0 0 / 0.22); }
.vx-palette-field { font: inherit; color: inherit; padding: 6px 10px; border: none; border-radius: 6px; background: color-mix(in srgb, currentColor 7%, transparent); outline: none; }
.vx-palette-list { display: flex; flex-direction: column; }
.vx-palette-row { display: flex; align-items: center; gap: 12px; height: 30px; padding: 0 10px; border-radius: 6px; cursor: default; white-space: nowrap; }
.vx-palette-row[aria-selected=true] { background: color-mix(in srgb, var(--colors-primary, #36c) 14%, transparent); }
.vx-palette-title { flex: 1; overflow: hidden; text-overflow: ellipsis; }
.vx-palette-hit { color: var(--colors-primary, #36c); }
.vx-palette-keys { font-size: 0.9em; color: var(--colors-muted, #888); }
.vx-data-grid { outline: none; }
.vx-grid-body { overflow: auto; min-height: 0; min-width: 0; }
.vx-grid-row { display: grid; width: max-content; min-width: 100%; box-sizing: border-box; }
.vx-grid-head { position: sticky; top: 0; z-index: 1; background: var(--colors-surface, #f5f5f5); font-weight: 600; }
.vx-grid-header, .vx-grid-cell { padding: 0 8px; height: 28px; line-height: 28px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; box-sizing: border-box; border-bottom: 1px solid color-mix(in srgb, currentColor 12%, transparent); }
.vx-grid-header[data-sortable] { cursor: pointer; }
.vx-grid-cell[data-align=center] { text-align: center; }
.vx-grid-cell[data-align=end] { text-align: end; }
.vx-grid-row:not(.vx-grid-head):hover { background: color-mix(in srgb, currentColor 4.5%, transparent); }
.vx-grid-row[aria-selected=true] { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-data-grid:focus .vx-grid-row[aria-selected=true] { background: color-mix(in srgb, var(--colors-primary, #36c) 18%, transparent); }
.vx-data-grid:focus .vx-grid-row[data-cursor] { box-shadow: inset 0 0 0 1px var(--colors-primary, #36c); }
.vx-file-tree { outline: none; }
.vx-tree-rows { overflow: auto; min-height: 0; min-width: 0; }
.vx-tree-row { display: flex; align-items: center; gap: 2px; height: 22px; padding-inline-end: 4px; border-radius: 4px; white-space: nowrap; box-sizing: border-box; cursor: default; }
.vx-tree-row:hover { background: color-mix(in srgb, currentColor 4.5%, transparent); }
.vx-tree-row[aria-selected=true] { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-file-tree:focus .vx-tree-row[aria-selected=true] { background: color-mix(in srgb, var(--colors-primary, #36c) 18%, transparent); }
.vx-file-tree:focus .vx-tree-row[data-cursor] { box-shadow: inset 0 0 0 1px var(--colors-primary, #36c); }
.vx-tree-chevron { width: 16px; height: 16px; flex: none; }
.vx-file-tree:dir(rtl) .vx-tree-chevron { transform: scaleX(-1); }
.vx-radial-ring { box-sizing: border-box; width: 192px; height: 192px; border-radius: 50%; box-shadow: 0 8px 32px rgb(0 0 0 / 0.22); outline: none; }
.vx-radial-ring:not(:popover-open) { display: none; }
.vx-radial-ring > svg { position: absolute; inset: 0; width: 100%; height: 100%; }
.vx-radial-base { fill: var(--colors-surface, #fff); stroke: var(--colors-outline, #c4c7cf); }
.vx-radial-hub { fill: var(--colors-background, #fff); stroke: var(--colors-outline, #c4c7cf); }
.vx-radial-lit { fill: color-mix(in srgb, var(--colors-primary, #36c) 22%, transparent); display: none; }
.vx-radial-lit[data-lit] { display: inline; }
.vx-radial-item { position: absolute; width: 72px; height: 20px; margin: -10px 0 0 -36px; display: flex; align-items: center; justify-content: center; font-size: 13px; color: var(--colors-on-surface, inherit); pointer-events: none; outline: none; white-space: nowrap; }
.vx-radial-item[aria-disabled=true] { color: var(--colors-muted, #888); }
.vx-hotkey { display: inline-flex; align-items: center; justify-content: center; box-sizing: border-box; width: 160px; height: 30px; padding: 0 10px; font-size: 14px; white-space: nowrap; border: 1px solid color-mix(in srgb, currentColor 25%, transparent); border-radius: 6px; background: var(--colors-background, #fff); cursor: pointer; user-select: none; }
.vx-hotkey[data-recording] { color: var(--colors-primary, #36c); border-color: var(--colors-primary, #36c); }
.vx-tree-select { display: inline-flex; }
.vx-tree-select-field { font: inherit; color: inherit; min-width: 160px; height: 30px; padding: 0 10px; text-align: start; border: 1px solid color-mix(in srgb, currentColor 25%, transparent); border-radius: 6px; background: var(--colors-background, #fff); cursor: pointer; }
.vx-tree-select-none { color: var(--colors-muted, #888); }
.vx-tree-select-panel { box-sizing: border-box; padding: 4px; max-height: 320px; overflow: auto; background: var(--colors-surface, #fff); color: var(--colors-foreground, inherit); border: 1px solid var(--colors-outline, #c4c7cf); border-radius: var(--radius-medium, 8px); box-shadow: 0 6px 24px rgb(0 0 0 / 0.18); font-size: 14px; }
.vx-tree-select-panel:not(:popover-open) { display: none; }
.vx-tree-select-panel .vx-tree-row { height: 26px; outline: none; }
.vx-tree-select-panel .vx-tree-row:focus { box-shadow: inset 0 0 0 1px var(--colors-primary, #36c); }
.vx-tree-select-panel .vx-tree-row[aria-selected=true] { color: var(--colors-primary, #36c); }
.vx-tree-select-panel:dir(rtl) .vx-tree-chevron { transform: scaleX(-1); }
.vx-transfer { display: flex; align-items: stretch; gap: 12px; }
.vx-transfer-list { display: flex; flex-direction: column; width: 200px; height: 240px; box-sizing: border-box; border: 1px solid color-mix(in srgb, currentColor 12%, transparent); border-radius: 10px; overflow: hidden; }
.vx-transfer-title { padding: 6px 8px; font-size: 13px; }
.vx-transfer-rows { flex: 1; overflow: auto; padding: 0 4px 4px; }
.vx-transfer-row { padding: 4px 8px; border-radius: 6px; text-align: center; cursor: default; outline: none; }
.vx-transfer-row[aria-selected=true] { background: color-mix(in srgb, var(--colors-primary, #36c) 18%, transparent); }
.vx-transfer-row:focus-visible { box-shadow: inset 0 0 0 1px var(--colors-primary, #36c); }
.vx-transfer-moves { display: flex; flex-direction: column; justify-content: center; gap: 8px; }
.vx-transfer-move { font: inherit; width: 24px; height: 24px; padding: 0; border: none; border-radius: 12px; color: var(--colors-on-primary, #fff); background: var(--colors-primary, #36c); cursor: pointer; }
.vx-transfer-move:disabled { opacity: 0.4; cursor: default; }
.vx-inspector { display: flex; flex-direction: column; gap: 4px; padding: 8px; box-sizing: border-box; }
.vx-inspector-group { font-weight: 600; font-size: 13px; padding-top: 6px; }
.vx-inspector-row { display: flex; align-items: center; gap: 8px; min-height: 28px; }
.vx-inspector-name { flex: none; width: var(--vx-inspector-names, 120px); font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.vx-inspector-editor:not([type=checkbox]):not([type=color]) { font: inherit; flex: 1; min-width: 0; }
.vx-inspector-editor[type=checkbox] { margin: 0; accent-color: var(--colors-primary, #36c); }
.vx-wave { display: block; color: var(--colors-primary, #36c); touch-action: none; outline: none; }
.vx-wave[data-seekable] { cursor: pointer; }
.vx-wave:focus-visible { box-shadow: 0 0 0 2px color-mix(in srgb, var(--colors-primary, #36c) 40%, transparent); border-radius: 4px; }
.vx-wave-bars { display: block; width: 100%; height: 100%; }
.vx-wave-played { fill: currentColor; }
.vx-wave-track { fill: color-mix(in srgb, var(--colors-foreground, #000) 22%, transparent); }
.vx-voice { display: inline-flex; align-items: center; width: calc(12px * var(--vx-voice-bars, 5)); height: 28px; color: var(--colors-primary, #36c); }
.vx-voice::before { content: \"\"; flex: none; width: 0; height: 28px; }
.vx-voice-bar { flex: none; width: 7.2px; margin: 0 2.4px; border-radius: 999px; background: currentColor; }
.vx-adaptive-nav[data-layout=bar] { flex-direction: column; }
.vx-adaptive-nav:not([data-layout=bar]) { flex-direction: row; }
.vx-adaptive-nav > .vx-nav-strip { flex: none !important; align-self: stretch; min-width: 0; }
.vx-adaptive-nav:not([data-layout=bar]) > .vx-nav-strip { order: -1; height: auto !important; }
.vx-adaptive-nav[data-layout=bar] > .vx-nav-strip { width: auto !important; }
.vx-adaptive-nav[data-layout=rail] > .vx-nav-strip { width: 80px !important; }
.vx-adaptive-nav[data-layout=sidebar] > .vx-nav-strip { width: 240px !important; }
.vx-adaptive-nav > :not(.vx-nav-strip) { flex: 1 1 0 !important; min-width: 0; min-height: 0; overflow: hidden; }
.vx-adaptive-nav > :not(.vx-nav-strip) > [data-folded] { display: none !important; }
.vx-nav-list { display: flex; gap: 4px; padding: 8px; box-sizing: border-box; height: 100%; background: var(--colors-surface, #f5f5f5); }
.vx-adaptive-nav:not([data-layout=bar]) .vx-nav-list { flex-direction: column; }
.vx-nav-item { flex: 1 1 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 4px; padding: 8px; border: 0; border-radius: 16px; background: none; color: inherit; font: inherit; cursor: pointer; }
.vx-adaptive-nav:not([data-layout=bar]) .vx-nav-item { flex: none; }
.vx-adaptive-nav[data-layout=sidebar] .vx-nav-item { flex-direction: row; justify-content: flex-start; gap: 12px; }
.vx-nav-item:hover { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-nav-item[aria-selected=true] { background: color-mix(in srgb, var(--colors-primary, #36c) 20%, transparent); }
.vx-nav-icon { width: 16px; height: 16px; flex: none; }
.vx-adaptive-split > .vx-pane-divider + * { flex: 1 1 0 !important; min-width: 0; }
.vx-adaptive-split > .vx-pane-divider + * + * { display: none !important; }
.vx-adaptive-split > :first-child { flex: none !important; min-width: 0; }
.vx-leaf.vx-pane-divider { flex: none; width: 1px; height: auto; align-self: stretch; background: var(--colors-outline, #ccc); }
.vx-adaptive-split[data-stacked] > .vx-pane-divider, .vx-adaptive-split > [data-folded] { display: none !important; }
.vx-adaptive-split[data-stacked] > :first-child { flex: 1 1 0 !important; }
.vx-doc { line-height: 1.5; user-select: none; overflow-wrap: anywhere; }
.vx-document[data-selectable] > .vx-doc { user-select: text; }
.vx-doc > :first-child { margin-top: 0; }
.vx-doc > :last-child { margin-bottom: 0; }
.vx-doc :is(p, ul, ol, blockquote, pre, table, hr) { margin: 0 0 0.75em; }
.vx-doc :is(h1, h2, h3, h4, h5, h6) { margin: 1em 0 0.5em; line-height: 1.25; }
.vx-doc li > p { margin: 0; }
.vx-doc li.vx-task { list-style: none; }
.vx-doc li.vx-task > input { margin: 0 0.4em 0 -1.3em; vertical-align: middle; }
.vx-doc li.vx-task > p:first-of-type { display: inline; }
.vx-doc a { color: var(--colors-primary, #36c); }
.vx-doc code { font-family: ui-monospace, monospace; font-size: 0.875em; background: color-mix(in srgb, currentColor 10%, transparent); border-radius: 4px; padding: 0.1em 0.3em; }
.vx-doc pre { overflow-x: auto; padding: 0.75em; border-radius: 6px; background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-doc pre > code { background: none; padding: 0; }
.vx-doc blockquote { padding-left: 0.9em; border-left: 3px solid var(--colors-outline, #ccc); color: var(--colors-muted, #666); }
.vx-doc table { border-collapse: collapse; display: block; overflow-x: auto; }
.vx-doc :is(th, td) { border: 1px solid var(--colors-outline, #ccc); padding: 0.3em 0.6em; }
.vx-doc th { background: var(--colors-surface, #f5f5f5); }
.vx-doc hr { border: 0; border-top: 1px solid var(--colors-outline, #ccc); }
.vx-leaf.vx-split-bar { flex: 0 0 6px; width: auto; height: auto; align-self: stretch; background: var(--colors-outline, #ccc); cursor: col-resize; touch-action: none; }
.vx-split-bar[data-axis=column] { cursor: row-resize; }
.vx-split-bar:hover { background: var(--colors-muted, #999); }
.vx-split-bar.vx-dragging { background: var(--colors-primary, #36c); }
.vx-split-bar:focus-visible { outline: 2px solid var(--colors-primary, #36c); outline-offset: -2px; }
.vx-dock { position: relative; display: flex; overflow: hidden; }
.vx-dock-body, .vx-dock-split { display: flex; flex: 1 1 0px; min-width: 0; min-height: 0; align-items: stretch; }
.vx-dock-split[data-axis=column] { flex-direction: column; }
.vx-dock-bar { flex: 0 0 4px; background: var(--colors-outline, #ccc); cursor: col-resize; touch-action: none; }
.vx-dock-split[data-axis=column] > .vx-dock-bar { cursor: row-resize; }
.vx-dock-bar:hover, .vx-dock-bar.vx-dragging { background: var(--colors-primary, #36c); }
.vx-dock-bar:focus-visible { outline: 2px solid var(--colors-primary, #36c); outline-offset: -2px; }
.vx-dock-group { display: flex; flex-direction: column; flex: 1 1 0px; min-width: 0; min-height: 0; }
.vx-dock-strip { display: flex; flex: 0 0 auto; overflow: hidden; background: var(--colors-surface, #f5f5f5); }
.vx-dock-tab { font: inherit; font-size: 12px; padding: 7px 12px 5px; border: 0; border-bottom: 2px solid transparent; background: none; color: var(--colors-muted, #777); cursor: default; white-space: nowrap; touch-action: none; }
.vx-dock-tab[aria-selected=true] { color: var(--colors-foreground, #222); border-bottom-color: var(--colors-primary, #36c); }
.vx-dock-tab.vx-dragging { opacity: 0.6; }
.vx-dock-tab:focus-visible { outline: 2px solid var(--colors-primary, #36c); outline-offset: -2px; }
.vx-dock-area { display: flex; flex: 1 1 0px; min-width: 0; min-height: 0; }
.vx-dock-area > .vx-dock-panel { flex: 1 1 0px; min-width: 0; min-height: 0; width: auto !important; height: auto !important; }
.vx-dock-area > .vx-dock-panel[data-folded] { display: none; }
.vx-dock-hint { position: absolute; pointer-events: none; border-radius: 4px; background: color-mix(in srgb, var(--colors-primary, #36c) 22%, transparent); }
.vx-popover.vx-tour-bubble { box-sizing: border-box; width: 280px; padding: 14px; gap: 8px; flex-direction: column; background: var(--colors-background, #fff); border: 1px solid color-mix(in srgb, var(--colors-primary, #36c) 60%, transparent); border-radius: 10px; }
.vx-popover.vx-tour-bubble:popover-open { display: flex; }
.vx-tour-title { font-size: 16px; font-weight: 600; }
.vx-tour-text { font-size: 14px; }
.vx-tour-row { display: flex; align-items: center; gap: 6px; }
.vx-tour-count { flex: 1; font-size: 12px; opacity: 0.6; }
.vx-tour-row > button { font: inherit; font-size: 14px; border: 0; border-radius: 6px; padding: 6px 12px; color: inherit; background: none; cursor: pointer; }
.vx-tour-row > button:disabled { opacity: 0.4; cursor: default; }
.vx-tour-row > .vx-tour-next { color: var(--colors-on-primary, #fff); background: var(--colors-primary, #36c); }
.vx-flex.vx-timeline { list-style: none; margin: 0; padding: 0; align-items: stretch; --vx-rail: color-mix(in srgb, var(--colors-foreground, currentColor) 30%, transparent); }
.vx-tl-entry { display: flex; gap: 12px; }
.vx-tl-rail { display: flex; flex-direction: column; align-items: center; flex: none; }
.vx-tl-dot { flex: none; width: 12px; height: 12px; box-sizing: border-box; border-radius: 50%; background: var(--colors-background, #fff); border: 2px solid var(--vx-rail); }
.vx-tl-entry[data-state=\"done\"] .vx-tl-dot { background: var(--vx-rail); border: 0; }
.vx-tl-entry[data-state=\"current\"] .vx-tl-dot { border: 3px solid var(--colors-primary); }
.vx-tl-line { flex: 1 1 auto; width: 2px; background: var(--vx-rail); }
.vx-tl-entry:last-child .vx-tl-line { display: none; }
.vx-tl-text { display: flex; flex-direction: column; align-items: flex-start; gap: 2px; padding-bottom: 16px; min-width: 0; }
.vx-tl-title { font-size: 15px; }
.vx-tl-time, .vx-tl-detail { opacity: 0.6; }
.vx-tl-time { font-size: 12px; }
.vx-tl-detail { font-size: 13px; }
.vx-icon { display: block; flex: none; overflow: visible; color: var(--vx-icon-ink); }
.vx-image { display: block; object-fit: contain; }
.vx-video { display: block; object-fit: contain; }
.vx-layer { position: fixed; inset: 0; width: auto; height: auto; max-width: none; max-height: none; margin: 0; padding: 0; border: 0; color: inherit; z-index: 1; }
:where(dialog.vx-layer) { background: rgba(0, 0, 0, 0.32); }
.vx-layer::backdrop { background: transparent; }
dialog.vx-layer:not([open]), .vx-layer[hidden] { display: none; }
.vx-toast { pointer-events: none; }
.vx-toast > * { pointer-events: auto; }
.vx-mask { display: block; mask: center / contain no-repeat; -webkit-mask: center / contain no-repeat; }
.vx-pattern { display: block; background: 0 0 repeat; }
.vx-link { color: #0066cc; text-decoration: underline; cursor: pointer; }
.vx-chip { display: inline-flex; align-items: center; box-sizing: border-box; height: 32px; padding: 0 12px; border: 1px solid color-mix(in srgb, currentColor 40%, transparent); border-radius: 8px; background-color: transparent; color: inherit; font: inherit; font-weight: 500; line-height: 1; white-space: nowrap; cursor: pointer; transition: background-color 150ms cubic-bezier(0.33, 1, 0.68, 1), border-color 150ms cubic-bezier(0.33, 1, 0.68, 1); }
.vx-chip[aria-pressed]::before { content: \"\\2713\"; flex: none; width: 0; margin-inline: 0; overflow: hidden; text-align: center; transition: width 150ms cubic-bezier(0.33, 1, 0.68, 1), margin 150ms cubic-bezier(0.33, 1, 0.68, 1); }
.vx-chip[aria-pressed=\"true\"] { border-color: transparent; background-color: color-mix(in srgb, currentColor 16%, transparent); }
.vx-chip[aria-pressed=\"true\"]::before { width: 18px; margin-inline: -4px 8px; }
.vx-chip[data-removable=\"true\"]::after { content: \"\\00d7\"; flex: none; width: 18px; margin-inline: 8px -4px; font-size: 18px; text-align: center; opacity: 0.8; }
@media (prefers-reduced-motion: reduce) { .vx-chip, .vx-chip::before { transition: none; } }
.vx-popup { position: relative; }
.vx-popup > :nth-child(n+2):not([popover]) { position: absolute; top: 100%; left: 0; z-index: 10; margin-top: 6px; }
.vx-popup:not([data-open=\"true\"]) > :nth-child(n+2):not([popover]) { display: none; }
.vx-popover { position: fixed; inset: auto; margin: 0; border: 0; padding: 0; overflow: visible; color: inherit; background: transparent; }
.vx-popover:focus { outline: none; }
.vx-popover[data-arrow]::before { content: \"\"; position: absolute; z-index: -1; left: var(--vx-arrow-x); top: var(--vx-arrow-y); width: 12px; height: 12px; background: var(--vx-arrow); transform: rotate(45deg); }
.vx-tooltip { position: relative; }
.vx-tooltip[data-tip]::after { content: attr(data-tip); position: absolute; z-index: 1000; left: 50%; top: calc(100% + 6px); transform: translateX(-50%); width: max-content; max-width: 280px; box-sizing: border-box; padding: 4px 8px 5px; border-radius: 6px; background: rgba(28, 28, 30, 0.96); color: #fff; font-size: 12px; line-height: 1.35; white-space: normal; text-align: start; pointer-events: none; box-shadow: 0 2px 8px rgba(0, 0, 0, 0.18); opacity: 0; visibility: hidden; transition: opacity 0.12s, visibility 0s linear 0.12s; }
.vx-tooltip[data-tip][data-side=\"1\"]::after { top: auto; bottom: calc(100% + 6px); }
.vx-tooltip[data-tip][data-side=\"2\"]::after { top: 50%; left: auto; right: calc(100% + 6px); transform: translateY(-50%); }
.vx-tooltip[data-tip][data-side=\"3\"]::after { top: 50%; left: calc(100% + 6px); transform: translateY(-50%); }
.vx-tooltip[data-tip]:hover::after, .vx-tooltip[data-tip]:focus-within::after { opacity: 1; visibility: visible; transition-delay: var(--vx-tip-delay, 500ms); }
.vx-menu-panel { box-sizing: border-box; min-width: 180px; background: var(--colors-surface, #fff); color: var(--colors-foreground, inherit); border: 1px solid var(--colors-outline, #c4c7cf); border-radius: var(--radius-medium, 8px); box-shadow: 0 6px 24px rgb(0 0 0 / 0.18); font-size: 14px; }
.vx-menu-panel:not(:popover-open) { display: none; }
.vx-menu-item, .vx-menu-title { display: flex; align-items: center; box-sizing: border-box; border-radius: 5px; white-space: nowrap; cursor: default; outline: none; user-select: none; -webkit-user-select: none; }
.vx-menu-item { padding: 5px 12px 5px 10px; }
.vx-menu-item:focus, .vx-menu-title:focus-visible, .vx-menu-title[aria-expanded=\"true\"] { background: color-mix(in srgb, var(--colors-primary, #417ed9) 14%, transparent); }
.vx-menu-item[data-viso-off], .vx-menu-title[data-viso-off] { opacity: 0.4; }
.vx-menu-mark { flex: none; width: 20px; }
.vx-menu-item[aria-checked=\"true\"] > .vx-menu-mark::before { content: \"\\2713\"; }
.vx-menu-item[role=\"menuitemradio\"][aria-checked=\"true\"] > .vx-menu-mark::before { content: \"\\2022\"; }
.vx-menu-panel:not(:has(> .vx-menu-item[aria-checked])) > .vx-menu-item > .vx-menu-mark { display: none; }
.vx-menu-label { flex: 1; }
.vx-menu-key, .vx-menu-item[aria-haspopup]::after { margin-inline-start: 24px; color: var(--colors-muted, currentColor); }
.vx-menu-item[aria-haspopup]::after { content: \"\\203a\"; }
.vx-menu-rule { flex: none; height: 1px; margin: 4px 0; background: var(--colors-outline, #c4c7cf); }
.vx-menubar { padding: 2px 4px; font-size: 14px; }
.vx-menu-title { padding: 4px 8px; }
.vx-code { position: relative; display: inline-flex; align-self: center; }
.vx-code-cells { display: flex; gap: 8px; }
.vx-code-cell { box-sizing: border-box; display: flex; align-items: center; justify-content: center; width: 44px; height: 52px; border: 1px solid #c4c7cf; border-radius: 10px; background: rgba(110, 115, 125, 0.06); font-size: 24px; font-weight: 600; }
.vx-code-cell[data-active] { border: 2px solid #417ed9; }
.vx-code-cell[data-caret]::after { content: \"\"; width: 2px; height: 28px; border-radius: 1px; background: #417ed9; }
.vx-code[data-invalid=\"true\"] .vx-code-cell { border: 2px solid #d93025; background: rgba(217, 48, 37, 0.06); }
.vx-code-value { position: absolute; inset: 0; width: 100%; height: 100%; box-sizing: border-box; margin: 0; padding: 0; border: 0; outline: none; background: transparent; color: transparent; caret-color: transparent; font-size: 16px; letter-spacing: 0; }
.vx-code-value::selection { background: transparent; }
.vx-code.vx-shake .vx-code-cells { animation: vx-shake 0.42s; }
@keyframes vx-shake { 14% { transform: translateX(-10px); } 28% { transform: translateX(9px); } 42% { transform: translateX(-7px); } 56% { transform: translateX(5px); } 70% { transform: translateX(-3px); } 85% { transform: translateX(1.5px); } }
@media (prefers-reduced-motion: reduce) { .vx-code.vx-shake .vx-code-cells { animation: none; } }
select.vx-select { display: block; box-sizing: border-box; min-width: 120px; margin: 0; padding: 5px 8px; font: inherit; color: inherit; border: 1px solid #c4c7cf; border-radius: 6px; background-color: var(--colors-background, #fff); }
select.vx-select:focus-visible { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-multi-field { display: flex; align-items: center; gap: 6px; box-sizing: border-box; min-width: 120px; width: 100%; margin: 0; padding: 5px 8px 5px 10px; font: inherit; color: inherit; text-align: start; border: 1px solid var(--colors-outline, #c4c7cf); border-radius: 6px; background: var(--colors-background, #fff); cursor: default; }
.vx-multi-field:hover, .vx-multi-field[aria-expanded=\"true\"] { background: var(--colors-surface, #f4f5f7); }
.vx-multi-field:focus-visible { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-multi-caption { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.vx-multi-none { color: var(--colors-muted, #777); }
.vx-multi-chevron { flex: none; width: 6px; height: 6px; border-right: 1.5px solid currentColor; border-bottom: 1.5px solid currentColor; transform: translateY(-2px) rotate(45deg); opacity: 0.6; }
.vx-multi-panel { box-sizing: border-box; padding: 5px; max-height: 320px; overflow: auto; background: var(--colors-surface, #fff); color: var(--colors-foreground, inherit); border: 1px solid var(--colors-outline, #c4c7cf); border-radius: var(--radius-medium, 8px); box-shadow: 0 6px 24px rgb(0 0 0 / 0.18); font-size: 14px; }
.vx-multi-panel:not(:popover-open) { display: none; }
.vx-multi-option { display: flex; align-items: center; gap: 8px; padding: 5px 12px 5px 8px; border-radius: 5px; white-space: nowrap; user-select: none; -webkit-user-select: none; }
.vx-multi-option:hover, .vx-multi-option:has(:focus-visible) { background: color-mix(in srgb, var(--colors-primary, #417ed9) 14%, transparent); }
.vx-multi-option > input { margin: 0; accent-color: var(--colors-primary, #417ed9); }
.vx-flex.vx-tags { flex-flow: row wrap; align-items: center; gap: 6px; box-sizing: border-box; padding: 6px; border: 1px solid var(--colors-outline, #c4c7cf); border-radius: 8px; background: var(--colors-background, #fff); cursor: text; }
.vx-tags:focus-within { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-tag { display: inline-flex; align-items: center; gap: 4px; box-sizing: border-box; min-height: 32px; padding: 0 6px 0 12px; border: 1px solid var(--colors-outline, #c4c7cf); border-radius: 8px; font-size: 14px; white-space: nowrap; cursor: default; }
.vx-tag-remove { display: inline-flex; align-items: center; justify-content: center; width: 18px; height: 18px; margin: 0; padding: 0; border: 0; border-radius: 50%; color: inherit; background: transparent; font: inherit; cursor: pointer; }
.vx-tag-remove::before { content: \"\\00d7\"; font-size: 15px; line-height: 1; }
.vx-tag-remove:hover, .vx-tag-remove:focus-visible { background: color-mix(in srgb, currentColor 12%, transparent); outline: none; }
.vx-tags-input { flex: 1 0 120px; min-width: 120px; margin: 0; padding: 4px 2px; border: 0; outline: none; font: inherit; font-size: 14px; color: inherit; background: transparent; }
.vx-calendar { display: inline-flex; flex-direction: column; gap: 6px; box-sizing: border-box; padding: 8px; user-select: none; -webkit-user-select: none; }
.vx-cal-bar { display: flex; align-items: center; gap: 4px; }
.vx-cal-title { flex: 1; text-align: center; font-weight: 600; }
.vx-cal-nav { width: 32px; height: 32px; margin: 0; padding: 0; border: 0; border-radius: 8px; color: inherit; background: transparent; cursor: pointer; }
.vx-cal-nav::before { content: \"\"; display: inline-block; width: 7px; height: 7px; border-left: 1.5px solid currentColor; border-bottom: 1.5px solid currentColor; transform: translateX(2px) rotate(45deg); }
.vx-cal-nav[data-by=\"1\"]::before { transform: translateX(-2px) rotate(-135deg); }
.vx-calendar:dir(rtl) .vx-cal-nav::before { scale: -1 1; }
.vx-cal-nav:hover, .vx-cal-day:hover:not(:disabled) { background: color-mix(in srgb, currentColor 10%, transparent); }
.vx-cal-grid { border-collapse: collapse; }
.vx-cal-grid th { width: 36px; height: 28px; padding: 0; font-size: 12px; font-weight: 500; color: var(--colors-muted, #777); }
.vx-cal-grid td { padding: 1px; }
.vx-cal-day { display: block; width: 34px; height: 34px; margin: 0; padding: 0; border: 0; border-radius: 50%; font: inherit; font-size: 14px; color: inherit; background: transparent; cursor: pointer; }
.vx-cal-day.vx-cal-other { opacity: 0.45; }
.vx-cal-day[aria-current=\"date\"] { box-shadow: inset 0 0 0 1px var(--colors-primary, #417ed9); }
.vx-cal-day[aria-selected=\"true\"] { color: var(--colors-on-primary, #fff); background: var(--colors-primary, #417ed9); }
.vx-cal-day:disabled { opacity: 0.3; cursor: default; }
.vx-cal-day:focus-visible, .vx-cal-nav:focus-visible { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-cal-day.vx-cal-band { border-radius: 0; color: inherit; background: color-mix(in srgb, var(--colors-primary, #417ed9) 18%, transparent); }
.vx-cal-day.vx-cal-band.vx-cal-preview { background: color-mix(in srgb, var(--colors-primary, #417ed9) 8%, transparent); }
.vx-cal-day.vx-cal-first { border-start-start-radius: 50%; border-end-start-radius: 50%; }
.vx-cal-day.vx-cal-last { border-start-end-radius: 50%; border-end-end-radius: 50%; }
.vx-cal-day.vx-cal-band:is(.vx-cal-first, .vx-cal-last):not(.vx-cal-preview), .vx-cal-day.vx-cal-preview[aria-selected=\"true\"] { color: var(--colors-on-primary, #fff); background: var(--colors-primary, #417ed9); }
.vx-calendar[data-range] .vx-cal-grid td { padding: 1px 0; }
.vx-calendar[data-range] .vx-cal-day { width: 36px; }
.vx-cal-day.vx-cal-near { opacity: 0.4; }
.vx-flex.vx-date-range { flex-direction: row; align-items: center; gap: 6px; }
.vx-date-range-dash { color: var(--colors-muted, #777); }
.vx-dated-input { box-sizing: border-box; min-width: 140px; margin: 0; padding: 5px 8px; font: inherit; color: inherit; border: 1px solid var(--colors-outline, #c4c7cf); border-radius: 6px; background: var(--colors-background, #fff); }
.vx-dated-input:focus-visible { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-wheel { position: relative; box-sizing: border-box; width: 120px; height: 160px; overflow: hidden; outline: none; user-select: none; -webkit-user-select: none; }
.vx-wheel::before { content: \"\"; position: absolute; inset-inline: 4px; top: 64px; height: 32px; border-radius: 8px; background: color-mix(in srgb, currentColor 9%, transparent); pointer-events: none; }
.vx-wheel:focus-visible { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-wheel-list { position: relative; box-sizing: border-box; width: 100%; height: 100%; overflow-y: auto; scroll-snap-type: y mandatory; padding: 64px 0; scrollbar-width: none; mask-image: linear-gradient(transparent, #000 35%, #000 65%, transparent); }
.vx-wheel-list::-webkit-scrollbar { display: none; }
.vx-wheel-option { display: flex; align-items: center; justify-content: center; height: 32px; scroll-snap-align: center; white-space: nowrap; color: var(--colors-muted, #777); cursor: default; }
.vx-wheel-option[aria-selected=\"true\"] { color: inherit; font-weight: 600; }
.vx-combo, .vx-search { display: inline-flex; flex-direction: column; min-width: 160px; }
.vx-search { min-width: 200px; }
.vx-listed-value { box-sizing: border-box; width: 100%; font: inherit; padding: 6px 10px; border: 1px solid #c4c7cf; border-radius: 6px; background: #fff; color: inherit; }
.vx-listed-value:focus-visible { outline: 2px solid #417ed9; outline-offset: 1px; }
.vx-color { display: inline-flex; flex-direction: column; gap: 10px; min-width: 160px; }
.vx-color-value { display: block; box-sizing: border-box; width: 100%; height: 40px; margin: 0; padding: 0; border: 0; border-radius: 6px; background: none; cursor: pointer; }
.vx-color-value::-webkit-color-swatch-wrapper { padding: 0; }
.vx-color-value::-webkit-color-swatch { border: 0; border-radius: 6px; }
.vx-color-value::-moz-color-swatch { border: 0; border-radius: 6px; }
.vx-stepper { display: inline-flex; box-sizing: border-box; width: 96px; height: 32px; border-radius: 8px; background-color: color-mix(in srgb, currentColor 8%, transparent); user-select: none; -webkit-user-select: none; touch-action: manipulation; }
.vx-step { flex: 1; display: flex; align-items: center; justify-content: center; margin: 2px; padding: 0; border: 0; border-radius: 6px; background-color: transparent; color: inherit; font: inherit; font-size: 20px; line-height: 1; cursor: pointer; }
.vx-step + .vx-step { position: relative; }
.vx-step + .vx-step::before { content: \"\"; position: absolute; inset-inline-start: -2.5px; top: 25%; height: 50%; width: 1px; background-color: color-mix(in srgb, currentColor 25%, transparent); }
.vx-step:active:not(.vx-spent) { background-color: color-mix(in srgb, currentColor 14%, transparent); }
.vx-step.vx-spent { opacity: 0.3; cursor: default; }
.vx-segmented { position: relative; isolation: isolate; border-radius: 8px; background-color: color-mix(in srgb, var(--vx-ink, currentColor) 10%, transparent); user-select: none; -webkit-user-select: none; }
.vx-segmented::before { content: \"\"; position: absolute; z-index: -1; left: 0; top: 2px; bottom: 2px; width: var(--vx-thumb-w, 0px); transform: translateX(var(--vx-thumb-x, 0px)); border-radius: 6px; background-color: color-mix(in srgb, var(--vx-ink, currentColor) 24%, transparent); box-shadow: 0 1px 4px rgb(0 0 0 / 0.2); transition: transform 300ms cubic-bezier(0.25, 1, 0.5, 1), width 300ms cubic-bezier(0.25, 1, 0.5, 1); }
.vx-segment { display: flex; align-items: center; justify-content: center; box-sizing: border-box; min-height: 28px; padding: 5px 12px; text-align: center; cursor: pointer; background: linear-gradient(color-mix(in srgb, var(--vx-ink, currentColor) 20%, transparent), color-mix(in srgb, var(--vx-ink, currentColor) 20%, transparent)) left center / 1px 50% no-repeat; transition: background-size 150ms cubic-bezier(0.33, 1, 0.68, 1); }
.vx-segment:dir(rtl) { background-position: right center; }
.vx-segment:first-child, .vx-segment[aria-checked=\"true\"], .vx-segment[aria-checked=\"true\"] + .vx-segment { background-size: 0 50%; }
@media (prefers-reduced-motion: reduce) { .vx-segmented::before, .vx-segment { transition: none; } }
.vx-badge { display: inline-flex; align-items: center; justify-content: center; box-sizing: border-box; min-width: 1.4545em; height: 1.4545em; padding: 0 0.3636em; border-radius: 999px; background-color: #b3261e; color: #fff; font-weight: 500; line-height: 1; white-space: nowrap; }
.vx-badge.vx-dot { min-width: 8px; width: 8px; height: 8px; padding: 0; }
.vx-avatar { display: inline-flex; align-items: center; justify-content: center; overflow: hidden; border-radius: 50%; color: #fff; font-weight: 500; line-height: 1; background-size: cover; background-position: center; user-select: none; }
.vx-progress, .vx-ring, .vx-spinner { color: var(--colors-primary); }
.vx-progress { width: 160px; height: 4px; }
.vx-ring { width: 32px; height: 32px; }
.vx-spinner { width: 20px; height: 20px; }
.vx-progress { position: relative; overflow: hidden; border-radius: 9999px; background: color-mix(in srgb, currentColor 20%, transparent); }
.vx-progress::before { content: \"\"; position: absolute; inset-block: 0; inset-inline-start: 0; width: calc(var(--vx-at, 0) * 100%); border-radius: inherit; background: currentColor; transition: width 250ms cubic-bezier(0.33, 1, 0.68, 1); }
.vx-progress:not([aria-valuenow])::before { width: 40%; animation: vx-sweep 1.6s cubic-bezier(0.4, 0, 0.2, 1) infinite; }
.vx-progress:not([aria-valuenow]):dir(rtl)::before { animation-direction: reverse; }
.vx-ring, .vx-spinner { border-radius: 50%; mask: radial-gradient(farthest-side, transparent calc(80% - 0.5px), #000 80%); -webkit-mask: radial-gradient(farthest-side, transparent calc(80% - 0.5px), #000 80%); }
.vx-ring { background: conic-gradient(currentColor calc(var(--vx-at, 0) * 1turn), color-mix(in srgb, currentColor 20%, transparent) 0); transition: --vx-at 250ms cubic-bezier(0.33, 1, 0.68, 1); }
.vx-ring:not([aria-valuenow]) { background: conic-gradient(currentColor 0.27turn, color-mix(in srgb, currentColor 20%, transparent) 0); animation: vx-turn 1.2s linear infinite; }
.vx-spinner { background: conic-gradient(transparent 0.1turn, currentColor); animation: vx-turn 0.9s linear infinite; }
.vx-level, .vx-needle { color: var(--colors-primary); }
.vx-level { width: 160px; height: 8px; position: relative; overflow: hidden; border-radius: 2px; background: color-mix(in srgb, currentColor 20%, transparent); }
.vx-level::before { content: \"\"; position: absolute; inset-block: 0; inset-inline-start: 0; width: calc(var(--vx-at, 0) * 100%); background: currentColor; }
.vx-level.vx-upright { width: 8px; height: 120px; }
.vx-level.vx-upright::before { inset-block: auto 0; inset-inline: 0; width: auto; height: calc(var(--vx-at, 0) * 100%); }
.vx-needle { width: 120px; height: 96px; background: conic-gradient(from -135deg at 50% 55%, currentColor calc(var(--vx-at, 0) * 270deg), color-mix(in srgb, currentColor 20%, transparent) 0 270deg, transparent 0); mask: radial-gradient(circle at 50% 55%, transparent 36px, #000 37px 46px, transparent 47px); -webkit-mask: radial-gradient(circle at 50% 55%, transparent 36px, #000 37px 46px, transparent 47px); }
.vx-qr { width: 160px; height: 160px; background: #fff; }
.vx-dialog { box-sizing: border-box; width: min(312px, calc(100vw - 48px)); padding: 24px 24px 20px; border: 0; border-radius: 28px; background: var(--colors-surface); color: var(--colors-on-surface); box-shadow: 0 8px 32px rgb(0 0 0 / 0.24); }
.vx-dialog::backdrop { background: rgb(0 0 0 / 0.32); }
.vx-dialog > h2 { margin: 0 0 16px; font-size: 24px; font-weight: 400; line-height: 1.33; }
.vx-dialog > p { margin: 0 0 24px; font-size: 14px; line-height: 1.43; color: var(--colors-muted); }
.vx-dialog-buttons { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; }
.vx-dialog-buttons > button { font: inherit; font-size: 14px; font-weight: 500; min-height: 40px; padding: 0 12px; border: 0; border-radius: 20px; background: none; color: var(--colors-primary); cursor: pointer; }
.vx-dialog-buttons > button:hover { background: color-mix(in srgb, currentColor 8%, transparent); }
.vx-dialog-buttons > .vx-destructive { color: var(--colors-error); }
.vx-sheet { width: min(640px, 100vw); max-width: 100vw; margin: auto auto 0; padding: 8px 0 max(8px, env(safe-area-inset-bottom)); border-radius: 28px 28px 0 0; }
.vx-sheet > h2 { margin: 16px 24px 4px; font-size: 16px; font-weight: 500; }
.vx-sheet > p { margin: 0 24px 8px; }
.vx-sheet > .vx-dialog-buttons { flex-direction: column; gap: 0; }
.vx-sheet > .vx-dialog-buttons > button { min-height: 56px; padding: 0 24px; border-radius: 0; text-align: start; font-size: 16px; font-weight: 400; color: var(--colors-on-surface); }
.vx-sheet > .vx-dialog-buttons > .vx-destructive { color: var(--colors-error); }
@media (prefers-reduced-motion: no-preference) { .vx-dialog[open] { animation: vx-rise 220ms cubic-bezier(0.33, 1, 0.68, 1); } .vx-sheet[open] { animation-name: vx-slide; } }
@keyframes vx-rise { from { opacity: 0; transform: scale(0.92); } }
@keyframes vx-slide { from { transform: translateY(100%); } }
@property --vx-at { syntax: \"<number>\"; inherits: false; initial-value: 0; }
@keyframes vx-sweep { from { inset-inline-start: -40%; } to { inset-inline-start: 100%; } }
@keyframes vx-turn { to { transform: rotate(1turn); } }
@media (prefers-reduced-motion: reduce) { .vx-progress::before, .vx-ring { transition: none; } }
";

fn styles(page: &html::Lowered) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "/* {GENERATED} */");
    out.push_str(&css::theme_rule(&viso_behavior::theme::default_theme()));
    if page.device {
        out.push_str(":root { --viso-px: 1px; }\n");
        out.push_str("@media (resolution >= 2dppx) { :root { --viso-px: 0.5px; } }\n");
        out.push_str("@media (resolution >= 3dppx) { :root { --viso-px: 0.3333px; } }\n");
    }
    out.push_str(BASE);
    let _ = writeln!(out, "body {{ color: {}; }}", html::TEXT_COLOR);
    page.sheet.write(&mut out);
    out
}

/// The names `runtime`'s top level declares more than once, which a module
/// refuses to load.
#[cfg(test)]
fn redeclared(runtime: &str) -> Vec<&str> {
    let mut seen = std::collections::HashSet::new();
    runtime
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("export ").unwrap_or(line);
            ["const ", "let ", "function ", "class "]
                .iter()
                .find_map(|keyword| line.strip_prefix(keyword))
        })
        .filter_map(|rest| {
            rest.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .next()
        })
        .filter(|name| !seen.insert(*name))
        .collect()
}
