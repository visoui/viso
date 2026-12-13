//! [`QrCodeView`] — a QR code of a text, drawn as one quad batch.
//!
//! The text is encoded by [`viso_ui::QrCode`] into the smallest symbol that
//! holds it at the error correction asked for (medium by default), and drawn
//! as each row's runs of dark modules over a light square that keeps a
//! quiet zone of four modules. The symbol's drawing maps onto the node's
//! box, so it draws crisp at any size; give it a square box. Its
//! [`QrCodeHandle`] shows another text, encoded again and repainting the one
//! node. A text too long for a version-40 symbol draws the light square
//! alone.
//!
//! To assistive technology it is an image named by its label ("QR code"
//! unless given) whose value is the text it holds, so a link shown as a QR
//! code is read out too.
//!
//! ```
//! use viso_widgets::qr_code;
//! use viso_ui::{BuildCx, Component, NodeStore, QrEcc};
//!
//! let mut store = NodeStore::new();
//! let mut cx = BuildCx::new(&mut store);
//! qr_code("https://viso.dev").ecc(QrEcc::Quartile).build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::qr::blank_drawing;
use viso_ui::{
    BuildCx, ColorToken, Component, Controls, Drawing, EventCx, Length, NodeId, NodeStore, QrCode,
    QrEcc, Rgba, Role, Semantics, Sizing, StateId, StateValue,
};

viso_ui::control_handle! {
    /// Shows another text in a built [`QrCodeView`]. Cheap to copy.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct QrCodeHandle;
}

impl QrCodeHandle {
    /// The text it shows.
    pub fn text(self, cx: &impl Controls) -> Option<String> {
        Some(cx.control::<QrParts>(self.0)?.text.borrow().clone())
    }

    /// Show `text`, encoded again once the handler returns.
    pub fn set_text(self, ev: &mut EventCx<'_>, text: &str) {
        let Some(parts) = ev.control::<QrParts>(self.0) else {
            return;
        };
        if *parts.text.borrow() == text {
            return;
        }
        text.clone_into(&mut parts.text.borrow_mut());
        let next = match ev.get(parts.revision) {
            Some(StateValue::Int(n)) => n.wrapping_add(1),
            _ => 1,
        };
        ev.set(parts.revision, StateValue::Int(next));
    }
}

/// What a built code's handle and its structure hook share.
struct QrParts {
    text: RefCell<String>,
    /// Raised by each new text, which the hook encodes.
    revision: StateId,
}

/// A QR code of a text. Construct one with [`qr_code`]. Invalidation: a new
/// text sets a new drawing (`PAINT`) and semantics.
#[derive(Debug, Clone, PartialEq)]
pub struct QrCodeView {
    text: String,
    ecc: QrEcc,
    dark: Rgba,
    light: Rgba,
    quiet: usize,
    label: Option<String>,
    size: Sizing,
    handle: Option<QrCodeHandle>,
}

/// A QR code of `text`, 160 points square.
pub fn qr_code(text: impl Into<String>) -> QrCodeView {
    QrCodeView {
        text: text.into(),
        ecc: QrEcc::Medium,
        dark: Rgba::new(0.0, 0.0, 0.0, 1.0),
        light: Rgba::new(1.0, 1.0, 1.0, 1.0),
        quiet: 4,
        label: None,
        size: Sizing::fixed(160.0, 160.0),
        handle: None,
    }
}

impl QrCodeView {
    /// Encode it at `ecc` or more.
    pub fn ecc(mut self, ecc: QrEcc) -> Self {
        self.ecc = ecc;
        self
    }

    /// Draw its modules `dark` on `light`. Readers want dark on light with
    /// strong contrast.
    pub fn colors(mut self, dark: Rgba, light: Rgba) -> Self {
        self.dark = dark;
        self.light = light;
        self
    }

    /// Draw its modules in the theme's foreground on its background.
    pub fn themed(self) -> Self {
        self.colors(ColorToken::Foreground.rgba(), ColorToken::Background.rgba())
    }

    /// Keep `modules` of quiet zone round it (four by default).
    pub fn quiet(mut self, modules: usize) -> Self {
        self.quiet = modules;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Set its own size request within its parent; keep it square.
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the code is
    /// built, so closures declared earlier can change its text.
    pub fn handle(mut self, handle: QrCodeHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build it into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> QrCodeHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }

    /// The drawing of `text`: the symbol, or the light square alone.
    fn drawing(&self, palette: &viso_ui::Palette, text: &str) -> Drawing {
        let (dark, light) = (palette.resolve(self.dark), palette.resolve(self.light));
        match QrCode::encode(text, self.ecc) {
            Ok(code) => code.drawing(dark, light, self.quiet),
            Err(_) => blank_drawing(light),
        }
    }

    /// Shows `text` on node `id`: its drawing and what it reports.
    fn show(&self, store: &mut NodeStore, id: NodeId, text: &str) {
        let drawing = self.drawing(store.palette(), text);
        store.set_drawing(id, drawing);
        store.set_semantics(id, self.semantics(text));
    }

    fn semantics(&self, text: &str) -> Semantics {
        Semantics::role(Role::Image)
            .with_label(self.label.clone().unwrap_or_else(|| "QR code".into()))
            .with_value(text)
    }
}

impl Component for QrCodeView {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let size = match (self.size.width, self.size.height) {
            (Length::Fit, Length::Fit) => Sizing::fixed(160.0, 160.0),
            _ => self.size,
        };
        if !cx.is_reactive() {
            // Without a store to read the theme from, the default palette's.
            let palette = viso_ui::Palette::default();
            let drawing = self.drawing(&palette, &self.text);
            let node = cx.drawing(size, drawing);
            cx.semantics(node, self.semantics(&self.text));
            return;
        }
        let node = cx.drawing(size, blank_drawing(self.light));
        cx.semantics(node, self.semantics(&self.text));
        let id = node.id();
        let me = self.clone();
        cx.structure(|s| me.show(s.store, id, &me.text));
        let Some(handle) = self.handle else {
            return;
        };
        let revision = cx.state(StateValue::Int(0));
        let parts = Rc::new(QrParts {
            text: RefCell::new(self.text.clone()),
            revision,
        });
        let shared = Rc::downgrade(&parts);
        cx.structure(|s| {
            s.store.add_structure_hook(id, [revision], move |s, _| {
                if let Some(parts) = shared.upgrade() {
                    let text = parts.text.borrow().clone();
                    me.show(s.store, id, &text);
                }
            });
        });
        cx.bind_control(handle.0, id, parts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_ui::{
        BindingTable, EffectStore, Key, KeyEvent, Modifiers, SemanticProjector, StateStore,
        TextEdits, Vec2, VirtualLists, run_structure_hooks,
    };

    #[test]
    fn its_handle_shows_another_text_and_it_reads_its_text() {
        let mut store = NodeStore::new();
        let mut states = StateStore::new();
        let mut bindings = BindingTable::new();
        let mut lists = VirtualLists::new();
        let mut text_edits = TextEdits::new();
        let mut projectors = SemanticProjector::new();
        let (id, handle) = {
            let mut cx = BuildCx::with_reactive(
                &mut store,
                &mut states,
                &mut bindings,
                &mut lists,
                &mut text_edits,
                &mut projectors,
            );
            let handle = qr_code("one").label("Invite").build(&mut cx);
            (cx.root().unwrap(), handle)
        };
        let semantics = store.semantics(id).unwrap();
        assert_eq!(semantics.role, Role::Image);
        assert_eq!(semantics.label.as_deref(), Some("Invite"));
        assert_eq!(semantics.value.as_deref(), Some("one"));
        let first = store.drawing(id).unwrap().extent();
        assert_eq!(first, Vec2::new(29.0, 29.0), "version 1 and its quiet zone");
        assert_eq!(handle.text(&states).as_deref(), Some("one"));

        let mut show = |text: &str, store: &mut NodeStore, states: &mut StateStore| {
            let key = KeyEvent {
                key: Key::Space,
                logical: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::default(),
            };
            {
                let mut ev = EventCx::__new_key(states, &bindings, &key);
                handle.set_text(&mut ev, text);
            }
            let mut ids = Vec::new();
            states.take_pending(&mut ids);
            run_structure_hooks(
                store,
                states,
                &mut bindings,
                &mut EffectStore::new(),
                &mut lists,
                &ids,
            );
        };
        let long = "x".repeat(200);
        show(&long, &mut store, &mut states);
        assert!(
            store.drawing(id).unwrap().extent().x > first.x,
            "a larger version"
        );
        assert_eq!(
            store.semantics(id).unwrap().value.as_deref(),
            Some(long.as_str())
        );
        show(&"y".repeat(5000), &mut store, &mut states);
        assert_eq!(
            store.drawing(id).unwrap().extent(),
            Vec2::new(1.0, 1.0),
            "too long: the light square"
        );
    }
}
