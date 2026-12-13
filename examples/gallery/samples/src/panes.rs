//! Panes: a splitter, a dock, a data grid, a file tree, a list beside its
//! detail and adaptive navigation.

use std::cell::RefCell;
use std::rc::Rc;

use viso::native::{Value, WidgetEvent, WidgetProperty};
use viso::ui::adaptive::SizeClass;
use viso::ui::{
    Axis, BuildCx, ColorToken, Component, NodeId, Role, Semantics, SortOrder, StateValue,
    StructureCx,
};
use viso::widgets::{
    DockNode, DockTree, NodeKey, PanelKey, SplitAt, TreeNode, adaptive_navigation, adaptive_split,
    data_grid, dock, file_tree, grid_column, splitter,
};

use crate::kit::{
    Events, Sample, boolean, boxed, centered, filled, int, pressable, rebuild, strong, text,
};

/// A pane of `fill` holding its name over a line about it.
fn pane(cx: &mut BuildCx<'_>, name: &str, about: &str, fill: ColorToken) {
    let area = cx.flex(centered(boxed(fill, 0.0, None)), |cx| {
        strong(cx, name, 15.0);
        text(cx, about, 12.0, ColorToken::Muted);
    });
    cx.semantics(area, Semantics::role(Role::Region).with_label(name));
}

pub static SPLITTER_PROPS: [WidgetProperty; 1] = [WidgetProperty::new("vertical", "Bool")];
pub static SPLITTER_EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("moved", "F64")];

/// Two panes and the bar between them.
#[derive(Default)]
pub struct SplitterSample {
    node: Option<NodeId>,
    events: Events,
    vertical: bool,
}

impl SplitterSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let events = self.events.clone();
        let (axis, lead, trail) = if self.vertical {
            (
                Axis::Column,
                ("Top", "Drag the bar down"),
                ("Bottom", "or up"),
            )
        } else {
            (
                Axis::Row,
                ("Sidebar", "Drag the bar"),
                ("Content", "It takes the rest of the room"),
            )
        };
        let split = splitter("Panes")
            .axis(axis)
            .at(SplitAt::Fraction(0.35))
            .min(80.0, 80.0)
            .panes(
                move |cx| pane(cx, lead.0, lead.1, ColorToken::Surface),
                move |cx| pane(cx, trail.0, trail.1, ColorToken::Background),
            )
            .on_change(move |ev, at| {
                if let SplitAt::Fraction(share) = at {
                    events.fire(ev, 0, Value::Float(f64::from(share)));
                }
            });
        Component::build(&split, cx);
    }
}

impl Sample for SplitterSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property == 0 && boolean(value) != self.vertical {
            self.vertical = !self.vertical;
            if let Some(node) = self.node {
                rebuild(cx, node, |b| self.make(b));
            }
        }
    }
}

/// An editor's dock: the files beside two files open in tabs over the
/// console and problems, tabbed too, the outline at the end.
#[derive(Default)]
pub struct DockSample;

impl Sample for DockSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: Events) {
        let [files, main, lib, console, problems, outline] = [0, 1, 2, 3, 4, 5].map(PanelKey);
        let tree = DockTree::new(DockNode::split(
            Axis::Row,
            0.22,
            DockNode::panel(files),
            DockNode::split(
                Axis::Row,
                0.75,
                DockNode::split(
                    Axis::Column,
                    0.68,
                    DockNode::tabs(vec![main, lib]),
                    DockNode::tabs(vec![console, problems]),
                ),
                DockNode::panel(outline),
            ),
        ));
        dock(tree)
            .titled_panel(files, "Files", |cx| {
                pane(cx, "Files", "src, assets", ColorToken::Surface)
            })
            .titled_panel(main, "main.rs", |cx| {
                pane(
                    cx,
                    "main.rs",
                    "fn main() — drag a seam",
                    ColorToken::Background,
                )
            })
            .titled_panel(lib, "lib.rs", |cx| {
                pane(cx, "lib.rs", "pub mod widgets;", ColorToken::Background)
            })
            .titled_panel(console, "Console", |cx| {
                pane(cx, "Console", "cargo run", ColorToken::Surface)
            })
            .titled_panel(problems, "Problems", |cx| {
                pane(cx, "Problems", "No problems", ColorToken::Surface)
            })
            .titled_panel(outline, "Outline", |cx| {
                pane(cx, "Outline", "fn main", ColorToken::Surface)
            })
            .build(cx);
    }
}

pub static GRID_PROPS: [WidgetProperty; 1] = [WidgetProperty::new("rows", "I64")];
pub static GRID_EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("selected_changed", "I64")];

const NAMES: [&str; 10] = [
    "Ada", "Brook", "Chen", "Dara", "Emil", "Farah", "Goran", "Hana", "Ivo", "Juno",
];
const CITIES: [&str; 8] = [
    "Lisbon", "Osaka", "Lagos", "Quito", "Oslo", "Perth", "Tunis", "Hanoi",
];
const STATUS: [&str; 4] = ["Paid", "Pending", "Shipped", "Refunded"];

/// The rows the grid shows unless its page asks for a number.
const DEFAULT_ROWS: usize = 1000;

/// The text of data row `row`'s `column`.
fn order_cell(row: usize, column: usize) -> String {
    match column {
        0 => format!("#{:05}", 10_000 + row),
        1 => format!("{} {}", NAMES[row % 10], NAMES[(row / 10 + 3) % 10]),
        2 => CITIES[(row * 7 + 3) % 8].to_owned(),
        3 => format!("{:.2}", order_amount(row)),
        _ => STATUS[(row * 13 + row / 7) % 4].to_owned(),
    }
}

fn order_amount(row: usize) -> f64 {
    ((row * 7919 + 1543) % 90_000) as f64 / 100.0 + 5.0
}

/// A grid of generated orders, sortable by its columns, its rows selectable.
#[derive(Default)]
pub struct DataGridSample {
    node: Option<NodeId>,
    events: Events,
    rows: usize,
}

impl DataGridSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let events = self.events.clone();
        let rows = self.rows;
        let order: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new((0..rows).collect()));
        let (by_text, by_sort, by_select) = (Rc::clone(&order), Rc::clone(&order), order);
        data_grid(
            "Orders",
            rows,
            vec![
                grid_column("Order").width(90.0).sortable(),
                grid_column("Customer").width(150.0).sortable(),
                grid_column("City").width(110.0).sortable(),
                grid_column("Amount").width(100.0).align_end().sortable(),
                grid_column("Status").width(110.0).sortable(),
            ],
        )
        .text(move |row, column| {
            let data = by_text.borrow().get(row).copied().unwrap_or(row);
            order_cell(data, column)
        })
        .on_sort(move |_ev, column, sort| {
            let mut order = by_sort.borrow_mut();
            if column == 3 {
                order.sort_by(|a, b| order_amount(*a).total_cmp(&order_amount(*b)));
            } else {
                order.sort_by_key(|row| order_cell(*row, column));
            }
            if sort == SortOrder::Descending {
                order.reverse();
            }
        })
        .on_select(move |ev, selection| {
            let row = selection.rows().first().copied();
            let data = row.map_or(-1, |row| {
                by_select.borrow().get(row).copied().unwrap_or(row) as i64
            });
            events.fire(ev, 0, Value::Int(data));
        })
        .build(cx);
    }
}

impl Sample for DataGridSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.rows = DEFAULT_ROWS;
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property != 0 {
            return;
        }
        let rows = usize::try_from(int(value)).unwrap_or(0);
        let rows = if rows == 0 { DEFAULT_ROWS } else { rows };
        if rows != self.rows {
            self.rows = rows;
            if let Some(node) = self.node {
                rebuild(cx, node, |b| self.make(b));
            }
        }
    }
}

pub static TREE_PROPS: [WidgetProperty; 1] = [WidgetProperty::new("project", "String")];

/// A project's files in a tree, its sources open.
#[derive(Default)]
pub struct FileTreeSample {
    node: Option<NodeId>,
    project: String,
}

impl FileTreeSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        file_tree(project_tree(&self.project))
            .open(NodeKey(100))
            .open(NodeKey(101))
            .open(NodeKey(102))
            .build(cx);
    }
}

fn project_tree(name: &str) -> Vec<TreeNode> {
    let mut key = 0;
    let mut next = || {
        key += 1;
        NodeKey(key)
    };
    let mut file = |label: &str| TreeNode::file(next(), label);
    let (main, lib, cargo, readme) = (
        file("main.rs"),
        file("lib.rs"),
        file("Cargo.toml"),
        file("README.md"),
    );
    let widgets = vec![file("button.rs"), file("slider.rs"), file("toggle.rs")];
    let icons = vec![file("logo.svg"), file("search.svg")];
    let fonts = vec![file("NotoSans-Regular.ttf")];
    vec![TreeNode::dir(
        NodeKey(100),
        if name.is_empty() { "project" } else { name },
        vec![
            TreeNode::dir(
                NodeKey(101),
                "src",
                vec![TreeNode::dir(NodeKey(102), "widgets", widgets), lib, main],
            ),
            TreeNode::dir(
                NodeKey(103),
                "assets",
                vec![
                    TreeNode::dir(NodeKey(104), "icons", icons),
                    TreeNode::dir(NodeKey(105), "fonts", fonts),
                ],
            ),
            cargo,
            readme,
        ],
    )]
}

impl Sample for FileTreeSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, _events: Events) {
        self.node = Some(node);
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let project = crate::kit::string(value);
        if property == 0 && project != self.project {
            self.project = project;
            if let Some(node) = self.node {
                rebuild(cx, node, |b| self.make(b));
            }
        }
    }
}

const MAIL: [(&str, &str, &str); 6] = [
    (
        "Ines",
        "Lunch on Friday?",
        "There is a new place by the river; shall we try it at one?",
    ),
    (
        "Tomas",
        "Build is green",
        "All 412 tests pass on every target. Shipping tonight.",
    ),
    (
        "Mei",
        "Photos from the trip",
        "Twenty-three photos, and one of them is even in focus.",
    ),
    (
        "Ravi",
        "Invoice 2026-114",
        "Attached is the invoice for October. Due in thirty days.",
    ),
    (
        "Sofia",
        "Re: the gallery",
        "Love the dark theme. The sliders feel just right.",
    ),
    (
        "Kwame",
        "Standup moved",
        "Tomorrow's standup is at ten, in the small room.",
    ),
];

/// A mailbox: its messages beside the one opened, or over it when narrow.
#[derive(Default)]
pub struct AdaptiveSplitSample;

impl Sample for AdaptiveSplitSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: Events) {
        let picked = cx.state(StateValue::Int(0));
        let split: viso::widgets::SplitHandle = cx.handle();
        adaptive_split()
            .side_by_side(SizeClass::Medium)
            .list(move |cx| {
                cx.flex(
                    filled(
                        Axis::Column,
                        2.0,
                        6.0,
                        boxed(ColorToken::Surface, 0.0, None),
                    ),
                    |cx| {
                        for (at, (from, subject, _)) in MAIL.iter().enumerate() {
                            let row = cx.flex(
                                crate::kit::fitted(
                                    Axis::Column,
                                    2.0,
                                    8.0,
                                    viso::ui::BoxStyle::NONE,
                                ),
                                |cx| {
                                    strong(cx, from, 13.0);
                                    text(cx, subject, 12.0, ColorToken::Muted);
                                },
                            );
                            cx.semantics(row, Semantics::role(Role::Button).with_label(*subject));
                            pressable(cx, row, move |ev| {
                                ev.set(picked, StateValue::Int(at as i32));
                                split.show_detail(ev);
                            });
                        }
                    },
                );
            })
            .detail(move |cx| {
                let mut letters = Vec::new();
                cx.flex(
                    filled(
                        Axis::Column,
                        0.0,
                        0.0,
                        boxed(ColorToken::Background, 0.0, None),
                    ),
                    |cx| {
                        for (from, subject, body) in MAIL {
                            let letter = cx.flex(
                                filled(Axis::Column, 8.0, 16.0, viso::ui::BoxStyle::NONE),
                                |cx| {
                                    strong(cx, subject, 16.0);
                                    text(cx, &format!("From {from}"), 12.0, ColorToken::Muted);
                                    text(cx, body, 13.0, ColorToken::Foreground);
                                },
                            );
                            letters.push(letter.id());
                        }
                    },
                );
                let owner = letters[0];
                cx.structure(move |s| {
                    let show = move |s: &mut StructureCx<'_>| {
                        let at = match s.states.get(picked) {
                            Some(StateValue::Int(n)) => n as usize,
                            _ => 0,
                        };
                        for (k, letter) in letters.iter().enumerate() {
                            s.store.set_hidden(*letter, k != at);
                        }
                    };
                    show(s);
                    s.store
                        .add_structure_hook(owner, [picked], move |s, _| show(s));
                });
            })
            .handle(split)
            .build(cx);
    }
}

/// Destinations that are a bar when narrow and a rail when wide.
#[derive(Default)]
pub struct AdaptiveNavigationSample;

impl Sample for AdaptiveNavigationSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: Events) {
        let mut nav = adaptive_navigation();
        for (name, about) in [
            ("Home", "What is new"),
            ("Search", "Find anything"),
            ("Library", "What you saved"),
            ("Settings", "How it behaves"),
        ] {
            nav = nav.destination(name, move |cx| {
                pane(cx, name, about, ColorToken::Background)
            });
        }
        nav.build(cx);
    }
}
