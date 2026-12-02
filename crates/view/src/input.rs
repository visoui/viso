//! The inputs a view mounted from Rust is given: `view!("shell.vs", nav:
//! router)`. Each value converts through [`ViewInput`]: a scalar into a cell
//! holding it, a string or wide number into a cell that never moves, and a
//! [`RouterView`] into the `Navigator<R>` the view drives, its slot tracked
//! through the navigator's own revision cell — as is a [`Navigator`] of a
//! router view the view is a page of.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_behavior::Value;
use viso_behavior::native::{NativeData, NativeValue, Obj};
use viso_behavior::nav::{Navigation, NavigatorRef, RouteStack};
use viso_ui::{
    BackRequest, BuildCx, Component, EventCx, Navigator, NodeId, NodeStore, RouteEdit, RouterView,
    SharedRoutes, StateId, StateValue, structure::StructureCx,
};

/// The `.vs` types of a root input, as the Rust types a [`ViewInput`] names:
/// a value given for an input of another type does not type-check.
pub mod input_kind {
    /// `Bool`.
    pub enum Bool {}
    /// `I32`.
    pub enum I32 {}
    /// `F32`.
    pub enum F32 {}
    /// `I64`.
    pub enum I64 {}
    /// `F64`.
    pub enum F64 {}
    /// `String`.
    pub enum String {}
    /// `Navigator<R>`, whatever `R`.
    pub enum Navigator {}
}

const fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// A root input, as the view takes it: the cell its readers depend on and the
/// value its instance holds.
pub struct MountedInput {
    pub(crate) cell: StateId,
    pub(crate) value: Value,
    pub(crate) navigator: Option<Rc<dyn HostRoutes>>,
}

impl MountedInput {
    /// The cell its readers depend on.
    #[doc(hidden)]
    pub fn __cell(&self) -> StateId {
        self.cell
    }
}

/// A Rust value a view takes as a root input of the `.vs` type
/// [`Kind`](Self::Kind) names.
pub trait ViewInput {
    /// The input type it is, a marker of [`input_kind`].
    type Kind;

    /// For a `Navigator<R>`, the native path of `R`.
    const ROUTE: &'static str = "";

    /// Allocates what the view reads it through.
    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput;
}

/// A cell holding `value`, which the view reads directly.
fn held(cx: &mut BuildCx<'_>, value: StateValue, vm: Value) -> MountedInput {
    MountedInput {
        cell: cx.__macro_state(value, None),
        value: vm,
        navigator: None,
    }
}

impl ViewInput for bool {
    type Kind = input_kind::Bool;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Bool(self), Value::bool(self))
    }
}

impl ViewInput for i32 {
    type Kind = input_kind::I32;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Int(self), Value::Int(self.into()))
    }
}

impl ViewInput for f32 {
    type Kind = input_kind::F32;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Float(self), Value::Float(self.into()))
    }
}

impl ViewInput for i64 {
    type Kind = input_kind::I64;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Int(0), Value::Int(self))
    }
}

impl ViewInput for f64 {
    type Kind = input_kind::F64;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Int(0), Value::Float(self))
    }
}

impl ViewInput for String {
    type Kind = input_kind::String;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Int(0), Value::str(&self))
    }
}

impl ViewInput for &str {
    type Kind = input_kind::String;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        held(cx, StateValue::Int(0), Value::str(self))
    }
}

/// The router view becomes the view's `Navigator<R>`; a `RouterView` node of
/// the view places it.
impl<R: NativeData + Clone + PartialEq + 'static> ViewInput for RouterView<R> {
    type Kind = input_kind::Navigator;
    const ROUTE: &'static str = R::PATH;

    fn mount(mut self, cx: &mut BuildCx<'_>) -> MountedInput {
        let shared = self
            .share(cx)
            .expect("a view with behavior builds with states");
        let back: Rc<RefCell<Option<BackSink>>> = Rc::default();
        let asks = Rc::clone(&back);
        let view = self.on_back_requested(move |ev, request| {
            if let Some(sink) = asks.borrow_mut().as_mut() {
                sink(ev, request);
            }
        });
        let routes = Rc::new(Routes {
            shared,
            changed: Cell::new(false),
            outlet: Some(view),
            back,
            placed: Cell::new(None),
        });
        MountedInput {
            cell: routes.shared.revision(),
            value: Obj::new(NavigatorRef(routes.clone())).into_value(),
            navigator: Some(routes),
        }
    }
}

/// A navigator a router view above the view drives becomes the view's
/// `Navigator<R>`: a page the router shows navigates the router it is on.
/// The view places no router view of its own.
///
/// # Panics
///
/// Mounted where `self`'s router view has not built, or with a `cx` without
/// states.
impl<R: NativeData + Clone + PartialEq + 'static> ViewInput for Navigator<R> {
    type Kind = input_kind::Navigator;
    const ROUTE: &'static str = R::PATH;

    fn mount(self, cx: &mut BuildCx<'_>) -> MountedInput {
        let shared = self
            .share(cx)
            .expect("a view takes a navigator under its router view");
        let routes = Rc::new(Routes {
            shared,
            changed: Cell::new(false),
            outlet: None,
            back: Rc::default(),
            placed: Cell::new(None),
        });
        MountedInput {
            cell: routes.shared.revision(),
            value: Obj::new(NavigatorRef(routes.clone())).into_value(),
            navigator: Some(routes),
        }
    }
}

/// Mounts `value` as a root input of the `.vs` type `K` names; a value of
/// another type does not type-check.
#[doc(hidden)]
pub fn __mount_input<K, T: ViewInput<Kind = K>>(cx: &mut BuildCx<'_>, value: T) -> MountedInput {
    value.mount(cx)
}

/// Mounts `value` as a root input a page pushes new values of
/// ([`ViewHost::push_input`](crate::ViewHost::push_input)): whatever its
/// type, its readers depend on a revision cell each push raises.
#[doc(hidden)]
pub fn __pushed_input(cx: &mut BuildCx<'_>, value: Value) -> MountedInput {
    held(cx, StateValue::Int(0), value)
}

/// The route type of a `Navigator<R>` input of `view!`.
#[doc(hidden)]
pub trait __Route {
    /// The native path of `R`.
    const PATH: &'static str;
}

/// Mounts `value` as a root `Navigator<R>` input, `E` naming `R`; a router
/// view over routes of another type does not build.
#[doc(hidden)]
pub fn __mount_navigator<E: __Route, T: ViewInput<Kind = input_kind::Navigator>>(
    cx: &mut BuildCx<'_>,
    value: T,
) -> MountedInput {
    const {
        assert!(
            same(T::ROUTE.as_bytes(), E::PATH.as_bytes()),
            "a navigator input of the view is given a router view over routes of another type"
        );
    }
    value.mount(cx)
}

/// What a `RouterView` node asks before a system back action pops.
pub(crate) type BackSink = Box<dyn FnMut(&mut EventCx<'_>, &mut BackRequest)>;

/// A navigator input as the view's host sees it.
pub(crate) trait HostRoutes {
    /// Whether a navigation changed the stack since the last call.
    fn take_changed(&self) -> bool;

    /// Whether `value` is a handle to this navigator.
    fn is(&self, value: &Value) -> bool;

    /// Shows the router view under `parent`, asking `on_back` before a back
    /// action pops: the one it built before, taken from where a rebuild of
    /// the view lifted it, or built again once that one is gone; whether
    /// there was one to show, which there is not while it shows elsewhere.
    fn place(&self, cx: &mut StructureCx<'_>, parent: NodeId, on_back: BackSink) -> bool;

    /// The root of the router view it shows, while it stands.
    fn placed(&self, store: &NodeStore) -> Option<NodeId>;
}

/// A router view a view drives: its back stack, and the view a `RouterView`
/// node places.
struct Routes<R> {
    shared: SharedRoutes<R>,
    changed: Cell<bool>,
    outlet: Option<RouterView<R>>,
    /// What a system back action asks first: the sink of the node showing
    /// the router view now.
    back: Rc<RefCell<Option<BackSink>>>,
    /// The root of the router view built last.
    placed: Cell<Option<NodeId>>,
}

impl<R: NativeValue + Clone + PartialEq + 'static> RouteStack for Routes<R> {
    fn current(&self) -> Option<Value> {
        self.shared.current().map(NativeValue::into_value)
    }

    fn depth(&self) -> usize {
        self.shared.depth()
    }

    fn navigate(&self, navigation: Navigation) -> bool {
        let route = |value: &Value| R::from_value(value);
        let edit = match &navigation {
            Navigation::Push(value) => route(value).map(RouteEdit::Push),
            Navigation::Replace(value) => route(value).map(RouteEdit::Replace),
            Navigation::Pop => Some(RouteEdit::Pop),
            Navigation::Reset(value) => route(value).map(RouteEdit::Reset),
        };
        let changed = edit.is_some_and(|edit| self.shared.edit(edit));
        if changed {
            self.changed.set(true);
        }
        changed
    }
}

impl<R: NativeValue + Clone + PartialEq + 'static> HostRoutes for Routes<R> {
    fn take_changed(&self) -> bool {
        self.changed.replace(false)
    }

    fn is(&self, value: &Value) -> bool {
        let Value::Handle(handle) = value else {
            return false;
        };
        handle
            .get::<NavigatorRef>()
            .is_some_and(|nav| std::ptr::addr_eq(Rc::as_ptr(&nav.0), self as *const Self))
    }

    fn place(&self, cx: &mut StructureCx<'_>, parent: NodeId, on_back: BackSink) -> bool {
        if let Some(root) = self.placed(cx.store) {
            match cx.store.parent(root) {
                Some(at) if at == parent => {}
                Some(_) => return false,
                None => {
                    cx.store.arena_insert_before(parent, root, None);
                }
            }
            *self.back.borrow_mut() = Some(on_back);
            return true;
        }
        let Some(view) = &self.outlet else {
            return false;
        };
        *self.back.borrow_mut() = Some(on_back);
        let mut build =
            BuildCx::with_parent(cx.store, cx.states, cx.bindings, parent).with_lists(cx.lists);
        Component::build(view, &mut build);
        self.placed.set(cx.store.arena().last_child(parent));
        true
    }

    fn placed(&self, store: &NodeStore) -> Option<NodeId> {
        self.placed
            .get()
            .filter(|&root| store.arena().is_live(root))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use viso_ui::structure::StructureCx;
    use viso_ui::{
        BindingTable, BuildCx, EffectStore, FlexStyle, LeafStyle, NodeId, NodeStore,
        SemanticProjector, StateStore, TextEdits, VirtualLists, router_view,
    };

    use super::{HostRoutes, Routes};

    struct Stores {
        store: NodeStore,
        states: StateStore,
        bindings: BindingTable,
        effects: EffectStore,
        lists: VirtualLists,
    }

    impl Stores {
        fn structure(&mut self) -> StructureCx<'_> {
            StructureCx {
                store: &mut self.store,
                states: &mut self.states,
                bindings: &mut self.bindings,
                effects: &mut self.effects,
                lists: &mut self.lists,
            }
        }

        fn free(&mut self, node: NodeId) {
            self.store
                .free_tree(node, &mut self.effects, &mut Vec::new());
        }
    }

    #[test]
    fn a_router_view_lifted_out_of_a_freed_node_shows_in_the_node_replacing_it() {
        let mut s = Stores {
            store: NodeStore::new(),
            states: StateStore::new(),
            bindings: BindingTable::new(),
            effects: EffectStore::new(),
            lists: VirtualLists::new(),
        };
        let builds = Rc::new(Cell::new(0));
        let counted = Rc::clone(&builds);
        let mut view = router_view(0_i64, move |cx, _| {
            counted.set(counted.get() + 1);
            cx.leaf(LeafStyle::default());
        });
        let mut slots = [None; 3];
        let shared = {
            let mut text_edits = TextEdits::new();
            let mut projectors = SemanticProjector::new();
            let mut cx = BuildCx::with_reactive(
                &mut s.store,
                &mut s.states,
                &mut s.bindings,
                &mut s.lists,
                &mut text_edits,
                &mut projectors,
            );
            cx.flex(FlexStyle::default(), |cx| {
                for slot in &mut slots {
                    *slot = Some(cx.leaf(LeafStyle::default()).id());
                }
            });
            view.share(&mut cx).expect("a reactive build")
        };
        let [a, b, c] = slots.map(|slot| slot.expect("built"));
        let routes = Routes {
            shared,
            changed: Cell::new(false),
            outlet: Some(view),
            back: Rc::new(RefCell::new(None)),
            placed: Cell::new(None),
        };
        let place =
            |s: &mut Stores, at: NodeId| routes.place(&mut s.structure(), at, Box::new(|_, _| {}));

        assert!(place(&mut s, a));
        let root = routes.placed(&s.store).expect("placed");
        assert_eq!(s.store.parent(root), Some(a));
        assert_eq!(builds.get(), 1);
        assert!(place(&mut s, a), "placing it where it shows keeps it");
        assert!(!place(&mut s, b), "it shows in one node at a time");

        // Lifted out before its node is freed, the node replacing it takes
        // the same router view, its page kept.
        assert!(s.store.arena_detach(root));
        s.free(a);
        assert!(place(&mut s, b));
        assert_eq!(routes.placed(&s.store), Some(root));
        assert_eq!(s.store.parent(root), Some(b));
        assert_eq!(builds.get(), 1, "no page built again");

        // Freed with its node, it is built again where it is placed next.
        s.free(b);
        assert!(place(&mut s, c));
        let rebuilt = routes.placed(&s.store).expect("built again");
        assert_ne!(rebuilt, root);
        assert_eq!(s.store.parent(rebuilt), Some(c));
        assert_eq!(builds.get(), 2);
    }
}
