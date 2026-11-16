//! Computed memoization: the static read graph of a module and the per-instance
//! cache it invalidates.
//!
//! A `computed` is pure, so its value is a function of the states and inputs it
//! reads. The read graph records, for every zero-argument computed chunk, those
//! slots — the `LoadState`/`LoadInput` operands of its body and of every chunk it
//! calls or makes a closure of, transitively — and a reverse index from each slot
//! to the computeds reading it. An instance caches each computed's value once it
//! is evaluated; a write to a slot empties exactly the entries of the computeds
//! that read it, so an unchanged dependency set never re-evaluates (spec computed
//! and reactive-graph sections).
//!
//! A computed whose body, or anything it calls, invokes a closure value is not
//! cached: the callee is not known statically, so neither are its reads.
//!
//! A zero-argument `const` that reads no slot and calls only `@const`
//! natives is cached the same way, with no slot invalidating it: an instance
//! evaluates it once, on its first read.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use crate::module::{Body, ChunkKind, Module};
use crate::op::Op;
use crate::value::Value;

/// The states and inputs a chunk reads, following its calls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reads {
    /// The state slots, ascending.
    pub states: Vec<u32>,
    /// The input slots, ascending.
    pub inputs: Vec<u32>,
    /// The native imports it calls, ascending.
    pub natives: Vec<u32>,
    /// Whether it calls a closure value, whose reads are not known statically.
    pub opaque: bool,
}

/// What `chunk` reads, following every call and closure it makes.
pub(crate) fn reads(module: &Module, chunk: u32) -> Reads {
    let mut states = BTreeSet::new();
    let mut inputs = BTreeSet::new();
    let mut natives = BTreeSet::new();
    let mut opaque = false;
    let mut seen = vec![false; module.chunks().len()];
    let mut pending = vec![chunk];
    while let Some(at) = pending.pop() {
        let Some(visited) = seen.get_mut(at as usize) else {
            opaque = true;
            continue;
        };
        if core::mem::replace(visited, true) {
            continue;
        }
        match &module.chunk(at).body {
            Body::Code(code) => {
                for op in &code.ops {
                    match *op {
                        Op::LoadState { slot, .. } | Op::TakeState { slot, .. } => {
                            states.insert(slot);
                        }
                        Op::ReadState { ext, .. } => {
                            states.insert(code.ext[ext as usize]);
                        }
                        Op::LoadInput { slot, .. } => {
                            inputs.insert(slot);
                        }
                        Op::Call { ext, .. } | Op::Closure { ext, .. } => {
                            pending.push(code.ext[ext as usize]);
                        }
                        Op::Native { ext, .. } => {
                            natives.insert(code.ext[ext as usize]);
                        }
                        Op::CallValue { .. } => opaque = true,
                        _ => {}
                    }
                }
            }
            Body::Compiled(compiled) => {
                let reads = &compiled.reads;
                states.extend(reads.states.iter().copied());
                inputs.extend(reads.inputs.iter().copied());
                pending.extend(reads.calls.iter().copied());
                natives.extend(reads.natives.iter().copied());
                opaque |= reads.opaque;
            }
            Body::Missing(_) => {}
        }
    }
    Reads {
        states: states.into_iter().collect(),
        inputs: inputs.into_iter().collect(),
        natives: natives.into_iter().collect(),
        opaque,
    }
}

/// No cache entry: the chunk is not a cached computed.
const UNCACHED: u32 = u32::MAX;

/// The read graph of a module: which chunks are cached computeds, and which of
/// them each state and input slot invalidates.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReadGraph {
    /// The module it is of: what a cached value was computed by.
    module: Option<Rc<Module>>,
    /// Each chunk's cache entry, or [`UNCACHED`].
    entry: Box<[u32]>,
    /// The number of cache entries.
    entries: usize,
    /// The entries reading each state slot.
    by_state: Box<[Box<[u32]>]>,
    /// The entries reading each input slot.
    by_input: Box<[Box<[u32]>]>,
}

/// Two graphs are equal when their caches mean the same: the same entries
/// and slots over the same code (one module, or two of equal chunks and
/// natives), so a value one cached is the value the other computes.
impl PartialEq for ReadGraph {
    fn eq(&self, other: &ReadGraph) -> bool {
        // The cheap fields first: the modules' code compares last.
        self.entries == other.entries
            && self.entry == other.entry
            && self.by_state == other.by_state
            && self.by_input == other.by_input
            && match (&self.module, &other.module) {
                (Some(a), Some(b)) => {
                    Rc::ptr_eq(a, b) || (a.chunks() == b.chunks() && a.natives() == b.natives())
                }
                (None, None) => true,
                _ => false,
            }
    }
}

impl ReadGraph {
    /// The read graph of `module`, whose native import `i` is `@const` when
    /// `constant(i)`. Cold: it walks every computed's and constant's calls
    /// once.
    pub(crate) fn new(module: &Rc<Module>, constant: impl Fn(u32) -> bool) -> ReadGraph {
        let mut entry = vec![UNCACHED; module.chunks().len()];
        let mut by_state: Vec<Vec<u32>> = Vec::new();
        let mut by_input: Vec<Vec<u32>> = Vec::new();
        let mut entries = 0;
        for (index, chunk) in module.chunks().iter().enumerate() {
            let cacheable = matches!(chunk.kind, ChunkKind::Computed | ChunkKind::Const)
                && chunk.params == 0
                && chunk.captures.is_empty()
                && chunk.body.exists();
            if !cacheable {
                continue;
            }
            let read = reads(module, index as u32);
            if read.opaque {
                continue;
            }
            // A constant is cached when its value cannot change: it reads no
            // slot and calls only `@const` natives. Nothing invalidates it.
            let fixed = read.states.is_empty()
                && read.inputs.is_empty()
                && read.natives.iter().all(|&i| constant(i));
            if chunk.kind == ChunkKind::Const && !fixed {
                continue;
            }
            let id = entries as u32;
            entries += 1;
            entry[index] = id;
            for (slots, index) in [(&read.states, &mut by_state), (&read.inputs, &mut by_input)] {
                for &slot in slots {
                    let slot = slot as usize;
                    if index.len() <= slot {
                        index.resize(slot + 1, Vec::new());
                    }
                    index[slot].push(id);
                }
            }
        }
        let boxed = |index: Vec<Vec<u32>>| index.into_iter().map(Vec::into_boxed_slice).collect();
        ReadGraph {
            module: Some(module.clone()),
            entry: entry.into(),
            entries,
            by_state: boxed(by_state),
            by_input: boxed(by_input),
        }
    }

    /// The cache entry of `chunk`, when it is a cached computed.
    #[inline(always)]
    pub(crate) fn entry(&self, chunk: u32) -> Option<usize> {
        match self.entry.get(chunk as usize) {
            Some(&id) if id != UNCACHED => Some(id as usize),
            _ => None,
        }
    }

    /// The number of cache entries an instance keeps.
    pub(crate) fn entries(&self) -> usize {
        self.entries
    }

    /// The entries reading state `slot`.
    pub(crate) fn state_readers(&self, slot: usize) -> &[u32] {
        self.by_state.get(slot).map_or(&[], |e| e)
    }

    /// The entries reading input `slot`.
    pub(crate) fn input_readers(&self, slot: usize) -> &[u32] {
        self.by_input.get(slot).map_or(&[], |e| e)
    }
}

/// One computed's cache entry in an instance.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Memo {
    /// Not evaluated since a slot it reads last changed.
    #[default]
    Empty,
    /// Being evaluated; reaching it again is a reactive cycle.
    Evaluating,
    /// Its value.
    Ready(Value),
}
