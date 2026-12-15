//! Runtime values.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::borrow::Borrow;
use core::cell::Cell;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::mem::{align_of, size_of};
use core::ops::Deref;
use core::ptr::NonNull;

use crate::native::NativeHandle;

/// A runtime value: 16 bytes, cheap to clone (heap values are shared and
/// copied on write).
///
/// Each source type has one representation:
///
/// | Source type                                   | Value                  |
/// |-----------------------------------------------|------------------------|
/// | integers (64-bit pattern, signed ones sign-extended) | `Int`           |
/// | `Bool` (`0`/`1`), `Char` (scalar value), `Color` (RGBA8) | `Int`       |
/// | `()` (`0`), a unit enum variant (its tag)     | `Int`                  |
/// | floats, single-unit lengths, `Duration`, `Angle`, `Frequency` | `Float` |
/// | `MixedLength`: its `dp`, `px`, `sp`, `em` and `%` terms | `Agg` of five `Float`s |
/// | `String`                                      | `Str`                  |
/// | `List<T>`                                     | `List`                 |
/// | record, tuple, range, payload enum variant    | `Agg`                  |
/// | closure                                       | `Closure`              |
/// | native handle                                 | `Handle`               |
/// | `None` / `Some(x)`                            | `Nil` / `x`            |
/// | `Some(x)`, `x` itself an `Option`             | `Agg` of tag 1 holding `x` |
#[derive(Clone, Default)]
pub enum Value {
    /// `None`.
    #[default]
    Nil,
    /// An integer-represented value.
    Int(i64),
    /// A float-represented value; an `F32` holds a value exactly representable
    /// as `f32`.
    Float(f64),
    /// A `String`.
    Str(Rc<Text>),
    /// A `List`.
    List(Rc<Vec<Value>>),
    /// An aggregate.
    Agg(Agg),
    /// A closure.
    Closure(Rc<Closure>),
    /// A native handle.
    Handle(Rc<NativeHandle>),
}

const _: () = assert!(core::mem::size_of::<Value>() == 16);

/// A record, tuple, range or payload enum variant, as an [`Agg`] holds it:
/// its tag and fields in one allocation sized to them.
#[repr(C)]
pub struct Aggregate {
    strong: Cell<usize>,
    /// The enum variant index; `0` for a record, tuple or range.
    pub tag: u32,
    len: u32,
    /// The fields, in declaration order.
    pub fields: [Value],
}

impl PartialEq for Aggregate {
    fn eq(&self, other: &Aggregate) -> bool {
        self.tag == other.tag && self.fields == other.fields
    }
}

impl fmt::Debug for Aggregate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Aggregate")
            .field("tag", &self.tag)
            .field("fields", &&self.fields)
            .finish()
    }
}

/// An aggregate allocation's alignment: the larger of a value's and the
/// header's.
const ALIGN: usize = if align_of::<Value>() > align_of::<Header>() {
    align_of::<Value>()
} else {
    align_of::<Header>()
};

/// Where an aggregate's fields start in its allocation: after the header,
/// aligned for a value, where `repr(C)` puts [`Aggregate::fields`].
const FIELDS_AT: usize = size_of::<Header>().next_multiple_of(align_of::<Value>());

/// What precedes an aggregate's fields in its allocation: [`Aggregate`]'s
/// sized part, laid out alike.
#[repr(C)]
struct Header {
    strong: Cell<usize>,
    tag: u32,
    len: u32,
}

/// A shared aggregate: a thin pointer to one allocation of its count, tag
/// and fields, 16 bytes and 16 a field, copied on write. A value of one or
/// two fields costs 32 or 48 bytes, of more than a few still one
/// allocation.
pub struct Agg(NonNull<Header>);

impl Agg {
    /// The aggregate of `tag` and `fields`.
    #[inline]
    pub fn new(tag: u32, fields: Fields) -> Agg {
        let fields = core::mem::ManuallyDrop::new(fields);
        let items: &[Value] = &fields;
        let agg = Agg::alloc(tag, items.len());
        // SAFETY: the fields move into the new allocation bit for bit: the
        // `Fields` they leave is forgotten, its inline rest is `Nil` (nothing
        // to drop) and a heap box is freed below without dropping them.
        unsafe {
            core::ptr::copy_nonoverlapping(items.as_ptr(), Agg::fields_ptr(agg.0), items.len());
            if let Repr::Heap(items) = &fields.0 {
                let items: *const [Value] = &**items;
                let n = items.len();
                if n != 0 {
                    alloc::alloc::dealloc(
                        items.cast::<Value>().cast_mut().cast::<u8>(),
                        core::alloc::Layout::array::<Value>(n).unwrap_unchecked(),
                    );
                }
            }
        }
        agg
    }

    /// The aggregate of `tag` and the fields `items` yields, as many as it
    /// says; `Nil` for any it does not yield.
    #[inline]
    pub fn of(tag: u32, mut items: impl ExactSizeIterator<Item = Value>) -> Agg {
        let len = items.len();
        let agg = core::mem::ManuallyDrop::new(Agg::alloc(tag, len));
        // Until every field is written, a panic of `items` drops the ones
        // written and frees the allocation.
        let mut partial = Partial {
            header: agg.0,
            written: 0,
            len,
        };
        // SAFETY: the allocation holds `len` fields, each written once.
        unsafe {
            let fields = Agg::fields_ptr(agg.0);
            while partial.written < len {
                fields
                    .add(partial.written)
                    .write(items.next().unwrap_or(Value::Nil));
                partial.written += 1;
            }
        }
        core::mem::forget(partial);
        core::mem::ManuallyDrop::into_inner(agg)
    }

    /// An allocation of `len` fields under a header of `tag`: the fields
    /// are left for the caller to write before anything reads or drops
    /// them.
    #[inline]
    fn alloc(tag: u32, len: usize) -> Agg {
        let len32 = u32::try_from(len).expect("an aggregate of at most u32::MAX fields");
        assert!(
            len <= (isize::MAX as usize - FIELDS_AT - ALIGN) / size_of::<Value>(),
            "an aggregate's size"
        );
        let layout = Agg::layout(len);
        // SAFETY: the layout is non-zero.
        let header = unsafe { alloc::alloc::alloc(layout) }.cast::<Header>();
        let Some(header) = NonNull::new(header) else {
            alloc::alloc::handle_alloc_error(layout)
        };
        // SAFETY: the allocation is aligned for the header.
        unsafe {
            header.as_ptr().write(Header {
                strong: Cell::new(1),
                tag,
                len: len32,
            });
        }
        Agg(header)
    }

    /// The layout of an aggregate of `len` fields: non-zero, as it holds
    /// the header.
    #[inline]
    fn layout(len: usize) -> core::alloc::Layout {
        // SAFETY: `alloc` checks `len`, so the size, rounded up to the
        // power-of-two alignment, is at most `isize::MAX`.
        unsafe {
            core::alloc::Layout::from_size_align_unchecked(
                (FIELDS_AT + size_of::<Value>() * len).next_multiple_of(ALIGN),
                ALIGN,
            )
        }
    }

    /// The first field of the allocation at `header`.
    ///
    /// # Safety
    ///
    /// `header` heads an allocation of [`layout`](Self::layout).
    unsafe fn fields_ptr(header: NonNull<Header>) -> *mut Value {
        // SAFETY: the fields follow the header, at `FIELDS_AT`.
        unsafe { header.as_ptr().cast::<u8>().add(FIELDS_AT).cast::<Value>() }
    }

    fn header(&self) -> &Header {
        // SAFETY: the pointer heads a live allocation while `self` counts.
        unsafe { self.0.as_ref() }
    }

    /// The aggregate, writable: copied first when another value shares it.
    pub fn make_mut(this: &mut Agg) -> &mut Aggregate {
        if this.header().strong.get() != 1 {
            *this = Agg::of(this.tag, this.fields.iter().cloned());
        }
        let len = this.header().len as usize;
        // SAFETY: `this` is the one count of the allocation, borrowed
        // mutably; the fat pointer spans its `len` fields.
        unsafe {
            &mut *(core::ptr::slice_from_raw_parts_mut(this.0.as_ptr().cast::<Value>(), len)
                as *mut Aggregate)
        }
    }

    /// The aggregate, writable when no other value shares it.
    pub fn get_mut(this: &mut Agg) -> Option<&mut Aggregate> {
        (!this.is_shared()).then(|| Agg::make_mut(this))
    }

    /// Whether another value shares it.
    pub fn is_shared(&self) -> bool {
        self.header().strong.get() > 1
    }

    /// Its allocation's address, for telling allocations apart.
    pub fn as_ptr(this: &Agg) -> *const () {
        this.0.as_ptr().cast()
    }

    /// Whether `a` and `b` are the same allocation.
    pub fn ptr_eq(a: &Agg, b: &Agg) -> bool {
        a.0 == b.0
    }
}

impl Deref for Agg {
    type Target = Aggregate;

    #[inline]
    fn deref(&self) -> &Aggregate {
        let len = self.header().len as usize;
        // SAFETY: the allocation is laid out as `Aggregate` is (`repr(C)`,
        // the header then `len` fields); the fat pointer carries `len`.
        unsafe {
            &*(core::ptr::slice_from_raw_parts(self.0.as_ptr().cast::<Value>(), len)
                as *const Aggregate)
        }
    }
}

impl Clone for Agg {
    #[inline]
    fn clone(&self) -> Agg {
        let strong = &self.header().strong;
        strong.set(strong.get().checked_add(1).expect("an aggregate's count"));
        Agg(self.0)
    }
}

/// An aggregate whose fields are being written: the first `written` of its
/// `len`.
struct Partial {
    header: NonNull<Header>,
    written: usize,
    len: usize,
}

impl Drop for Partial {
    #[cold]
    fn drop(&mut self) {
        // SAFETY: the allocation, of `len` fields, is no value's yet; its
        // first `written` fields are initialized and dropped once.
        unsafe {
            let fields = Agg::fields_ptr(self.header);
            core::ptr::drop_in_place(core::ptr::slice_from_raw_parts_mut(fields, self.written));
            alloc::alloc::dealloc(self.header.as_ptr().cast::<u8>(), Agg::layout(self.len));
        }
    }
}

impl Drop for Agg {
    #[inline]
    fn drop(&mut self) {
        let strong = &self.header().strong;
        let left = strong.get() - 1;
        strong.set(left);
        if left == 0 {
            // SAFETY: the last count.
            unsafe { Agg::drop_slow(self.0) }
        }
    }
}

impl Agg {
    /// Drops the fields of the allocation at `header` and frees it.
    ///
    /// # Safety
    ///
    /// `header` heads a live aggregate no value counts any more.
    #[inline(never)]
    unsafe fn drop_slow(header: NonNull<Header>) {
        // SAFETY: the caller's: the fields are dropped once and the
        // allocation freed with the layout it was made with.
        unsafe {
            let len = header.as_ref().len as usize;
            let fields = Agg::fields_ptr(header);
            core::ptr::drop_in_place(core::ptr::slice_from_raw_parts_mut(fields, len));
            alloc::alloc::dealloc(header.as_ptr().cast::<u8>(), Agg::layout(len));
        }
    }
}

impl PartialEq for Agg {
    fn eq(&self, other: &Agg) -> bool {
        Agg::ptr_eq(self, other) || **self == **other
    }
}

impl fmt::Debug for Agg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

/// The fields [`Fields`] holds inline; more spill to the heap.
pub const INLINE_FIELDS: usize = 4;

/// An aggregate's fields while they are gathered: up to [`INLINE_FIELDS`]
/// held inline, more on the heap; [`Agg::new`] moves them into the
/// aggregate's one allocation. Reads as a slice.
#[derive(Clone)]
pub struct Fields(Repr);

#[derive(Clone)]
enum Repr {
    /// The first `len` items; the rest are `Nil`.
    Inline(u8, [Value; INLINE_FIELDS]),
    Heap(Box<[Value]>),
}

impl Fields {
    /// No field.
    pub const fn new() -> Fields {
        Fields(Repr::Inline(0, [const { Value::Nil }; INLINE_FIELDS]))
    }

    /// Clones of `items`.
    pub fn from_slice(items: &[Value]) -> Fields {
        items.iter().cloned().collect()
    }

    /// The fields, as a vector.
    pub fn into_vec(self) -> Vec<Value> {
        match self.0 {
            Repr::Inline(len, items) => items.into_iter().take(usize::from(len)).collect(),
            Repr::Heap(items) => items.into_vec(),
        }
    }
}

impl Default for Fields {
    fn default() -> Fields {
        Fields::new()
    }
}

impl Deref for Fields {
    type Target = [Value];

    #[inline]
    fn deref(&self) -> &[Value] {
        match &self.0 {
            Repr::Inline(len, items) => &items[..usize::from(*len)],
            Repr::Heap(items) => items,
        }
    }
}

impl core::ops::DerefMut for Fields {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Value] {
        match &mut self.0 {
            Repr::Inline(len, items) => &mut items[..usize::from(*len)],
            Repr::Heap(items) => items,
        }
    }
}

impl PartialEq for Fields {
    fn eq(&self, other: &Fields) -> bool {
        **self == **other
    }
}

impl fmt::Debug for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl FromIterator<Value> for Fields {
    fn from_iter<I: IntoIterator<Item = Value>>(iter: I) -> Fields {
        let mut iter = iter.into_iter();
        let mut items = [const { Value::Nil }; INLINE_FIELDS];
        for (len, slot) in items.iter_mut().enumerate() {
            match iter.next() {
                Some(item) => *slot = item,
                None => return Fields(Repr::Inline(len as u8, items)),
            }
        }
        match iter.next() {
            None => Fields(Repr::Inline(INLINE_FIELDS as u8, items)),
            Some(next) => {
                let mut heap: Vec<Value> =
                    Vec::with_capacity(INLINE_FIELDS + 1 + iter.size_hint().0);
                heap.extend(items);
                heap.push(next);
                heap.extend(iter);
                Fields(Repr::Heap(heap.into_boxed_slice()))
            }
        }
    }
}

impl From<Vec<Value>> for Fields {
    fn from(items: Vec<Value>) -> Fields {
        if items.len() <= INLINE_FIELDS {
            items.into_iter().collect()
        } else {
            Fields(Repr::Heap(items.into_boxed_slice()))
        }
    }
}

impl From<Box<[Value]>> for Fields {
    fn from(items: Box<[Value]>) -> Fields {
        if items.len() <= INLINE_FIELDS {
            items.into_vec().into_iter().collect()
        } else {
            Fields(Repr::Heap(items))
        }
    }
}

impl<const N: usize> From<[Value; N]> for Fields {
    #[inline]
    fn from(items: [Value; N]) -> Fields {
        items.into_iter().collect()
    }
}

impl From<&[Value]> for Fields {
    fn from(items: &[Value]) -> Fields {
        Fields::from_slice(items)
    }
}

impl<'a> IntoIterator for &'a mut Fields {
    type Item = &'a mut Value;
    type IntoIter = core::slice::IterMut<'a, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<'a> IntoIterator for &'a Fields {
    type Item = &'a Value;
    type IntoIter = core::slice::Iter<'a, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// A closure: a chunk and the values it captured when created.
#[derive(Clone, Debug, PartialEq)]
pub struct Closure {
    /// The chunk it runs.
    pub func: u32,
    /// The captured values, in capture order.
    pub captures: Box<[Value]>,
}

impl Value {
    /// A copy of the value that shares no count with another: every string,
    /// list and aggregate in it made anew, so the copy may be handed to
    /// another thread's values once whoever made it lets go. `None` when it
    /// holds a closure or a native handle, which have no such copy.
    pub fn detached(&self) -> Option<Value> {
        Some(match self {
            Value::Nil => Value::Nil,
            Value::Int(i) => Value::Int(*i),
            Value::Float(f) => Value::Float(*f),
            Value::Str(text) => Value::Str(Rc::new((**text).clone())),
            Value::List(items) => {
                let mut copy = Vec::with_capacity(items.len());
                for item in items.iter() {
                    copy.push(item.detached()?);
                }
                Value::List(Rc::new(copy))
            }
            Value::Agg(agg) => {
                let mut fields = Vec::with_capacity(agg.fields.len());
                for field in agg.fields.iter() {
                    fields.push(field.detached()?);
                }
                Value::Agg(Agg::of(agg.tag, fields.into_iter()))
            }
            Value::Closure(_) | Value::Handle(_) => return None,
        })
    }

    /// A record of `fields`, in declaration order.
    pub fn record(fields: impl Into<Fields>) -> Value {
        Value::Agg(Agg::new(0, fields.into()))
    }

    /// The payload variant `tag` of `fields`, in declaration order.
    pub fn variant(tag: u32, fields: impl Into<Fields>) -> Value {
        Value::Agg(Agg::new(tag, fields.into()))
    }

    /// The fields of a record, tuple or payload variant.
    pub fn fields(&self) -> Option<&[Value]> {
        match self {
            Value::Agg(agg) => Some(&agg.fields),
            _ => None,
        }
    }

    /// A `Bool`.
    #[inline]
    pub fn bool(b: bool) -> Value {
        Value::Int(i64::from(b))
    }

    /// A `String`.
    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(Rc::new(Text::Owned(s.into())))
    }

    /// The integer, if this is `Int`.
    #[inline]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// The float, if this is `Float`.
    #[inline]
    pub fn as_float(&self) -> Option<f64> {
        match self {
            Value::Float(v) => Some(*v),
            _ => None,
        }
    }

    /// The text, if this is `Str`.
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Whether this is `Nil`.
    #[inline]
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// The heap bytes a fresh copy of this value's top level occupies; what an
    /// allocation of it charges against the memory budget.
    pub fn heap_bytes(&self) -> u64 {
        const HEADER: u64 = 16;
        let slot = core::mem::size_of::<Value>() as u64;
        match self {
            Value::Nil | Value::Int(_) | Value::Float(_) => 0,
            Value::Str(s) => HEADER + s.len() as u64,
            Value::List(l) => HEADER + l.len() as u64 * slot,
            Value::Agg(a) => HEADER + 8 + a.fields.len() as u64 * slot,
            Value::Closure(c) => HEADER + 8 + c.captures.len() as u64 * slot,
            Value::Handle(_) => HEADER + slot,
        }
    }
}

impl Value {
    /// Whether `other` is this value unchanged: the same shared string, list
    /// or aggregate, answered without comparing what it holds, or one equal
    /// to it.
    pub fn same(&self, other: &Value) -> bool {
        self == other
    }
}

/// Structural equality; floats compare by IEEE rules (`NaN != NaN`), closures
/// and handles by identity, and a shared string, list or aggregate equals
/// itself whatever it holds.
impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            // A shared string or list is itself without a look at what it
            // holds, as an aggregate is.
            (Value::Str(a), Value::Str(b)) => Rc::ptr_eq(a, b) || a == b,
            (Value::List(a), Value::List(b)) => Rc::ptr_eq(a, b) || a == b,
            (Value::Agg(a), Value::Agg(b)) => a == b,
            (Value::Closure(a), Value::Closure(b)) => Rc::ptr_eq(a, b),
            (Value::Handle(a), Value::Handle(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Nil => f.write_str("nil"),
            Value::Int(v) => write!(f, "{v}"),
            Value::Float(v) => write!(f, "{v:?}"),
            Value::Str(s) => write!(f, "{:?}", s.as_str()),
            Value::List(l) => f.debug_list().entries(l.iter()).finish(),
            Value::Agg(a) => {
                write!(f, "#{}", a.tag)?;
                let mut t = f.debug_tuple("");
                for field in a.fields.iter() {
                    t.field(field);
                }
                t.finish()
            }
            Value::Closure(c) => write!(f, "closure fn#{}", c.func),
            Value::Handle(h) => write!(f, "{h:?}"),
        }
    }
}

/// Text a module carries — a name, a string constant — or a `String` value
/// holds: owned, or borrowed from the `'static` blob a release build embeds,
/// so loading an embedded module copies none of its text
/// ([`Module::decode_static`](crate::Module::decode_static)).
///
/// It reads, compares, orders and hashes as the `str` it holds, whichever way
/// it holds it.
#[derive(Clone)]
pub enum Text {
    /// Borrowed from a `'static` blob.
    Static(&'static str),
    /// Owned.
    Owned(String),
}

impl Text {
    /// The text.
    #[inline]
    pub fn as_str(&self) -> &str {
        match self {
            Text::Static(s) => s,
            Text::Owned(s) => s,
        }
    }
}

impl Default for Text {
    fn default() -> Text {
        Text::Static("")
    }
}

impl Deref for Text {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Text {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for Text {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Text {
        Text::Owned(s.to_owned())
    }
}

impl From<String> for Text {
    fn from(s: String) -> Text {
        Text::Owned(s)
    }
}

impl From<Box<str>> for Text {
    fn from(s: Box<str>) -> Text {
        Text::Owned(s.into())
    }
}

impl From<&String> for Text {
    fn from(s: &String) -> Text {
        Text::Owned(s.clone())
    }
}

impl PartialEq for Text {
    #[inline]
    fn eq(&self, other: &Text) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Text {}

impl PartialEq<str> for Text {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Text {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialOrd for Text {
    #[inline]
    fn partial_cmp(&self, other: &Text) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text {
    #[inline]
    fn cmp(&self, other: &Text) -> core::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl Hash for Text {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_list_equals_itself_without_a_look_inside() {
        let list = Value::List(Rc::new(alloc::vec![Value::Float(f64::NAN)]));
        assert!(list == list.clone(), "the same list, NaN and all");
        let copy = Value::List(Rc::new(alloc::vec![Value::Float(f64::NAN)]));
        assert!(list != copy, "another list compares what it holds");
        assert!(list.same(&list.clone()));
    }

    #[test]
    fn an_aggregate_is_one_allocation_sized_to_its_fields() {
        assert_eq!(Agg::layout(0).size(), 16);
        assert_eq!(Agg::layout(1).size(), 32);
        assert_eq!(Agg::layout(2).size(), 48);
        assert_eq!(Agg::layout(9).size(), 16 + 9 * 16);
        let two = Agg::new(0, Fields::from([Value::Int(1), Value::Int(2)]));
        assert_eq!(
            two.fields.as_ptr() as usize - Agg::as_ptr(&two) as usize,
            FIELDS_AT,
            "the fields where `repr(C)` puts them"
        );
        let many = Value::record((0..9).map(Value::Int).collect::<Fields>());
        assert_eq!(many.fields().map(<[Value]>::len), Some(9));
        assert_eq!(many.fields().unwrap()[8], Value::Int(8));
    }

    #[test]
    fn a_detached_copy_shares_no_count() {
        let text = Rc::new(Text::Owned("held".into()));
        let list = Rc::new(alloc::vec![Value::Int(1), Value::Str(text.clone())]);
        let value = Value::record(Fields::from([Value::List(list.clone()), Value::Float(0.5)]));
        let copy = value.detached().expect("plain values");
        assert!(copy == value);
        assert_eq!((Rc::strong_count(&text), Rc::strong_count(&list)), (2, 2));
        let Some([Value::List(items), _]) = copy.fields() else {
            panic!("the record");
        };
        assert!(!Rc::ptr_eq(items, &list));
        let closure = Value::Closure(Rc::new(Closure {
            func: 0,
            captures: Box::new([]),
        }));
        assert!(
            Value::List(Rc::new(alloc::vec![closure]))
                .detached()
                .is_none()
        );
    }

    #[test]
    fn an_aggregate_whose_fields_panic_drops_only_those_written() {
        let text = Rc::new(Text::Owned("held".into()));
        // Says three fields and panics on the third.
        struct Sized3<I>(I, usize);
        impl<I: Iterator<Item = Value>> Iterator for Sized3<I> {
            type Item = Value;
            fn next(&mut self) -> Option<Value> {
                self.1 -= 1;
                self.0.next()
            }
            fn size_hint(&self) -> (usize, Option<usize>) {
                (self.1, Some(self.1))
            }
        }
        impl<I: Iterator<Item = Value>> ExactSizeIterator for Sized3<I> {}
        let t = Rc::clone(&text);
        let items = Sized3(
            (0..3).map(move |i| match i {
                2 => panic!("the third field"),
                _ => Value::Str(Rc::clone(&t)),
            }),
            3,
        );
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Agg::of(0, items)));
        assert!(built.is_err());
        assert_eq!(
            Rc::strong_count(&text),
            1,
            "the two written fields dropped once"
        );
    }

    #[test]
    fn an_aggregate_is_shared_until_written_and_drops_its_fields_once() {
        let text = Rc::new(Text::Owned("held".into()));
        let a = Agg::new(
            3,
            Fields::from([Value::Str(Rc::clone(&text)), Value::Int(1)]),
        );
        assert_eq!(Rc::strong_count(&text), 2);
        let mut b = a.clone();
        assert!(a.is_shared() && Agg::ptr_eq(&a, &b));
        assert!(Agg::get_mut(&mut b).is_none());
        Agg::make_mut(&mut b).fields[1] = Value::Int(2);
        assert!(!Agg::ptr_eq(&a, &b) && !a.is_shared());
        assert_eq!((a.tag, &a.fields[1]), (3, &Value::Int(1)));
        assert_eq!((b.tag, &b.fields[1]), (3, &Value::Int(2)));
        assert_eq!(Rc::strong_count(&text), 3, "the copy shares the text");
        assert_ne!(a, b);
        Agg::get_mut(&mut b).expect("alone").fields[1] = Value::Int(1);
        assert_eq!(a, b);
        drop(a);
        drop(b);
        assert_eq!(Rc::strong_count(&text), 1, "each field dropped once");
    }
}
