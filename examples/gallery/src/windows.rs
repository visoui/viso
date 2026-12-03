//! Mini programs in windows of their own: a button opens each in a phone-sized
//! window, whose capsule closes it or opens another; one more button closes
//! them all.

use std::cell::RefCell;

use viso::native::{RustWidget, Value, WidgetEvents};
use viso::prelude::*;
use viso::ui::{DispatchPhase, Handle, Key, Length, NodeId, StructureCx};
use viso::widgets::button;

/// The programs, by the number `mini.vs` shows each under.
const PROGRAMS: [&str; 3] = ["Weather", "Tally", "Notes"];

thread_local! {
    /// The mini program windows opened, closed ones included until the next
    /// close-all.
    static OPEN: RefCell<Vec<WindowHandle>> = const { RefCell::new(Vec::new()) };
}

/// Opens mini program `program` in a window of its own.
fn open(ev: &mut EventCx<'_>, program: usize) {
    let own: std::rc::Rc<RefCell<Option<WindowHandle>>> = Default::default();
    let closer = own.clone();
    let handle = viso::window(WindowConfig {
        title: PROGRAMS[program].to_owned(),
        size: (360.0, 640.0),
        persist: None,
        ..WindowConfig::default()
    })
    .content(move |cx| {
        let view = viso::view!("mini.vs", program: program as i64)(cx);
        on_press(cx, view.nodes.close.any(), move |ev| {
            if let Some(window) = closer.borrow().as_ref() {
                window.close(ev);
            }
        });
        on_press(cx, view.nodes.more.any(), move |ev| {
            open(ev, (program + 1) % PROGRAMS.len());
        });
        Some(view.id())
    })
    .open(ev);
    *own.borrow_mut() = Some(handle.clone());
    OPEN.with(|o| o.borrow_mut().push(handle));
}

/// Runs `act` when `node` is clicked or, focused, takes Enter or Space.
fn on_press(cx: &mut BuildCx<'_>, node: Handle, act: impl Fn(&mut EventCx<'_>) + Clone + 'static) {
    let on_click = act.clone();
    cx.on_pointer(node, move |ev| {
        if ev.phase() != DispatchPhase::Capture && ev.clicked() {
            on_click(ev);
        }
    });
    cx.on_key(node, move |ev| {
        if let Some(key) = ev.key()
            && key.pressed
            && !key.repeat
            && matches!(key.key, Key::Enter | Key::Space)
        {
            act(ev);
            ev.stop_propagation();
        }
    });
}

/// A button for each mini program, and one closing every window they opened.
#[derive(Default)]
pub struct MiniPrograms;

impl RustWidget for MiniPrograms {
    fn build(&mut self, cx: &mut BuildCx<'_>, _node: NodeId, _events: &WidgetEvents) {
        cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: 10.0,
                align: Align::Center,
                size: Sizing {
                    width: Length::Fill { weight: 1.0 },
                    height: Length::Fit,
                },
                ..FlexStyle::default()
            },
            |cx| {
                for (program, name) in PROGRAMS.iter().enumerate() {
                    button(format!("Open {name}"))
                        .on_click(move |ev: &mut EventCx<'_>| open(ev, program))
                        .build(cx);
                }
                button("Close them all")
                    .on_click(|ev: &mut EventCx<'_>| {
                        for window in OPEN.with(|o| std::mem::take(&mut *o.borrow_mut())) {
                            window.close(ev);
                        }
                    })
                    .build(cx);
            },
        );
    }

    fn set(&mut self, _cx: &mut StructureCx<'_>, _property: usize, _value: &Value) {}
}
