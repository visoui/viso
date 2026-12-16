//! What the Rust side keeps across launches: a [`State`](crate::State)
//! persisted under a key ([`BuildCx::persisted`]), a
//! [`RouterView`](crate::RouterView)'s back stack
//! ([`RouterView::persist`](crate::RouterView::persist)) and a viewport's
//! scroll offset ([`BuildCx::persist_scroll`]).
//!
//! They live in the store the app installs ([`__install`]), the one its
//! views' `@persist` states live in; without one each starts from its
//! initial value and nothing is stored. A cell or an offset is stored a
//! second after the first change since it was last stored, and at a
//! suspend — the app going to the background, the window closing, the loop
//! ending — which makes the writes durable. A back stack is stored as it
//! changes. A stored value that does not read back as the kind the state
//! holds now, a key whose type changed, is left, and the state starts from
//! its initial value.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use viso_ende::{Decode, Decoder, Encode, Encoder};
use viso_runtime::Instant;

use crate::component::{BuildCx, NodeStore};
use crate::layout::Vec2;
use crate::node::NodeId;
use crate::state::{StateId, StateStore, StateValue};
use crate::typed_state::CellValue;

/// How long after the first change since the last store a window's
/// persisted cells and offsets are stored.
const STORE_DELAY: Duration = Duration::from_secs(1);

/// The version every blob here starts with.
const VERSION: u8 = 1;

/// Where the Rust side's persisted state lives: blobs by key.
#[doc(hidden)]
pub trait PersistBlobs {
    /// The blob stored under `key`; `None` when there is none, or when the
    /// store could not be read, which it reports.
    fn load(&mut self, key: &str) -> Option<Vec<u8>>;

    /// Stores `blob` under `key`, replacing what was there, without
    /// blocking on IO.
    fn store(&mut self, key: &str, blob: Vec<u8>);

    /// Blocks until every blob stored so far is durable, reporting a write
    /// that failed.
    fn flush(&mut self);
}

thread_local! {
    static BLOBS: RefCell<Option<Box<dyn PersistBlobs>>> = const { RefCell::new(None) };
}

/// Installs `blobs` as where the Rust side of this thread persists, in
/// place of what was installed before; `None` persists nothing.
#[doc(hidden)]
pub fn __install(blobs: Option<Box<dyn PersistBlobs>>) {
    BLOBS.with(|installed| *installed.borrow_mut() = blobs);
}

fn with_blobs<T>(f: impl FnOnce(&mut (dyn PersistBlobs + 'static)) -> T) -> Option<T> {
    BLOBS.with(|installed| {
        let mut installed = installed.borrow_mut();
        Some(f(installed.as_deref_mut()?))
    })
}

/// The blob stored under `key`.
pub(crate) fn load(key: &str) -> Option<Vec<u8>> {
    with_blobs(|blobs| blobs.load(key)).flatten()
}

/// Stores `blob` under `key`, when a store is installed.
pub(crate) fn store_blob(key: &str, blob: Vec<u8>) {
    with_blobs(|blobs| blobs.store(key, blob));
}

/// A cell's value as stored: its value, or the text of a text cell.
fn encode_cell(value: &CellValue) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.write_u8(VERSION);
    match value {
        CellValue::Scalar(value) => {
            enc.write_u8(0);
            value.encode(&mut enc);
        }
        CellValue::Text(text) => {
            enc.write_u8(1);
            enc.write_str(text);
        }
    }
    enc.into_bytes()
}

fn decode_cell(blob: &[u8]) -> Option<CellValue> {
    let mut dec = Decoder::new(blob);
    if dec.read_u8().ok()? != VERSION {
        return None;
    }
    let value = match dec.read_u8().ok()? {
        0 => CellValue::Scalar(StateValue::decode(&mut dec).ok()?),
        1 => CellValue::Text(Rc::from(dec.read_str().ok()?)),
        _ => return None,
    };
    dec.finish().ok()?;
    Some(value)
}

fn encode_offset(offset: Vec2) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.write_u8(VERSION);
    enc.write_f32(offset.x);
    enc.write_f32(offset.y);
    enc.into_bytes()
}

fn decode_offset(blob: &[u8]) -> Option<Vec2> {
    let mut dec = Decoder::new(blob);
    if dec.read_u8().ok()? != VERSION {
        return None;
    }
    let offset = Vec2::new(dec.read_f32().ok()?, dec.read_f32().ok()?);
    dec.finish().ok()?;
    (offset.x.is_finite() && offset.y.is_finite()).then_some(offset)
}

/// A back stack as stored: each route's text, the root first.
pub(crate) fn encode_routes<R: std::fmt::Display>(routes: &[R]) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.write_u8(VERSION);
    enc.write_varint(routes.len() as u64);
    for route in routes {
        enc.write_str(&route.to_string());
    }
    enc.into_bytes()
}

/// The routes of a stored back stack, up to the first that no longer
/// parses; `None` when not even the root does.
pub(crate) fn decode_routes<R: std::str::FromStr>(blob: &[u8]) -> Option<Vec<R>> {
    let mut dec = Decoder::new(blob);
    if dec.read_u8().ok()? != VERSION {
        return None;
    }
    let count = dec.read_count(blob.len()).ok()?;
    let mut routes = Vec::with_capacity(count);
    for _ in 0..count {
        let Ok(route) = dec.read_str().ok()?.parse() else {
            break;
        };
        routes.push(route);
    }
    (!routes.is_empty()).then_some(routes)
}

/// The key a state persisted under `key` is stored at.
fn cell_key(key: &str) -> String {
    format!("state/{key}")
}

/// The key a viewport's offset persisted under `key` is stored at.
fn scroll_key(key: &str) -> String {
    format!("scroll/{key}")
}

/// The key a back stack persisted under `name` is stored at.
pub(crate) fn route_key(name: &str) -> String {
    format!("route/{name}")
}

/// What a window persists of its Rust side. Cold: absent from a store that
/// persists nothing.
#[derive(Default)]
pub(crate) struct Persisted {
    cells: Vec<KeptCell>,
    scrolls: Vec<KeptScroll>,
    /// When what changed is stored; `None` while nothing waits.
    due: Option<Instant>,
}

/// A cell persisted under a key.
struct KeptCell {
    id: StateId,
    key: String,
    /// The cell's value when it was last stored or loaded; a text cell's is
    /// its revision.
    stored: StateValue,
}

/// A viewport whose offset is persisted under a key.
struct KeptScroll {
    node: NodeId,
    key: String,
    /// The offset last stored or loaded.
    stored: Vec2,
}

/// Whether two values read the same: a NaN is the NaN it was.
fn same(a: StateValue, b: StateValue) -> bool {
    match (a, b) {
        (StateValue::Float(x), StateValue::Float(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => a == b,
    }
}

impl Persisted {
    /// Whether a cell or an offset changed since it was stored.
    fn changed(&self, store: &NodeStore, states: &StateStore) -> bool {
        self.cells.iter().any(|cell| {
            states
                .get(cell.id)
                .is_some_and(|now| !same(now, cell.stored))
        }) || self.scrolls.iter().any(|kept| {
            store.arena().is_live(kept.node)
                && !store.scroll_waits(kept.node)
                && store.scroll(kept.node) != kept.stored
        })
    }

    /// Stores each cell and offset that changed since it was stored, and
    /// forgets those gone with their nodes or cells.
    fn store_changed(&mut self, store: &NodeStore, states: &StateStore) {
        self.cells.retain(|cell| states.is_live(cell.id));
        self.scrolls.retain(|kept| store.arena().is_live(kept.node));
        for cell in &mut self.cells {
            let Some(now) = states.get(cell.id) else {
                continue;
            };
            if same(now, cell.stored) {
                continue;
            }
            cell.stored = now;
            let value = match states.text(cell.id) {
                Some(text) => CellValue::Text(text),
                None => CellValue::Scalar(now),
            };
            store_blob(&cell_key(&cell.key), encode_cell(&value));
        }
        for kept in &mut self.scrolls {
            if store.scroll_waits(kept.node) {
                continue;
            }
            let now = store.scroll(kept.node);
            if now != kept.stored {
                kept.stored = now;
                store_blob(&scroll_key(&kept.key), encode_offset(now));
            }
        }
    }
}

impl NodeStore {
    /// What the store persists of its Rust side, made on first use.
    fn persisted_mut(&mut self) -> &mut Persisted {
        self.persisted_slot().get_or_insert_with(Box::default)
    }

    /// Stores what changed of the persisted cells and offsets once it waited
    /// a second, and answers when what waits is due; `None` when
    /// nothing does. The driver calls it after each frame, and when a due
    /// time it answered passes.
    #[doc(hidden)]
    pub fn __store_persisted_due(&mut self, states: &StateStore, now: Instant) -> Option<Instant> {
        let mut kept = self.persisted_slot().take()?;
        match kept.due {
            Some(due) if due <= now => {
                kept.store_changed(self, states);
                kept.due = None;
            }
            Some(_) => {}
            None if kept.changed(self, states) => kept.due = Some(now + STORE_DELAY),
            None => {}
        }
        let due = kept.due;
        *self.persisted_slot() = Some(kept);
        due
    }

    /// Stores every change of the persisted cells and offsets now and makes
    /// the store durable: at a suspend, and before a warm restart.
    #[doc(hidden)]
    pub fn __store_persisted(&mut self, states: &StateStore) {
        let Some(mut kept) = self.persisted_slot().take() else {
            return;
        };
        kept.store_changed(self, states);
        kept.due = None;
        *self.persisted_slot() = Some(kept);
        with_blobs(|blobs| blobs.flush());
    }

    /// Notes that the store persists something stored as it changes (a back
    /// stack), so a suspend makes its writes durable.
    pub(crate) fn note_persisting(&mut self) {
        self.persisted_mut();
    }
}

impl BuildCx<'_> {
    /// A typed state cell persisted under `key`: it starts from the value
    /// stored under `key` when one of its kind is, else from `initial`, and
    /// is stored a second after it changes and when the app goes to the
    /// background, its window closes or the loop ends, so the next launch
    /// starts from it. A key names one state: two cells under one key store
    /// over each other. Otherwise as [`BuildCx::state_of`], warm-restart
    /// carry included. With no store installed, as `state_of` alone.
    ///
    /// ```
    /// use viso_ui::{BuildCx, NodeStore, State, StateStore};
    ///
    /// let mut store = NodeStore::new();
    /// let mut states = StateStore::new();
    /// let dark: State<bool> = BuildCx::new(&mut store)
    ///     .with_states(&mut states)
    ///     .persisted("settings.dark", false);
    /// assert_eq!(dark.get(&mut states), Some(false));
    /// ```
    #[cfg_attr(feature = "hot-reload", track_caller)]
    pub fn persisted<T: crate::StateKind>(&mut self, key: &str, initial: T) -> crate::State<T> {
        let initial = initial.__into_cell();
        let value = load(&cell_key(key))
            .and_then(|blob| decode_cell(&blob))
            .filter(|stored| same_kind(stored, &initial))
            .unwrap_or(initial);
        // A text cell's value is its revision, which starts at 0.
        let stored = match value {
            CellValue::Scalar(value) => value,
            CellValue::Text(_) => StateValue::Int(0),
        };
        let id = self.alloc_cell(value);
        self.store.persisted_mut().cells.push(KeptCell {
            id,
            key: key.to_owned(),
            stored,
        });
        crate::State::from_id(id)
    }

    /// Persists the scroll offset of `viewport` under `key`: the viewport
    /// opens at the offset stored under `key`, once its first layout has
    /// measured what it holds, and its offset is stored a second after it
    /// moves and at a suspend, as a [`persisted`](Self::persisted) cell is.
    pub fn persist_scroll(&mut self, viewport: crate::Handle, key: &str) {
        let node = viewport.id();
        let offset = load(&scroll_key(key)).and_then(|blob| decode_offset(&blob));
        if let Some(offset) = offset {
            self.store.restore_scroll(node, offset);
        }
        self.store.persisted_mut().scrolls.push(KeptScroll {
            node,
            key: key.to_owned(),
            stored: offset.unwrap_or(Vec2::ZERO),
        });
    }
}

/// Whether `a` and `b` are values of one kind.
fn same_kind(a: &CellValue, b: &CellValue) -> bool {
    match (a, b) {
        (CellValue::Scalar(a), CellValue::Scalar(b)) => {
            std::mem::discriminant(a) == std::mem::discriminant(b)
        }
        (CellValue::Text(_), CellValue::Text(_)) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// Blobs in memory, shared with the test.
    #[derive(Clone, Default)]
    struct Memory {
        blobs: Rc<RefCell<BTreeMap<String, Vec<u8>>>>,
        flushes: Rc<RefCell<u32>>,
    }

    impl PersistBlobs for Memory {
        fn load(&mut self, key: &str) -> Option<Vec<u8>> {
            self.blobs.borrow().get(key).cloned()
        }

        fn store(&mut self, key: &str, blob: Vec<u8>) {
            self.blobs.borrow_mut().insert(key.to_owned(), blob);
        }

        fn flush(&mut self) {
            *self.flushes.borrow_mut() += 1;
        }
    }

    fn installed() -> Memory {
        let memory = Memory::default();
        __install(Some(Box::new(memory.clone())));
        memory
    }

    #[test]
    fn a_value_reads_back_as_it_was_stored() {
        for value in [
            CellValue::Scalar(StateValue::Int(-7)),
            CellValue::Scalar(StateValue::Float(0.25)),
            CellValue::Scalar(StateValue::Bool(true)),
            CellValue::Scalar(StateValue::Color(0.1, 0.2, 0.3, 1.0)),
            CellValue::Text(Rc::from("héllo")),
        ] {
            assert_eq!(decode_cell(&encode_cell(&value)), Some(value));
        }
        assert_eq!(
            decode_offset(&encode_offset(Vec2::new(3.0, 40.5))),
            Some(Vec2::new(3.0, 40.5))
        );
        assert_eq!(decode_cell(&[9, 0]), None, "another version");
    }

    #[test]
    fn a_stack_reads_back_up_to_a_route_that_no_longer_parses() {
        let blob = encode_routes(&["1", "2", "x", "4"]);
        assert_eq!(decode_routes::<u32>(&blob), Some(vec![1, 2]));
        assert_eq!(decode_routes::<u32>(&encode_routes(&["x"])), None);
    }

    #[test]
    fn a_persisted_cell_starts_from_what_was_stored_and_is_stored_a_second_on() {
        let memory = installed();
        let t0 = Instant::now();
        let (mut store, mut states) = (NodeStore::new(), StateStore::new());
        let count = BuildCx::new(&mut store)
            .with_states(&mut states)
            .persisted("count", 1);
        assert_eq!(count.get(&mut states), Some(1));
        assert_eq!(store.__store_persisted_due(&states, t0), None, "unchanged");

        count.set(&mut states, 5);
        let due = store.__store_persisted_due(&states, t0);
        assert_eq!(due, Some(t0 + STORE_DELAY));
        count.set(&mut states, 6);
        assert_eq!(
            store.__store_persisted_due(&states, t0 + Duration::from_millis(500)),
            due,
            "a later write waits with the first"
        );
        assert!(memory.blobs.borrow().is_empty());
        assert_eq!(store.__store_persisted_due(&states, t0 + STORE_DELAY), None);
        assert_eq!(memory.blobs.borrow().len(), 1);

        // A new launch starts from it; another kind under the key does not.
        let (mut store, mut states) = (NodeStore::new(), StateStore::new());
        let mut cx = BuildCx::new(&mut store).with_states(&mut states);
        let count = cx.persisted("count", 0);
        let retyped = cx.persisted("count", false);
        assert_eq!(count.get(&mut states), Some(6));
        assert_eq!(retyped.get(&mut states), Some(false));
        __install(None);
    }

    #[test]
    fn a_suspend_stores_what_waits_and_makes_it_durable() {
        let memory = installed();
        let (mut store, mut states) = (NodeStore::new(), StateStore::new());
        let name = BuildCx::new(&mut store)
            .with_states(&mut states)
            .persisted("name", String::from("a"));
        name.set(&mut states, String::from("b"));
        store.suspend(&states);
        assert_eq!(*memory.flushes.borrow(), 1);

        let (mut store, mut states) = (NodeStore::new(), StateStore::new());
        let name = BuildCx::new(&mut store)
            .with_states(&mut states)
            .persisted("name", String::new());
        assert_eq!(name.get(&mut states).as_deref(), Some("b"));
        __install(None);
    }

    #[test]
    fn without_a_store_a_persisted_cell_is_a_cell() {
        __install(None);
        let (mut store, mut states) = (NodeStore::new(), StateStore::new());
        let on = BuildCx::new(&mut store)
            .with_states(&mut states)
            .persisted("on", true);
        on.set(&mut states, false);
        store.suspend(&states);
        assert_eq!(on.get(&mut states), Some(false));
    }
}
