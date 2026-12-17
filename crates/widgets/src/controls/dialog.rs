//! The dialogs [`viso_ui::dialog`] asks for, as each system draws them: an
//! alert, a confirmation and an action sheet.
//!
//! A [`ShownDialog`] builds what an ask shows under the window's root, as a
//! layer over everything that traps the focus, and answers the ask from its
//! buttons. Its look is the system's ([`DialogStyle::native`]):
//!
//! - **iOS**: a centered card with the buttons along its foot, two side by
//!   side and more stacked, Cancel bold and a destructive action red; an
//!   action sheet rises from the bottom, its options in one card and Cancel
//!   in another under it.
//! - **macOS**: a compact centered card, its buttons stacked full width, the
//!   default one filled.
//! - **Material**: a card with its text buttons at its end; on a touch
//!   system an action sheet is a bottom sheet of rows, elsewhere a card of
//!   them.
//!
//! Escape (and the system's back) cancels, and so do a press on a Material
//! dialog's scrim and one on a sheet's; Enter takes the default button,
//! which holds the focus as the dialog opens. A cancel answers `None`.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use viso_ui::dialog::{ActionSheet, Alert, Answer, Ask, Confirm, Request};
use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, CornerTerms, DirtyClass, DispatchPhase, Easing,
    EventCx, FlexStyle, FontWeight, Handle, Inset, InteractionStyle, Justify, Key, LeafStyle,
    Length, LengthTerms, LookValue, NodeId, NodeStore, PointerPhase, Rgba, Role, Semantics,
    SheetEdge, Sizing, StateId, StateValue, TextAlign, Timing,
};

use super::pressable::{Action, action, on_press_keys, pad};
use crate::text::label;

/// Which system's dialogs a [`DialogStyle`] draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogLook {
    Ios,
    Mac,
    Material,
}

/// How dialogs show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DialogStyle {
    pub look: DialogLook,
    /// Whether an action sheet rises from the bottom, as on a touch system;
    /// else it is a centered card.
    pub sheet: bool,
}

impl DialogStyle {
    /// iOS's dialogs.
    pub const IOS: DialogStyle = DialogStyle {
        look: DialogLook::Ios,
        sheet: true,
    };
    /// macOS's.
    pub const MAC: DialogStyle = DialogStyle {
        look: DialogLook::Mac,
        sheet: false,
    };
    /// Material 3's on a touch system: an action sheet is a bottom sheet.
    pub const MATERIAL_TOUCH: DialogStyle = DialogStyle {
        look: DialogLook::Material,
        sheet: true,
    };
    /// Material 3's elsewhere.
    pub const MATERIAL: DialogStyle = DialogStyle {
        look: DialogLook::Material,
        sheet: false,
    };

    /// This system's.
    pub fn native() -> DialogStyle {
        if cfg!(target_os = "ios") {
            Self::IOS
        } else if cfg!(target_os = "macos") {
            Self::MAC
        } else if cfg!(target_os = "android") {
            Self::MATERIAL_TOUCH
        } else {
            Self::MATERIAL
        }
    }
}

/// Where a dialog shows: the window's logical size and the room the system
/// keeps at its foot (a home indicator's).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DialogRoom {
    pub width: f32,
    pub height: f32,
    pub bottom: f32,
}

const SCRIM_IOS: Rgba = Rgba::new(0.0, 0.0, 0.0, 0.2);
const SCRIM_MAC: Rgba = Rgba::new(0.0, 0.0, 0.0, 0.08);
const SCRIM_MATERIAL: Rgba = Rgba::new(0.0, 0.0, 0.0, 0.32);
/// How long a dialog takes to come and to go.
const COME: Duration = Duration::from_millis(220);
const GO: Duration = Duration::from_millis(150);

/// A dialog showing an ask, until it is answered or withdrawn.
pub struct ShownDialog {
    request: Option<Request>,
    root: NodeId,
    card: Option<NodeId>,
    focus: Option<NodeId>,
    round_top: Option<NodeId>,
    sheet: bool,
    look: DialogLook,
    answered: Rc<Cell<Option<Answer>>>,
    closing: bool,
}

impl ShownDialog {
    /// Builds what `request` asks for, drawn as `style` says in `room`, into
    /// `cx`'s parent: the window's root. [`present`](Self::present) shows it
    /// once built.
    pub fn build(
        cx: &mut BuildCx<'_>,
        request: Request,
        style: DialogStyle,
        room: DialogRoom,
    ) -> ShownDialog {
        let answered = Rc::new(Cell::new(None));
        let sink = Sink {
            answered: Rc::clone(&answered),
            asked: cx.state(StateValue::Bool(false)),
        };
        let sheet = style.sheet && matches!(request.ask(), Ask::ActionSheet(_));
        let mut built = Built::default();
        let root = if sheet {
            build_sheet(cx, &request, style.look, room, &sink, &mut built)
        } else {
            build_card(cx, &request, style.look, room, &sink, &mut built)
        };
        cx.bind(sink.asked, root, DirtyClass::PAINT);
        cx.semantics(root, Semantics::role(Role::Group));
        let cancel = sink.clone();
        cx.on_key(root, move |ev| {
            if ev.dismissed() {
                cancel.send(ev, None);
                return;
            }
            if ev
                .key()
                .is_some_and(|k| k.pressed && !k.repeat && matches!(k.key, Key::Escape | Key::Back))
            {
                ev.stop_propagation();
                cancel.send(ev, None);
            }
        });
        ShownDialog {
            request: Some(request),
            root: root.id(),
            card: built.card,
            focus: built.focus(),
            round_top: built.round_top,
            sheet,
            look: style.look,
            answered,
            closing: false,
        }
    }

    /// The node it hangs from, which goes when it does.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Shows it: a layer trapping the focus, its default button focused,
    /// coming in as its system's do.
    pub fn present(&self, store: &mut NodeStore) {
        if let Some(panel) = self.round_top {
            let top = LengthTerms::dp(28.0);
            store.set_corner_radius(
                panel,
                CornerTerms {
                    top_start: top,
                    top_end: top,
                    bottom_end: LengthTerms::ZERO,
                    bottom_start: LengthTerms::ZERO,
                },
            );
        }
        if self.sheet {
            store.present_sheet(self.root, true);
        } else {
            store.set_layer(self.root, true);
            store.set_hittable(self.root, true);
            store.trap_focus(self.root, true);
            store.present(self.root, LookValue::Opacity(0.0));
            store.transition(
                self.root,
                LookValue::Opacity(1.0),
                Timing::eased(COME, Easing::EASE_OUT),
            );
            let from = match self.look {
                DialogLook::Ios => 1.15,
                DialogLook::Mac => 1.0,
                DialogLook::Material => 0.92,
            };
            if let Some(card) = self.card
                && from != 1.0
            {
                store.present(card, LookValue::Scale(from));
                store.transition(
                    card,
                    LookValue::Scale(1.0),
                    Timing::eased(COME, Easing::EASE_OUT),
                );
            }
        }
        if let Some(focus) = self.focus {
            store.set_focused(Some(focus));
        }
    }

    /// Answers the ask once a button, Escape or the scrim did, or closes the
    /// dialog once the task that asked is gone, and lets it go. Returns
    /// whether it has gone, so its root can be freed.
    pub fn update(&mut self, store: &mut NodeStore) -> bool {
        if !self.closing {
            let answer = self.answered.take();
            let withdrawn = self.request.as_ref().is_none_or(Request::is_withdrawn);
            if answer.is_none() && !withdrawn {
                return false;
            }
            if let (Some(answer), Some(request)) = (answer, self.request.take()) {
                request.answer(answer);
            }
            self.request = None;
            self.closing = true;
            if self.sheet {
                store.present_sheet(self.root, false);
            } else {
                store.trap_focus(self.root, false);
                store.set_hittable(self.root, false);
                store.transition(
                    self.root,
                    LookValue::Opacity(0.0),
                    Timing::eased(GO, Easing::EASE_OUT),
                );
            }
        }
        if self.sheet {
            store.hidden(self.root)
        } else {
            store.opacity(self.root) <= 0.0
        }
    }

    /// Whether it is on its way out, answered.
    pub fn is_closing(&self) -> bool {
        self.closing
    }
}

/// Where a dialog's buttons, Escape and its scrim send the answer: a cell
/// the window reads, and a state whose write frames the window so it does.
#[derive(Clone)]
struct Sink {
    answered: Rc<Cell<Option<Answer>>>,
    asked: StateId,
}

impl Sink {
    fn send(&self, ev: &mut EventCx<'_>, answer: Answer) {
        if self.answered.get().is_none() {
            self.answered.set(Some(answer));
            ev.set(self.asked, StateValue::Bool(true));
        }
    }
}

/// What a build found worth keeping.
#[derive(Default)]
struct Built {
    card: Option<NodeId>,
    /// Each button by its part, in the order built.
    buttons: Vec<(Part, NodeId)>,
    /// A panel rounded at its top corners alone.
    round_top: Option<NodeId>,
}

impl Built {
    /// The button Enter takes as the dialog opens: the default one, else
    /// Cancel (a destructive confirmation's), else the first.
    fn focus(&self) -> Option<NodeId> {
        let of = |part: Part| self.buttons.iter().find(|b| b.0 == part).map(|b| b.1);
        of(Part::Default)
            .or_else(|| of(Part::Cancel))
            .or_else(|| self.buttons.first().map(|b| b.1))
    }
}

/// A button's part in its dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The one Enter takes.
    Default,
    /// Cancel.
    Cancel,
    /// One that destroys something.
    Destructive,
    Plain,
}

/// A button as its dialog lists it: its caption, its part and its answer.
struct Choice {
    caption: String,
    part: Part,
    answer: Answer,
}

/// The title, the message and the buttons of `ask`, in the order `look`
/// lists them.
fn choices(ask: &Ask, look: DialogLook) -> (&str, &str, Vec<Choice>) {
    let or = |s: &str, d: &str| {
        if s.is_empty() {
            d.to_owned()
        } else {
            s.to_owned()
        }
    };
    match ask {
        Ask::Alert(Alert {
            title,
            message,
            action,
        }) => (
            title,
            message,
            vec![Choice {
                caption: or(action, "OK"),
                part: Part::Default,
                answer: Some(0),
            }],
        ),
        Ask::Confirm(Confirm {
            title,
            message,
            action,
            cancel,
            destructive,
        }) => {
            let act = Choice {
                caption: or(action, "OK"),
                part: if *destructive {
                    Part::Destructive
                } else {
                    Part::Default
                },
                answer: Some(0),
            };
            let out = Choice {
                caption: or(cancel, "Cancel"),
                part: Part::Cancel,
                answer: None,
            };
            // A Mac stacks the default first; the others end on the action.
            let buttons = if look == DialogLook::Mac {
                vec![act, out]
            } else {
                vec![out, act]
            };
            (title, message, buttons)
        }
        Ask::ActionSheet(ActionSheet {
            title,
            message,
            options,
            destructive,
            cancel,
        }) => {
            let mut buttons: Vec<Choice> = options
                .iter()
                .enumerate()
                .map(|(i, option)| Choice {
                    caption: option.clone(),
                    part: if *destructive == Some(i) {
                        Part::Destructive
                    } else {
                        Part::Plain
                    },
                    answer: Some(i),
                })
                .collect();
            buttons.push(Choice {
                caption: or(cancel, "Cancel"),
                part: Part::Cancel,
                answer: None,
            });
            (title, message, buttons)
        }
    }
}

/// How a dialog's button draws.
#[derive(Debug, Clone, Copy)]
struct ButtonLook {
    ink: Rgba,
    weight: u16,
    font: f32,
    size: Sizing,
    justify: Justify,
    padding: Inset,
    resting: BoxStyle,
    hover: BoxStyle,
    pressed: BoxStyle,
}

impl ButtonLook {
    /// A borderless row that tints under the finger.
    fn quiet(ink: Rgba, font: f32, size: Sizing) -> ButtonLook {
        ButtonLook {
            ink,
            weight: 400,
            font,
            size,
            justify: Justify::Center,
            padding: pad(8.0, 0.0),
            resting: BoxStyle::NONE,
            hover: BoxStyle::solid(ColorToken::Foreground.alpha(0.05)),
            pressed: BoxStyle::solid(ColorToken::Foreground.alpha(0.12)),
        }
    }

    fn radius(mut self, radius: f32) -> ButtonLook {
        self.resting = self.resting.with_radius(radius);
        self.hover = self.hover.with_radius(radius);
        self.pressed = self.pressed.with_radius(radius);
        self
    }
}

/// The ink a part draws with: the accent, or the error color for a
/// destructive one.
fn ink(part: Part) -> Rgba {
    match part {
        Part::Destructive => ColorToken::Error.rgba(),
        _ => ColorToken::Primary.rgba(),
    }
}

const fn fixed(width: f32, height: f32) -> Sizing {
    Sizing {
        width: Length::Fixed(width),
        height: Length::Fixed(height),
    }
}

const FILL: Length = Length::Fill { weight: 1.0 };

fn column(gap: f32, padding: Inset, size: Sizing, style: BoxStyle) -> FlexStyle {
    FlexStyle {
        axis: Axis::Column,
        gap,
        padding,
        align: Align::Stretch,
        justify: Justify::Start,
        size,
        style,
    }
}

fn row(gap: f32, justify: Justify) -> FlexStyle {
    FlexStyle {
        axis: Axis::Row,
        gap,
        padding: Inset::all(0.0),
        align: Align::Stretch,
        justify,
        size: Sizing {
            width: FILL,
            height: Length::Fit,
        },
        style: BoxStyle::NONE,
    }
}

/// A wrapped line of text, `size` points, `weight`, aligned `align`.
fn text(cx: &mut BuildCx<'_>, s: &str, size: f32, weight: u16, ink: Rgba, align: TextAlign) {
    label(s)
        .font_size(size)
        .weight(FontWeight(weight))
        .color(ink)
        .align(align)
        .wrap()
        .size(Sizing {
            width: FILL,
            height: Length::Fit,
        })
        .build_node(cx);
}

/// A hairline across a card, or down between two buttons.
fn hairline(cx: &mut BuildCx<'_>, down: bool) {
    let size = if down {
        Sizing {
            width: Length::Fixed(0.5),
            height: FILL,
        }
    } else {
        Sizing {
            width: FILL,
            height: Length::Fixed(0.5),
        }
    };
    cx.leaf(LeafStyle {
        size,
        style: BoxStyle::solid(ColorToken::Outline.alpha(0.6)),
    });
}

/// A button of `choice` drawn as `look` says, answering through `sink`.
fn dialog_button(
    cx: &mut BuildCx<'_>,
    choice: &Choice,
    look: ButtonLook,
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let pressed = cx.state(StateValue::Bool(false));
    let hovered = cx.state(StateValue::Bool(false));
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            gap: 0.0,
            padding: look.padding,
            align: Align::Center,
            justify: look.justify,
            size: look.size,
            style: look.resting,
        },
        |cx| {
            label(&choice.caption)
                .font_size(look.font)
                .weight(FontWeight(look.weight))
                .color(look.ink)
                .build_node(cx);
        },
    );
    cx.interaction_style(
        node,
        InteractionStyle {
            resting: look.resting,
            hover: look.hover,
            pressed: look.pressed,
            pressed_cell: Some(pressed),
            hover_cell: Some(hovered),
        },
    );
    let answer = choice.answer;
    let sink = sink.clone();
    let act: Action = action(move |ev| sink.send(ev, answer));
    on_press_keys(cx, node, act, Some((pressed, hovered)), |_| false);
    cx.semantics(
        node,
        Semantics::role(Role::Button).with_label(&choice.caption),
    );
    built.buttons.push((choice.part, node.id()));
    node
}

/// A press on the card stays the card's, so only one on the scrim reaches
/// the layer.
fn hold_presses(cx: &mut BuildCx<'_>, card: Handle) {
    cx.on_pointer(card, |ev| {
        if ev.phase() != DispatchPhase::Capture {
            ev.stop_propagation();
        }
    });
}

/// A centered dialog: a layer over the window dimmed by its scrim, its card
/// in the middle.
fn build_card(
    cx: &mut BuildCx<'_>,
    request: &Request,
    look: DialogLook,
    room: DialogRoom,
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let (title, message, buttons) = choices(request.ask(), look);
    let sheet = matches!(request.ask(), Ask::ActionSheet(_));
    let scrim = match look {
        DialogLook::Ios => SCRIM_IOS,
        DialogLook::Mac => SCRIM_MAC,
        DialogLook::Material => SCRIM_MATERIAL,
    };
    let root = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            gap: 0.0,
            padding: Inset::all(0.0),
            align: Align::Center,
            justify: Justify::Center,
            size: Sizing::fill(),
            style: BoxStyle::solid(scrim),
        },
        |cx| {
            let card = match look {
                DialogLook::Ios => ios_card(cx, title, message, &buttons, sink, built),
                DialogLook::Mac => mac_card(cx, title, message, &buttons, sink, built),
                DialogLook::Material => {
                    let width = (room.width - 48.0).clamp(220.0, 312.0);
                    material_card(cx, title, message, &buttons, sheet, width, sink, built)
                }
            };
            hold_presses(cx, card);
            // An alert or a confirmation interrupts, and is read as it
            // opens; an action sheet offers.
            let role = if sheet {
                Role::Dialog
            } else {
                Role::AlertDialog
            };
            let mut semantics = Semantics::role(role).with_label(title);
            if !message.is_empty() {
                semantics = semantics.with_hint(message);
            }
            cx.semantics(card, semantics);
            built.card = Some(card.id());
        },
    );
    // A Material dialog goes with a press on its scrim; Apple's wait.
    if look == DialogLook::Material {
        let cancel = sink.clone();
        cx.on_pointer(root, move |ev| {
            if ev.phase() == DispatchPhase::Target
                && ev.pointer().is_some_and(|p| p.phase == PointerPhase::Down)
            {
                ev.stop_propagation();
                cancel.send(ev, None);
            }
        });
    }
    root
}

/// iOS's alert card: 270 points wide, its buttons along its foot.
fn ios_card(
    cx: &mut BuildCx<'_>,
    title: &str,
    message: &str,
    buttons: &[Choice],
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let card_style = BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(14.0);
    cx.flex(
        column(
            0.0,
            Inset::all(0.0),
            Sizing {
                width: Length::Fixed(270.0),
                height: Length::Fit,
            },
            card_style,
        ),
        |cx| {
            cx.flex(
                column(
                    3.0,
                    Inset {
                        left: 16.0,
                        top: 19.0,
                        right: 16.0,
                        bottom: 18.0,
                    },
                    Sizing {
                        width: FILL,
                        height: Length::Fit,
                    },
                    BoxStyle::NONE,
                ),
                |cx| {
                    if !title.is_empty() {
                        let ink = ColorToken::Foreground.rgba();
                        text(cx, title, 17.0, 600, ink, TextAlign::Center);
                    }
                    if !message.is_empty() {
                        let ink = ColorToken::Foreground.rgba();
                        text(cx, message, 13.0, 400, ink, TextAlign::Center);
                    }
                },
            );
            let look = |part: Part, width: Length| {
                let mut look = ButtonLook::quiet(
                    ink(part),
                    17.0,
                    Sizing {
                        width,
                        height: Length::Fixed(44.0),
                    },
                );
                if part == Part::Cancel {
                    look.weight = 600;
                }
                look
            };
            if buttons.len() == 2 {
                hairline(cx, false);
                cx.flex(row(0.0, Justify::Start), |cx| {
                    dialog_button(cx, &buttons[0], look(buttons[0].part, FILL), sink, built);
                    hairline(cx, true);
                    dialog_button(cx, &buttons[1], look(buttons[1].part, FILL), sink, built);
                });
            } else {
                for choice in buttons {
                    hairline(cx, false);
                    dialog_button(cx, choice, look(choice.part, FILL), sink, built);
                }
            }
        },
    )
}

/// macOS's alert card: compact, its buttons stacked full width.
fn mac_card(
    cx: &mut BuildCx<'_>,
    title: &str,
    message: &str,
    buttons: &[Choice],
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let mut card = cx.flex(
        column(
            10.0,
            Inset::all(16.0),
            Sizing {
                width: Length::Fixed(260.0),
                height: Length::Fit,
            },
            BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(12.0),
        ),
        |cx| {
            if !title.is_empty() {
                let ink = ColorToken::Foreground.rgba();
                text(cx, title, 13.0, 700, ink, TextAlign::Center);
            }
            if !message.is_empty() {
                let ink = ColorToken::Foreground.rgba();
                text(cx, message, 11.0, 400, ink, TextAlign::Center);
            }
            cx.flex(
                column(
                    8.0,
                    Inset {
                        left: 0.0,
                        top: 6.0,
                        right: 0.0,
                        bottom: 0.0,
                    },
                    Sizing {
                        width: FILL,
                        height: Length::Fit,
                    },
                    BoxStyle::NONE,
                ),
                |cx| {
                    let filled = buttons.iter().any(|b| b.part == Part::Default);
                    for choice in buttons {
                        // The default fills with the accent; with none (a
                        // destructive confirmation) Cancel does.
                        let lead = choice.part == Part::Default
                            || !filled && choice.part == Part::Cancel && buttons.len() == 2;
                        let size = Sizing {
                            width: FILL,
                            height: Length::Fixed(28.0),
                        };
                        let look = if lead {
                            ButtonLook {
                                ink: ColorToken::OnPrimary.rgba(),
                                resting: BoxStyle::solid(ColorToken::Primary.rgba()),
                                hover: BoxStyle::solid(ColorToken::PrimaryHover.rgba()),
                                pressed: BoxStyle::solid(ColorToken::PrimaryPressed.rgba()),
                                ..ButtonLook::quiet(ColorToken::OnPrimary.rgba(), 13.0, size)
                            }
                        } else {
                            let ink = match choice.part {
                                Part::Destructive => ColorToken::Error.rgba(),
                                _ => ColorToken::Foreground.rgba(),
                            };
                            ButtonLook {
                                resting: BoxStyle::solid(ColorToken::Foreground.alpha(0.08)),
                                hover: BoxStyle::solid(ColorToken::Foreground.alpha(0.12)),
                                pressed: BoxStyle::solid(ColorToken::Foreground.alpha(0.18)),
                                ..ButtonLook::quiet(ink, 13.0, size)
                            }
                        };
                        dialog_button(cx, choice, look.radius(6.0), sink, built);
                    }
                },
            );
        },
    );
    card = cx.shadow(
        card,
        viso_ui::Shadow::below(Rgba::new(0.0, 0.0, 0.0, 0.25), 8.0, 24.0),
    );
    card
}

/// Material 3's dialog card: its text buttons at its end, or its options
/// as rows over its Cancel.
#[allow(clippy::too_many_arguments)]
fn material_card(
    cx: &mut BuildCx<'_>,
    title: &str,
    message: &str,
    buttons: &[Choice],
    rows: bool,
    width: f32,
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let side = if rows { 0.0 } else { 24.0 };
    cx.flex(
        column(
            16.0,
            Inset {
                left: side,
                top: 24.0,
                right: side,
                bottom: if rows { 8.0 } else { 24.0 },
            },
            Sizing {
                width: Length::Fixed(width),
                height: Length::Fit,
            },
            BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(28.0),
        ),
        |cx| {
            if !title.is_empty() || !message.is_empty() {
                cx.flex(
                    column(
                        16.0,
                        Inset {
                            left: 24.0 - side,
                            top: 0.0,
                            right: 24.0 - side,
                            bottom: 0.0,
                        },
                        Sizing {
                            width: FILL,
                            height: Length::Fit,
                        },
                        BoxStyle::NONE,
                    ),
                    |cx| {
                        if !title.is_empty() {
                            let ink = ColorToken::Foreground.rgba();
                            text(cx, title, 24.0, 400, ink, TextAlign::Start);
                        }
                        if !message.is_empty() {
                            let ink = ColorToken::Muted.rgba();
                            text(cx, message, 14.0, 400, ink, TextAlign::Start);
                        }
                    },
                );
            }
            let (options, cancel) = if rows {
                buttons.split_at(buttons.len() - 1)
            } else {
                (&buttons[..0], buttons)
            };
            if !options.is_empty() {
                cx.flex(
                    column(
                        0.0,
                        Inset::all(0.0),
                        Sizing {
                            width: FILL,
                            height: Length::Fit,
                        },
                        BoxStyle::NONE,
                    ),
                    |cx| {
                        for choice in options {
                            let ink = match choice.part {
                                Part::Destructive => ColorToken::Error.rgba(),
                                _ => ColorToken::Foreground.rgba(),
                            };
                            let mut look = ButtonLook::quiet(
                                ink,
                                16.0,
                                Sizing {
                                    width: FILL,
                                    height: Length::Fixed(48.0),
                                },
                            );
                            look.justify = Justify::Start;
                            look.padding = pad(24.0, 0.0);
                            dialog_button(cx, choice, look, sink, built);
                        }
                    },
                );
            }
            let mut end = row(8.0, Justify::End);
            if rows {
                end.padding = pad(16.0, 0.0);
            }
            cx.flex(end, |cx| {
                for choice in cancel {
                    let look = ButtonLook {
                        weight: 500,
                        padding: pad(12.0, 0.0),
                        ..ButtonLook::quiet(
                            ink(choice.part),
                            14.0,
                            Sizing {
                                width: Length::Fit,
                                height: Length::Fixed(40.0),
                            },
                        )
                    };
                    dialog_button(cx, choice, look.radius(20.0), sink, built);
                }
            });
        },
    )
}

/// An action sheet rising from the bottom: iOS's two cards, or Material's
/// bottom sheet of rows.
fn build_sheet(
    cx: &mut BuildCx<'_>,
    request: &Request,
    look: DialogLook,
    room: DialogRoom,
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let (title, message, buttons) = choices(request.ask(), look);
    let (options, cancel) = buttons.split_at(buttons.len() - 1);
    let ios = look == DialogLook::Ios;
    let root = cx.stack(
        viso_ui::StackStyle {
            align: viso_ui::Alignment2D::Bottom,
            padding: Inset::all(0.0),
            size: Sizing::fill(),
            style: BoxStyle::NONE,
        },
        |cx| {
            let panel = if ios {
                ios_sheet(cx, title, message, options, &cancel[0], room, sink, built)
            } else {
                material_sheet(cx, title, message, options, room, sink, built)
            };
            hold_presses(cx, panel);
            let label = if title.is_empty() { "Options" } else { title };
            cx.semantics(panel, Semantics::role(Role::Dialog).with_label(label));
            built.card = Some(panel.id());
        },
    );
    let scrim = if ios { SCRIM_IOS } else { SCRIM_MATERIAL };
    cx.sheet(
        root,
        viso_ui::SheetSpec {
            edge: SheetEdge::Bottom,
            detents: Vec::new(),
            dismissible: !ios,
        },
        Some(scrim),
    );
    root
}

/// iOS's action sheet: the options in one card under their title, Cancel
/// in another.
#[allow(clippy::too_many_arguments)]
fn ios_sheet(
    cx: &mut BuildCx<'_>,
    title: &str,
    message: &str,
    options: &[Choice],
    cancel: &Choice,
    room: DialogRoom,
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let card = || {
        column(
            0.0,
            Inset::all(0.0),
            Sizing {
                width: FILL,
                height: Length::Fit,
            },
            BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(13.0),
        )
    };
    let option = |part: Part| {
        ButtonLook::quiet(
            ink(part),
            20.0,
            Sizing {
                width: FILL,
                height: Length::Fixed(57.0),
            },
        )
    };
    let width = room.width.min(500.0) - 16.0;
    cx.flex(
        column(
            8.0,
            Inset {
                left: 8.0,
                top: 0.0,
                right: 8.0,
                bottom: room.bottom.max(8.0),
            },
            Sizing {
                width: Length::Fixed(width + 16.0),
                height: Length::Fit,
            },
            BoxStyle::NONE,
        ),
        |cx| {
            cx.flex(card(), |cx| {
                if !title.is_empty() || !message.is_empty() {
                    cx.flex(
                        column(
                            2.0,
                            pad(16.0, 14.0),
                            Sizing {
                                width: FILL,
                                height: Length::Fit,
                            },
                            BoxStyle::NONE,
                        ),
                        |cx| {
                            let ink = ColorToken::Muted.rgba();
                            if !title.is_empty() {
                                text(cx, title, 13.0, 600, ink, TextAlign::Center);
                            }
                            if !message.is_empty() {
                                text(cx, message, 13.0, 400, ink, TextAlign::Center);
                            }
                        },
                    );
                }
                for (i, choice) in options.iter().enumerate() {
                    if i > 0 || !title.is_empty() || !message.is_empty() {
                        hairline(cx, false);
                    }
                    dialog_button(cx, choice, option(choice.part), sink, built);
                }
            });
            cx.flex(card(), |cx| {
                let mut look = option(Part::Cancel);
                look.weight = 600;
                dialog_button(cx, cancel, look, sink, built);
            });
        },
    )
}

/// Material's bottom sheet of rows under a drag handle; the scrim, a drag
/// down and Escape cancel it.
fn material_sheet(
    cx: &mut BuildCx<'_>,
    title: &str,
    message: &str,
    options: &[Choice],
    room: DialogRoom,
    sink: &Sink,
    built: &mut Built,
) -> Handle {
    let panel = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            gap: 0.0,
            padding: Inset {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: room.bottom + 8.0,
            },
            align: Align::Stretch,
            justify: Justify::Start,
            size: Sizing {
                width: Length::Fixed(room.width.min(640.0)),
                height: Length::Fit,
            },
            style: BoxStyle::solid(ColorToken::Surface.rgba()),
        },
        |cx| {
            cx.flex(
                FlexStyle {
                    axis: Axis::Column,
                    gap: 0.0,
                    padding: pad(0.0, 16.0),
                    align: Align::Center,
                    justify: Justify::Start,
                    size: Sizing {
                        width: FILL,
                        height: Length::Fit,
                    },
                    style: BoxStyle::NONE,
                },
                |cx| {
                    cx.leaf(LeafStyle {
                        size: fixed(32.0, 4.0),
                        style: BoxStyle::solid(ColorToken::Muted.alpha(0.4)).with_radius(2.0),
                    });
                },
            );
            if !title.is_empty() || !message.is_empty() {
                cx.flex(
                    column(
                        4.0,
                        Inset {
                            left: 24.0,
                            top: 0.0,
                            right: 24.0,
                            bottom: 8.0,
                        },
                        Sizing {
                            width: FILL,
                            height: Length::Fit,
                        },
                        BoxStyle::NONE,
                    ),
                    |cx| {
                        if !title.is_empty() {
                            let ink = ColorToken::Foreground.rgba();
                            text(cx, title, 16.0, 500, ink, TextAlign::Start);
                        }
                        if !message.is_empty() {
                            let ink = ColorToken::Muted.rgba();
                            text(cx, message, 14.0, 400, ink, TextAlign::Start);
                        }
                    },
                );
            }
            for choice in options {
                let ink = match choice.part {
                    Part::Destructive => ColorToken::Error.rgba(),
                    _ => ColorToken::Foreground.rgba(),
                };
                let mut look = ButtonLook::quiet(
                    ink,
                    16.0,
                    Sizing {
                        width: FILL,
                        height: Length::Fixed(56.0),
                    },
                );
                look.justify = Justify::Start;
                look.padding = pad(24.0, 0.0);
                dialog_button(cx, choice, look, sink, built);
            }
        },
    );
    built.round_top = Some(panel.id());
    panel
}
