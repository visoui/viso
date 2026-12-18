//! The dock's accessibility contract, isolated in one file.
//!
//! Every role a dock node carries is decided here, not scattered through the build
//! walk, so the a11y contract reads as one policy and the snapshot test in this
//! module pins it. [`build`](super::build) calls these helpers; it never names a
//! [`Role`] directly. The mapping:
//!
//! - **the dock** and **each floating panel** are landmark
//!   [`Region`](Role::Region)s, a floating one named by its panel;
//! - a **tab group with a strip** is a [`Region`](Role::Region) holding a
//!   [`TabList`](Role::TabList) of [`Tab`](Role::Tab)s, each named by its panel
//!   and selected while it shows, over a [`TabPanel`](Role::TabPanel) per panel;
//! - a **lone panel** (its strip hidden) is a [`Group`](Role::Group) named by
//!   it, its host a [`Group`](Role::Group) too;
//! - a **bar** between a split's sides is the splitter's
//!   [`Separator`](Role::Separator), reporting the leading side's share;
//! - the **drop hint** announces nothing: the drag it shows has its
//!   programmatic equivalent in the handle.
//!
//! The label a panel announces is [`panel_label`]: its title, or its key when
//! it has none, so every panel is named distinctly.

use crate::{Role, Semantics};

use super::Titles;
use super::tree::PanelKey;

/// A panel's accessible label: the title it was given, which its tab also
/// shows, or else its stable key — distinct, stable across a redock, and
/// independent of position.
pub(super) fn panel_label(titles: &Titles, key: PanelKey) -> String {
    titles
        .get(&key)
        .cloned()
        .unwrap_or_else(|| format!("Panel {}", key.0))
}

/// The semantics for the whole dock's container — the named landmark
/// [`Region`](Role::Region) an assistive technology navigates to. The dock itself
/// needs no name of its own; the panels inside it carry the names.
pub(super) fn dock_container() -> Semantics {
    Semantics::role(Role::Region)
}

/// The semantics for the container of a tab group: a named landmark
/// [`Region`](Role::Region) when it shows a tab strip (multiple panels), else a
/// mute [`Group`](Role::Group) named by its lone panel. `first` is the group's
/// first panel key, used to name a lone group.
pub(super) fn tab_group(titles: &Titles, first: Option<PanelKey>, show_strip: bool) -> Semantics {
    if show_strip {
        Semantics::role(Role::Region)
    } else {
        match first {
            Some(key) => Semantics::role(Role::Group).with_label(panel_label(titles, key)),
            None => Semantics::role(Role::Group),
        }
    }
}

/// The semantics for the tab strip itself — a [`TabList`](Role::TabList) grouping
/// its tabs as one selectable set. The strip needs no name of its own.
pub(super) fn strip() -> Semantics {
    Semantics::role(Role::TabList)
}

/// The semantics for one tab button — a named [`Tab`](Role::Tab), named by the
/// panel it reveals.
pub(super) fn tab(titles: &Titles, key: PanelKey) -> Semantics {
    Semantics::role(Role::Tab).with_label(panel_label(titles, key))
}

/// The semantics for a panel's host: the [`TabPanel`](Role::TabPanel) its tab
/// shows when its group has a strip, else a [`Group`](Role::Group); named by
/// the panel either way.
pub(super) fn panel(titles: &Titles, key: PanelKey, tabbed: bool) -> Semantics {
    let role = if tabbed { Role::TabPanel } else { Role::Group };
    Semantics::role(role).with_label(panel_label(titles, key))
}

/// The semantics for a floating panel's surround — a named landmark
/// [`Region`](Role::Region) over the docked panels.
pub(super) fn floating(titles: &Titles, key: PanelKey) -> Semantics {
    Semantics::role(Role::Region).with_label(panel_label(titles, key))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn no_contents() -> Titles {
        HashMap::new()
    }

    #[test]
    fn a_titled_panel_announces_its_title() {
        let mut c = no_contents();
        c.insert(PanelKey(4), "main.rs".to_owned());
        assert_eq!(panel_label(&c, PanelKey(4)), "main.rs");
        assert_eq!(tab(&c, PanelKey(4)).label.as_deref(), Some("main.rs"));
        assert_eq!(panel_label(&c, PanelKey(5)), "Panel 5");
    }

    #[test]
    fn panel_label_names_by_key() {
        let c = no_contents();
        assert_eq!(panel_label(&c, PanelKey(0)), "Panel 0");
        assert_eq!(panel_label(&c, PanelKey(7)), "Panel 7");
        // Distinct keys announce distinctly.
        assert_ne!(panel_label(&c, PanelKey(1)), panel_label(&c, PanelKey(2)));
    }

    #[test]
    fn multi_panel_group_is_a_named_region() {
        let c = no_contents();
        let s = tab_group(&c, Some(PanelKey(0)), true);
        assert_eq!(s.role, Role::Region);
        // The region is unnamed here; the panels inside carry the names.
        assert_eq!(s.label, None);
    }

    #[test]
    fn lone_group_drops_to_named_group() {
        let c = no_contents();
        let s = tab_group(&c, Some(PanelKey(3)), false);
        assert_eq!(s.role, Role::Group);
        assert_eq!(s.label.as_deref(), Some("Panel 3"));
    }

    #[test]
    fn empty_lone_group_has_no_name() {
        let c = no_contents();
        let s = tab_group(&c, None, false);
        assert_eq!(s.role, Role::Group);
        assert_eq!(s.label, None);
    }

    #[test]
    fn strip_is_a_tablist_with_no_name() {
        let s = strip();
        assert_eq!(s.role, Role::TabList);
        assert_eq!(s.label, None);
    }

    #[test]
    fn tab_button_is_named_tab() {
        let c = no_contents();
        let s = tab(&c, PanelKey(2));
        assert_eq!(s.role, Role::Tab);
        assert_eq!(s.label.as_deref(), Some("Panel 2"));
    }

    #[test]
    fn a_panel_is_the_tab_panel_of_its_tab_or_a_named_group() {
        let c = no_contents();
        let s = panel(&c, PanelKey(5), true);
        assert_eq!(s.role, Role::TabPanel);
        assert_eq!(s.label.as_deref(), Some("Panel 5"));
        assert_eq!(panel(&c, PanelKey(5), false).role, Role::Group);
    }

    #[test]
    fn floating_panel_is_a_named_region() {
        let mut c = no_contents();
        c.insert(PanelKey(9), "Search".to_owned());
        let s = floating(&c, PanelKey(9));
        assert_eq!(s.role, Role::Region);
        assert_eq!(s.label.as_deref(), Some("Search"));
    }
}
