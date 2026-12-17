//! Menus — lists of commands that open over the content: from the anchor
//! they hang off, or at the press that asks for one — shared by the menu
//! widgets and a view's `Menu`, `ContextMenu` and `MenuBar`.
//!
//! A menu holds items split into sections by separators. An item
//! shows its label and, if it has them, an icon, the text of its shortcut,
//! a check or radio mark, and the chevron of a submenu; an item may be
//! disabled, which dims it and takes no pick. Picking an item closes the
//! menu and runs its pick; a check item turns over and a radio item becomes
//! the one chosen in its section first, and the pick hears the new state.
//!
//! The menu is an anchored layer ([`crate::anchored`]): below its anchor
//! (a context menu beside the press), flipped and shifted to stay in the
//! window. A submenu sits beside the item that opened it, its first item
//! level with that item. A press outside every open menu closes them.
//!
//! The pointer: a press on the anchor opens the menu, and a release on an
//! item picks it, so a press, drag and release picks in one gesture; a
//! release near where the menu opened does not. Hovering highlights an item;
//! resting on one with a submenu opens it after [`HOVER_OPEN`], and a click
//! opens it at once. While the pointer heads for an open submenu across
//! other items it stays open ([`HOVER_GRACE`]). A context menu opens on a
//! secondary press (Control and press on Apple systems), a long press, and,
//! off Apple systems, the menu key or Shift+F10.
//!
//! The keyboard: Enter, Space or Down on the anchor opens the menu with its
//! first item highlighted, Up with its last. In the menu Up and Down move the
//! highlight over the enabled items, wrapping, Home and End to the first and
//! last; the reading-direction key (Right, Left right to left) opens the
//! highlighted item's submenu and the other goes back; Enter and Space pick
//! the highlighted item; typing jumps to the next item whose label starts
//! with what was typed in the last second; Escape closes one level, Tab all
//! of them. A closed menu gives the focus back to where it was.
//!
//! An `&` in a label marks its access key (`&Open` answers to O, `&&` is an
//! `&` of the text): typing it in the menu picks the item, or steps between
//! the items sharing it; a menu with none jumps by what was typed. A menu
//! the keyboard opened underlines its access keys.
//!
//! A menu bar is a row of such menus under their titles: a press on a
//! title opens its menu and, while one shows, the pointer crossing another
//! title opens that one. Off Apple systems Alt alone or F10 takes the
//! keyboard to it and Alt and a title's access key opens its menu
//! ([`crate::access`]); Left and Right move between the titles and, in a
//! menu, to the next menu where no submenu opens; Escape closes the menu,
//! then leaves the bar, the focus back where it was.
//!
//! Semantics: the menu is a `menu`, its items `menuitem`,
//! `menuitemcheckbox` or `menuitemradio` announcing whether they are
//! checked, an item with a submenu whether it is expanded, a separator a
//! `separator`; a menu's anchor is a `button` announcing whether its menu is
//! expanded; a menu bar is a `menubar` of `menuitem` titles announcing the
//! same.
//!
//! Invalidation: the menus build once with their anchor. Opening and closing
//! show and hide them; a highlight is a `PAINT` of one row's look.

mod bar;
mod build;
mod state;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::{
    Anchoring, BoxStyle, ColorToken, EventCx, Inset, Key, LengthToken, Modifiers, Rgba, Shadow,
    primary_is_logo,
};

pub use bar::{BarState, Title};
pub use build::{
    Columns, RowSpec, TitleLook, announce_expanded, beside, hang_panel, panel_look, panel_strut,
    row, rule, title,
};
pub use state::{Level, MarkCell, MenuState, Row, Start};

/// How long the pointer rests on an item before its submenu opens.
pub const HOVER_OPEN: Duration = Duration::from_millis(200);

/// How long a submenu stays open while the pointer heads for it across
/// other items.
pub const HOVER_GRACE: Duration = Duration::from_millis(300);

/// How long what was typed counts toward the label it jumps to.
pub const TYPE_AHEAD: Duration = Duration::from_millis(1000);

/// What an item's pick runs, told whether a check or radio item is now
/// checked.
pub type Pick = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, bool)>>;

/// What runs when the menus close.
pub type Close = Rc<RefCell<dyn FnMut(&mut EventCx<'_>)>>;

/// An item's mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A check, turned over by a pick.
    Check(bool),
    /// A radio mark, one chosen in its section.
    Radio(bool),
}

/// How a menu looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuStyle {
    /// The panel the items sit in.
    pub panel: BoxStyle,
    pub shadow: Option<Shadow>,
    /// The room between the panel's edge and its items.
    pub padding: Inset,
    /// The room inside an item.
    pub item_padding: Inset,
    /// The least width of a panel.
    pub min_width: f32,
    pub font_size: f32,
    pub ink: Rgba,
    /// The ink of shortcuts and chevrons.
    pub quiet: Rgba,
    /// A highlighted item's box.
    pub highlight: BoxStyle,
    /// A separator's line.
    pub rule: Rgba,
    /// The opacity of a disabled item.
    pub disabled: f32,
    /// Where a menu sits against its anchor.
    pub placement: Anchoring,
}

impl Default for MenuStyle {
    fn default() -> Self {
        MenuStyle {
            panel: BoxStyle {
                border: crate::Border {
                    width: 1.0,
                    color: ColorToken::Outline.rgba(),
                },
                ..BoxStyle::solid(ColorToken::Surface.rgba())
                    .with_radius(LengthToken::RadiusMedium.dp())
            },
            shadow: Some(Shadow::FLOATING),
            padding: Inset::all(5.0),
            item_padding: Inset {
                left: 10.0,
                right: 12.0,
                top: 5.0,
                bottom: 5.0,
            },
            min_width: 180.0,
            font_size: 14.0,
            ink: ColorToken::Foreground.rgba(),
            quiet: ColorToken::Muted.rgba(),
            highlight: BoxStyle::solid(ColorToken::Primary.alpha(0.14)).with_radius(5.0),
            rule: ColorToken::Outline.rgba(),
            disabled: 0.4,
            placement: Anchoring::default(),
        }
    }
}

/// How a menu bar looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuBarStyle {
    /// The bar's box.
    pub bar: BoxStyle,
    /// The room between the bar's edge and its titles.
    pub padding: Inset,
    /// The room inside a title.
    pub title_padding: Inset,
    /// The room between titles.
    pub gap: f32,
    pub font_size: f32,
    pub ink: Rgba,
    /// A title's box while the pointer is on it, its menu shows or the
    /// keyboard is on it.
    pub highlight: BoxStyle,
    /// The opacity of a disabled title.
    pub disabled: f32,
    /// How its menus look and sit below their titles.
    pub menu: MenuStyle,
}

impl Default for MenuBarStyle {
    fn default() -> Self {
        let menu = MenuStyle {
            // Flush under its title, even at the window's edge.
            placement: Anchoring {
                gap: 2.0,
                margin: 0.0,
                ..Anchoring::default()
            },
            ..MenuStyle::default()
        };
        MenuBarStyle {
            bar: BoxStyle::NONE,
            padding: Inset {
                left: 4.0,
                right: 4.0,
                top: 2.0,
                bottom: 2.0,
            },
            title_padding: Inset {
                left: 8.0,
                right: 8.0,
                top: 4.0,
                bottom: 4.0,
            },
            gap: 0.0,
            font_size: menu.font_size,
            ink: menu.ink,
            highlight: menu.highlight,
            disabled: menu.disabled,
            menu,
        }
    }
}

/// How the platform spells a shortcut of the key named `key` with
/// `modifiers` held: `⌃⌥⇧⌘K` on Apple systems, `Ctrl+Alt+Shift+K`
/// elsewhere.
pub fn shortcut_text(modifiers: Modifiers, key: &str) -> String {
    let m = modifiers;
    let mut out = String::new();
    if primary_is_logo() {
        for (held, sign) in [
            (m.control, '⌃'),
            (m.alt, '⌥'),
            (m.shift, '⇧'),
            (m.logo, '⌘'),
        ] {
            if held {
                out.push(sign);
            }
        }
    } else {
        for (held, word) in [
            (m.control, "Ctrl+"),
            (m.logo, "Win+"),
            (m.alt, "Alt+"),
            (m.shift, "Shift+"),
        ] {
            if held {
                out.push_str(word);
            }
        }
    }
    out.push_str(key);
    out
}

/// The name a shortcut shows for `key`, the platform's way.
pub fn key_name(key: Key) -> String {
    let apple = primary_is_logo();
    let named = match (key, apple) {
        (Key::Enter, true) => "↩",
        (Key::Enter, false) => "Enter",
        (Key::Escape, true) => "⎋",
        (Key::Escape, false) => "Esc",
        (Key::Tab, true) => "⇥",
        (Key::Tab, false) => "Tab",
        (Key::Space, _) => "Space",
        (Key::Backspace, true) => "⌫",
        (Key::Backspace, false) => "Backspace",
        (Key::Delete, true) => "⌦",
        (Key::Delete, false) => "Del",
        (Key::Left, _) => "←",
        (Key::Right, _) => "→",
        (Key::Up, _) => "↑",
        (Key::Down, _) => "↓",
        (Key::Home, true) => "↖",
        (Key::Home, false) => "Home",
        (Key::End, true) => "↘",
        (Key::End, false) => "End",
        (Key::PageUp, true) => "⇞",
        (Key::PageUp, false) => "PgUp",
        (Key::PageDown, true) => "⇟",
        (Key::PageDown, false) => "PgDn",
        (Key::Insert, _) => "Ins",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    // Letters, digits and function keys spell themselves.
    format!("{key:?}").trim_start_matches("Digit").to_owned()
}
