//! The gallery's Rust widgets: samples of the controls a `.vs` view cannot
//! name yet, each a small widget the pages name.

mod kit;

mod content;
mod menus;
mod panes;
mod pickers;

use viso::native::{NativeLibrary, NativeWidget, WidgetImpl};

use content::{GlyphsSample, HtmlSample, MarkdownSample, SkeletonSample};
use menus::{ContextMenuSample, MenuBarSample, MenuButtonSample, PopoverSample, TooltipSample};
use panes::{
    AdaptiveNavigationSample, AdaptiveSplitSample, DataGridSample, DockSample, FileTreeSample,
    SplitterSample,
};
use pickers::{
    CalendarSample, DatePickerSample, RangeSliderSample, SelectSample, TimePickerSample,
};

kit::rust_widgets!(
    CalendarSample,
    DatePickerSample,
    TimePickerSample,
    SelectSample,
    RangeSliderSample,
    MenuButtonSample,
    ContextMenuSample,
    MenuBarSample,
    PopoverSample,
    TooltipSample,
    SplitterSample,
    DockSample,
    DataGridSample,
    FileTreeSample,
    MarkdownSample,
    HtmlSample,
    SkeletonSample,
    AdaptiveSplitSample,
    AdaptiveNavigationSample,
    GlyphsSample,
);

/// The package's native libraries: the samples' schema.
pub static NATIVES: &[&NativeLibrary] = &[&SAMPLES];

/// The package's Rust widgets.
pub static WIDGETS: &[WidgetImpl] = &[
    WidgetImpl {
        name: "CalendarSample",
        new: || Box::<CalendarSample>::default(),
    },
    WidgetImpl {
        name: "DatePickerSample",
        new: || Box::<DatePickerSample>::default(),
    },
    WidgetImpl {
        name: "TimePickerSample",
        new: || Box::<TimePickerSample>::default(),
    },
    WidgetImpl {
        name: "SelectSample",
        new: || Box::<SelectSample>::default(),
    },
    WidgetImpl {
        name: "RangeSliderSample",
        new: || Box::<RangeSliderSample>::default(),
    },
    WidgetImpl {
        name: "MenuButtonSample",
        new: || Box::<MenuButtonSample>::default(),
    },
    WidgetImpl {
        name: "ContextMenuSample",
        new: || Box::<ContextMenuSample>::default(),
    },
    WidgetImpl {
        name: "MenuBarSample",
        new: || Box::<MenuBarSample>::default(),
    },
    WidgetImpl {
        name: "PopoverSample",
        new: || Box::<PopoverSample>::default(),
    },
    WidgetImpl {
        name: "TooltipSample",
        new: || Box::<TooltipSample>::default(),
    },
    WidgetImpl {
        name: "SplitterSample",
        new: || Box::<SplitterSample>::default(),
    },
    WidgetImpl {
        name: "DockSample",
        new: || Box::<DockSample>::default(),
    },
    WidgetImpl {
        name: "DataGridSample",
        new: || Box::<DataGridSample>::default(),
    },
    WidgetImpl {
        name: "FileTreeSample",
        new: || Box::<FileTreeSample>::default(),
    },
    WidgetImpl {
        name: "MarkdownSample",
        new: || Box::<MarkdownSample>::default(),
    },
    WidgetImpl {
        name: "HtmlSample",
        new: || Box::<HtmlSample>::default(),
    },
    WidgetImpl {
        name: "SkeletonSample",
        new: || Box::<SkeletonSample>::default(),
    },
    WidgetImpl {
        name: "AdaptiveSplitSample",
        new: || Box::<AdaptiveSplitSample>::default(),
    },
    WidgetImpl {
        name: "AdaptiveNavigationSample",
        new: || Box::<AdaptiveNavigationSample>::default(),
    },
    WidgetImpl {
        name: "GlyphsSample",
        new: || Box::<GlyphsSample>::default(),
    },
];

static SAMPLES: NativeLibrary = NativeLibrary {
    path: "samples",
    session: None,
    version: 1,
    functions: &[],
    types: &[],
    traits: &[],
    derives: &[],
    widgets: &[
        NativeWidget::rust("CalendarSample")
            .properties(&[&pickers::CALENDAR_PROPS])
            .events(&[&pickers::VALUE_EVENTS]),
        NativeWidget::rust("DatePickerSample")
            .properties(&[&pickers::DATE_PROPS])
            .events(&[&pickers::VALUE_EVENTS]),
        NativeWidget::rust("TimePickerSample")
            .properties(&[&pickers::TIME_PROPS])
            .events(&[&pickers::VALUE_EVENTS]),
        NativeWidget::rust("SelectSample")
            .properties(&[&pickers::SELECT_PROPS])
            .events(&[&pickers::SELECT_EVENTS]),
        NativeWidget::rust("RangeSliderSample")
            .properties(&[&pickers::RANGE_PROPS])
            .events(&[&pickers::RANGE_EVENTS]),
        NativeWidget::rust("MenuButtonSample")
            .properties(&[&menus::LABEL_PROPS])
            .events(&[&menus::CHOSEN_EVENTS]),
        NativeWidget::rust("ContextMenuSample").events(&[&menus::CHOSEN_EVENTS]),
        NativeWidget::rust("MenuBarSample").events(&[&menus::CHOSEN_EVENTS]),
        NativeWidget::rust("PopoverSample").properties(&[&menus::LABEL_PROPS]),
        NativeWidget::rust("TooltipSample"),
        NativeWidget::rust("SplitterSample")
            .properties(&[&panes::SPLITTER_PROPS])
            .events(&[&panes::SPLITTER_EVENTS]),
        NativeWidget::rust("DockSample"),
        NativeWidget::rust("DataGridSample")
            .properties(&[&panes::GRID_PROPS])
            .events(&[&panes::GRID_EVENTS]),
        NativeWidget::rust("FileTreeSample").properties(&[&panes::TREE_PROPS]),
        NativeWidget::rust("MarkdownSample").properties(&[&content::SOURCE_PROPS]),
        NativeWidget::rust("HtmlSample").properties(&[&content::SOURCE_PROPS]),
        NativeWidget::rust("SkeletonSample").properties(&[&content::SKELETON_PROPS]),
        NativeWidget::rust("AdaptiveSplitSample"),
        NativeWidget::rust("AdaptiveNavigationSample"),
        NativeWidget::rust("GlyphsSample").properties(&[&content::GLYPH_PROPS]),
    ],
};

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use viso::native::Value;
    use viso::ui::{
        BindingTable, BuildCx, EffectStore, FlexStyle, NodeStore, SemanticProjector, Sizing,
        StateStore, StructureCx, TextEdits, VirtualLists,
    };

    use crate::kit::{Events, Sample};

    #[test]
    fn schema() {
        viso::native::check(super::NATIVES, "natives.json");
    }

    #[test]
    fn widgets() {
        viso::native::check_widgets(super::NATIVES, super::WIDGETS);
    }

    /// Each sample, built on its own as a view builds it, then given values for
    /// its properties.
    #[test]
    fn every_sample_builds_and_takes_its_properties() {
        let strs =
            |items: &[&str]| Value::List(Rc::new(items.iter().map(|s| Value::str(*s)).collect()));
        let samples: Vec<(&str, Box<dyn Sample>, Vec<Value>)> = vec![
            (
                "calendar",
                Box::<super::CalendarSample>::default(),
                vec![Value::str("2026-11-14"), Value::Int(1)],
            ),
            (
                "date",
                Box::<super::DatePickerSample>::default(),
                vec![Value::str("2026-12-24"), Value::str("Pick a day")],
            ),
            (
                "time",
                Box::<super::TimePickerSample>::default(),
                vec![Value::str("09:30"), Value::Int(1)],
            ),
            (
                "select",
                Box::<super::SelectSample>::default(),
                vec![
                    strs(&["Apple", "Banana", "Cherry"]),
                    Value::Int(1),
                    Value::str("Pick a fruit"),
                    Value::str("Fruit"),
                ],
            ),
            (
                "range",
                Box::<super::RangeSliderSample>::default(),
                vec![
                    Value::Float(20.0),
                    Value::Float(80.0),
                    Value::Float(0.0),
                    Value::Float(100.0),
                    Value::Float(5.0),
                ],
            ),
            (
                "menu button",
                Box::<super::MenuButtonSample>::default(),
                vec![Value::str("Actions")],
            ),
            (
                "context menu",
                Box::<super::ContextMenuSample>::default(),
                vec![],
            ),
            ("menu bar", Box::<super::MenuBarSample>::default(), vec![]),
            (
                "popover",
                Box::<super::PopoverSample>::default(),
                vec![Value::str("Share")],
            ),
            ("tooltip", Box::<super::TooltipSample>::default(), vec![]),
            (
                "splitter",
                Box::<super::SplitterSample>::default(),
                vec![Value::Int(1)],
            ),
            ("dock", Box::<super::DockSample>::default(), vec![]),
            (
                "data grid",
                Box::<super::DataGridSample>::default(),
                vec![Value::Int(200)],
            ),
            (
                "file tree",
                Box::<super::FileTreeSample>::default(),
                vec![Value::str("viso")],
            ),
            (
                "markdown",
                Box::<super::MarkdownSample>::default(),
                vec![Value::str("# Hello\n\nSome *text*.")],
            ),
            (
                "html",
                Box::<super::HtmlSample>::default(),
                vec![Value::str("<p>Hello <b>there</b></p>")],
            ),
            (
                "skeleton",
                Box::<super::SkeletonSample>::default(),
                vec![Value::Int(0)],
            ),
            (
                "adaptive split",
                Box::<super::AdaptiveSplitSample>::default(),
                vec![],
            ),
            (
                "adaptive navigation",
                Box::<super::AdaptiveNavigationSample>::default(),
                vec![],
            ),
            (
                "glyphs",
                Box::<super::GlyphsSample>::default(),
                vec![Value::Float(24.0)],
            ),
        ];
        for (name, mut sample, values) in samples {
            let mut store = NodeStore::new();
            let mut states = StateStore::new();
            let mut bindings = BindingTable::new();
            let mut effects = EffectStore::new();
            let mut lists = VirtualLists::new();
            let mut text_edits = TextEdits::new();
            let mut projectors = SemanticProjector::new();
            let node = {
                let mut cx = BuildCx::with_reactive(
                    &mut store,
                    &mut states,
                    &mut bindings,
                    &mut lists,
                    &mut text_edits,
                    &mut projectors,
                );
                let host = cx.flex(
                    FlexStyle {
                        size: Sizing::fixed(800.0, 600.0),
                        ..FlexStyle::default()
                    },
                    |_| {},
                );
                host.id()
            };
            // Built as a view builds a Rust widget: under its node, lent the
            // list registry.
            let mut cx = BuildCx::with_parent(&mut store, &mut states, &mut bindings, node)
                .with_lists(&mut lists);
            sample.mount(&mut cx, node, Events::default());
            drop(cx);
            assert!(
                store.arena().children(node).next().is_some(),
                "`{name}` builds its content before it is given a property"
            );
            let mut cx = StructureCx {
                store: &mut store,
                states: &mut states,
                bindings: &mut bindings,
                effects: &mut effects,
                lists: &mut lists,
            };
            for (property, value) in values.iter().enumerate() {
                sample.set(&mut cx, property, value);
            }
            assert!(
                store.arena().children(node).next().is_some(),
                "`{name}` keeps content once given its properties"
            );
        }
    }
}
