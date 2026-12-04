//! The rooms a self-drawn title bar keeps for the system's window buttons.
//!
//! A room ([`NodeStore::keep_buttons_room`]) is as wide as the buttons and,
//! unless it is sized to fill or to a share of its parent, as tall as the bar
//! that centres them. It follows the window's chrome as the platform reports
//! it, and takes nothing while the window is full screen, where the system
//! shows its buttons in a bar of its own, or where no buttons sit over the
//! window's content.

use crate::component::NodeStore;
use crate::layout::Length;
use crate::node::NodeId;

/// A room kept for the window's buttons.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ButtonsRoom {
    node: NodeId,
    /// Its height is the bar's rather than its own.
    bar_height: bool,
}

impl NodeStore {
    /// Keeps node `id` as the room the system's window buttons take: as wide
    /// as they are and, where it asks for a fixed or a content-sized height,
    /// as tall as the bar that centres them. A no-op for a stale handle.
    pub fn keep_buttons_room(&mut self, id: NodeId) {
        if !self.arena().is_live(id) {
            return;
        }
        let bar_height = matches!(
            self.layout_input(id).size().height,
            Length::Fixed(_) | Length::Fit | Length::MinContent | Length::MaxContent
        );
        let mut rooms = std::mem::take(&mut self.buttons_rooms);
        rooms.retain(|room| room.node != id && self.arena().is_live(room.node));
        let room = ButtonsRoom {
            node: id,
            bar_height,
        };
        rooms.push(room);
        self.buttons_rooms = rooms;
        self.size_buttons_room(room);
    }

    /// Sizes every room kept for the window's buttons to them as they are now.
    pub(crate) fn size_buttons_rooms(&mut self) {
        if self.buttons_rooms.is_empty() {
            return;
        }
        let mut rooms = std::mem::take(&mut self.buttons_rooms);
        rooms.retain(|room| self.arena().is_live(room.node));
        for &room in &rooms {
            self.size_buttons_room(room);
        }
        self.buttons_rooms = rooms;
    }

    fn size_buttons_room(&mut self, room: ButtonsRoom) {
        let chrome = self.window_chrome();
        let shown = !self.window_fullscreen();
        let extent = |length: Option<f32>| Length::Fixed(length.filter(|_| shown).unwrap_or(0.0));
        let mut size = self.layout_input(room.node).size();
        size.width = extent(chrome.buttons_width);
        if room.bar_height {
            size.height = extent(chrome.buttons_height);
        }
        self.set_fixed_size(room.node, size);
    }
}

#[cfg(test)]
mod tests {
    use crate::component::{BuildCx, FlexStyle, LeafStyle, NodeStore};
    use crate::layout::{Length, Sizing};
    use crate::node::NodeId;
    use crate::style::BoxStyle;
    use crate::window::{ChromeContext, WindowChrome};

    fn chrome(width: f32, height: f32) -> ChromeContext {
        ChromeContext {
            chrome: WindowChrome::SelfDrawn,
            buttons_width: Some(width),
            buttons_height: Some(height),
        }
    }

    fn size(store: &NodeStore, id: NodeId) -> (Length, Length) {
        let s = store.layout_input(id).size();
        (s.width, s.height)
    }

    #[test]
    fn a_room_follows_the_buttons_and_takes_nothing_full_screen() {
        let mut store = NodeStore::new();
        let (mut fit, mut fill) = (None, None);
        {
            let mut cx = BuildCx::new(&mut store);
            cx.flex(FlexStyle::default(), |cx| {
                let leaf = |size| LeafStyle {
                    size,
                    style: BoxStyle::NONE,
                };
                fit = Some(cx.leaf(leaf(Sizing::fixed(10.0, 10.0))).id());
                fill = Some(
                    cx.leaf(leaf(Sizing {
                        width: Length::Fit,
                        height: Length::fill(),
                    }))
                    .id(),
                );
            });
        }
        let (fit, fill) = (fit.unwrap(), fill.unwrap());
        store.set_window_chrome(chrome(68.0, 32.0));
        store.keep_buttons_room(fit);
        store.keep_buttons_room(fill);
        assert_eq!(
            size(&store, fit),
            (Length::Fixed(68.0), Length::Fixed(32.0))
        );
        assert_eq!(size(&store, fill), (Length::Fixed(68.0), Length::fill()));

        // Kept again, as a delivery does, a room keeps the bar's height.
        store.keep_buttons_room(fit);
        store.set_window_chrome(chrome(76.0, 40.0));
        assert_eq!(
            size(&store, fit),
            (Length::Fixed(76.0), Length::Fixed(40.0))
        );
        assert_eq!(size(&store, fill), (Length::Fixed(76.0), Length::fill()));

        store.window_fullscreen_changed(true);
        assert_eq!(size(&store, fit), (Length::Fixed(0.0), Length::Fixed(0.0)));
        store.window_fullscreen_changed(false);
        assert_eq!(
            size(&store, fit),
            (Length::Fixed(76.0), Length::Fixed(40.0))
        );

        // Where no buttons sit over the window's content, nothing.
        store.set_window_chrome(ChromeContext::default());
        assert_eq!(size(&store, fit), (Length::Fixed(0.0), Length::Fixed(0.0)));
    }
}
