//! A menu's parts: its rows, the lines between its sections, the panel
//! they sit in, and a menu bar's titles.

use std::rc::Rc;

use crate::glyphs::{check, chevron_end, dot, glyph_slot};
use crate::mnemonic::Mnemonic;
use crate::{
    Align, Anchoring, Axis, BoxStyle, BuildCx, FlexStyle, FontSize, Handle, Inset,
    InteractionStyle, Justify, LeafStyle, Length, LengthToken, NodeId, Rgba, Role, SemanticState,
    Semantics, Sizing, StateValue, TextRequest, TextStyle,
};

use super::bar::Title;
use super::state::{MarkCell, MenuState, Row};
use super::{Mark, MenuBarStyle, MenuStyle, Pick};

/// What one row of a menu shows and does.
pub struct RowSpec<'a> {
    /// Its label; an `&` marks its access key.
    pub label: &'a str,
    /// The text of its shortcut, shown after the label.
    pub shortcut: Option<&'a str>,
    pub mark: Option<Mark>,
    pub enabled: bool,
    /// What builds its icon, before the label.
    pub icon: Option<&'a dyn Fn(&mut BuildCx<'_>)>,
    /// What its pick runs.
    pub pick: Option<Pick>,
    /// Whether it opens a submenu, which its chevron shows.
    pub submenu: bool,
}

/// Which columns a panel's rows keep room for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Columns {
    /// A check or radio mark's.
    pub mark: bool,
    pub icon: bool,
}

const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

/// A text leaf of `text`, `fill` wide or fitting it, and the request it
/// carries.
fn text(
    cx: &mut BuildCx<'_>,
    text: &str,
    font_size: f32,
    color: Rgba,
    fill: bool,
) -> (NodeId, TextRequest) {
    let request = TextRequest {
        text: text.to_owned(),
        font_size: FontSize::Fixed(font_size),
        color,
        soft_wrap: false,
        locale: None,
        style: TextStyle::default(),
        spans: Vec::new(),
    };
    let leaf = cx.leaf(LeafStyle {
        size: Sizing {
            width: if fill {
                Length::Fill { weight: 1.0 }
            } else {
                Length::Fit
            },
            height: Length::Fit,
        },
        style: BoxStyle::NONE,
    });
    cx.text_request(leaf, request.clone());
    cx.semantics(leaf, Semantics::role(Role::Label).with_label(text));
    (leaf.id(), request)
}

/// Build the row `spec` describes, in section `section` of its panel,
/// keeping room for `columns`.
pub fn row(
    cx: &mut BuildCx<'_>,
    spec: &RowSpec<'_>,
    style: &MenuStyle,
    columns: Columns,
    section: u32,
) -> (Row, Handle) {
    let lit = cx.state(StateValue::Bool(false));
    let mut mark = None;
    let mnemonic = Mnemonic::of(spec.label);
    let mut shown = None;
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            gap: LengthToken::SpacingMedium.dp(),
            padding: style.item_padding,
            align: Align::Center,
            justify: Justify::Start,
            size: Sizing {
                width: Length::Fill { weight: 1.0 },
                height: Length::Fit,
            },
            style: BoxStyle::NONE,
        },
        |cx| {
            if columns.mark {
                glyph_slot(cx, |cx| {
                    if let Some(m) = spec.mark {
                        let (on, radio) = match m {
                            Mark::Check(on) => (on, false),
                            Mark::Radio(on) => (on, true),
                        };
                        let glyph = if radio {
                            dot(cx, style.ink)
                        } else {
                            check(cx, style.ink)
                        };
                        cx.set_hidden(glyph, !on);
                        let cell = cx.state(StateValue::Bool(on));
                        mark = Some(MarkCell {
                            cell,
                            glyph: glyph.id(),
                            radio,
                        });
                    }
                });
            }
            if columns.icon {
                glyph_slot(cx, |cx| {
                    if let Some(icon) = spec.icon {
                        icon(cx);
                    }
                });
            }
            shown = Some(text(cx, &mnemonic.text, style.font_size, style.ink, true));
            if let Some(shortcut) = spec.shortcut {
                text(cx, shortcut, style.font_size, style.quiet, false);
            }
            if spec.submenu {
                chevron_end(cx, style.quiet);
            }
        },
    );
    // The row takes the pointer, not what it shows.
    cx.structure(|s| {
        let mut stack: Vec<NodeId> = s.store.arena().children(node.id()).collect();
        while let Some(id) = stack.pop() {
            s.store.set_hittable(id, false);
            stack.extend(s.store.arena().children(id));
        }
        // A disabled row takes no input; the pointer over it reaches the
        // panel, which notes it is there.
        if !spec.enabled {
            s.store.set_enabled(node.id(), false);
            s.store.set_hittable(node.id(), false);
            s.store.set_opacity(node.id(), style.disabled);
        }
    });
    cx.focusable(node, true);
    cx.interaction_style(
        node,
        InteractionStyle {
            resting: BoxStyle::NONE,
            hover: style.highlight,
            pressed: style.highlight,
            pressed_cell: None,
            hover_cell: Some(lit),
        },
    );
    let role = match spec.mark {
        Some(Mark::Check(_)) => Role::MenuItemCheckBox,
        Some(Mark::Radio(_)) => Role::MenuItemRadio,
        None => Role::MenuItem,
    };
    cx.semantics(
        node,
        Semantics::role(role).with_label(mnemonic.text.clone()),
    );
    if let Some(m) = &mark {
        let cell = m.cell;
        cx.bind_semantic_state(node, move |cx| {
            SemanticState::checked(matches!(cx.get(cell), Some(StateValue::Bool(true))))
        });
    }
    let (label, request) = shown.expect("the label is built");
    let row = Row {
        node: node.id(),
        lit,
        enabled: spec.enabled,
        sub: None,
        mark,
        key: mnemonic.text.to_lowercase(),
        label,
        request,
        mnemonic,
        pick: spec.pick.clone(),
        section,
    };
    (row, node)
}

/// A separator: a line across the panel with room above and below.
pub fn rule(cx: &mut BuildCx<'_>, style: &MenuStyle) -> Handle {
    let line = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            padding: Inset {
                left: 0.0,
                right: 0.0,
                top: 4.0,
                bottom: 4.0,
            },
            align: Align::Stretch,
            size: Sizing {
                width: Length::Fill { weight: 1.0 },
                height: Length::Fit,
            },
            ..FlexStyle::default()
        },
        |cx| {
            cx.leaf(LeafStyle {
                size: Sizing {
                    width: Length::Fill { weight: 1.0 },
                    height: Length::Fixed(1.0),
                },
                style: BoxStyle::solid(style.rule),
            });
        },
    );
    cx.semantics(line, Semantics::role(Role::Separator));
    line
}

/// The look of a panel: a column of its rows at least `style.min_width`
/// wide.
pub fn panel_look(style: &MenuStyle) -> FlexStyle {
    FlexStyle {
        axis: Axis::Column,
        gap: 0.0,
        padding: style.padding,
        align: Align::Stretch,
        justify: Justify::Start,
        size: FIT,
        style: style.panel,
    }
}

/// The strut that keeps a panel `style.min_width` wide.
pub fn panel_strut(cx: &mut BuildCx<'_>, style: &MenuStyle) -> Handle {
    let inner = style.padding.left + style.padding.right;
    cx.leaf(LeafStyle {
        size: Sizing::fixed((style.min_width - inner).max(0.0), 0.0),
        style: BoxStyle::NONE,
    })
}

/// Make `panel` a menu's panel against `anchor` the way `how` says: a
/// hidden layer taking the focus, a `menu`, and, for the root panel
/// (`root`), closed by a press outside.
pub fn hang_panel(
    cx: &mut BuildCx<'_>,
    panel: Handle,
    anchor: Handle,
    how: Anchoring,
    style: &MenuStyle,
    root: bool,
) {
    cx.anchored(panel, anchor, how);
    if let Some(shadow) = style.shadow {
        cx.shadow(panel, shadow);
    }
    if root {
        cx.light_dismiss(panel);
    }
    cx.set_hidden(panel, true);
    cx.focusable(panel, true);
    cx.semantics(panel, Semantics::role(Role::Menu));
}

/// Where a submenu sits: beside the row that opens it, its first row level
/// with that row.
pub fn beside(style: &MenuStyle) -> Anchoring {
    Anchoring {
        side: crate::Side::End,
        align: crate::AnchorAlign::Start,
        gap: style.padding.right - 1.0,
        offset: -style.padding.top,
        ..Anchoring::default()
    }
}

/// Announce, on `node`, whether the panel `open` notes is open.
pub fn announce_expanded(cx: &mut BuildCx<'_>, node: NodeId, open: crate::StateId) {
    let node = Handle::of(node);
    cx.bind_semantic_state(node, move |cx| SemanticState {
        expanded: Some(matches!(cx.get(open), Some(StateValue::Bool(true)))),
        ..SemanticState::default()
    });
}

/// What a menu bar's title shows, before its menu is built.
#[derive(Clone)]
pub struct TitleLook {
    pub node: Handle,
    lit: crate::StateId,
    label: NodeId,
    request: TextRequest,
    mnemonic: Mnemonic,
    enabled: bool,
}

impl TitleLook {
    /// The title, its menu `menu`.
    pub fn with_menu(self, menu: Rc<MenuState>) -> Title {
        Title {
            node: self.node.id(),
            lit: self.lit,
            label: self.label,
            request: self.request,
            mnemonic: self.mnemonic,
            enabled: self.enabled,
            menu,
        }
    }
}

/// Build a menu bar's title `label`, enabled or not.
pub fn title(cx: &mut BuildCx<'_>, label: &str, enabled: bool, style: &MenuBarStyle) -> TitleLook {
    let mnemonic = Mnemonic::of(label);
    let lit = cx.state(StateValue::Bool(false));
    let mut shown = None;
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            padding: style.title_padding,
            align: Align::Center,
            size: FIT,
            ..FlexStyle::default()
        },
        |cx| {
            shown = Some(text(cx, &mnemonic.text, style.font_size, style.ink, false));
        },
    );
    let (label, request) = shown.expect("the title is built");
    cx.structure(|s| {
        s.store.set_hittable(label, false);
        if !enabled {
            s.store.set_enabled(node.id(), false);
            s.store.set_opacity(node.id(), style.disabled);
        }
    });
    cx.interaction_style(
        node,
        InteractionStyle {
            resting: BoxStyle::NONE,
            hover: style.highlight,
            pressed: style.highlight,
            pressed_cell: None,
            hover_cell: Some(lit),
        },
    );
    cx.semantics(
        node,
        Semantics::role(Role::MenuItem).with_label(mnemonic.text.clone()),
    );
    if let Some(key) = mnemonic.char() {
        cx.access_key(node, key);
    }
    TitleLook {
        node,
        lit,
        label,
        request,
        mnemonic,
        enabled,
    }
}
