//! A window's states as an inspector asks for them: each state a view
//! mount declares and each cell a Rust build allocated, with its value as
//! source would spell it and what reads it — the nodes its changes mark, the
//! derivations and effects that read it, the structure hooks that watch it.

use viso_ende::{Decode, DecodeError, Encode};

/// The most states one [`WindowStates`] holds.
pub const MAX_STATES: usize = 1 << 16;

/// The states of window `window`.
#[derive(Debug, Clone, Default, PartialEq, Eq, viso_macros::Encode, viso_macros::Decode)]
pub struct WindowStates {
    #[ende(varint)]
    pub window: u32,
    /// The views' states, view by view in the order the census lists their
    /// mounts and each view's in declaration order, then the Rust cells in
    /// the order they were allocated.
    #[ende(max = MAX_STATES)]
    pub states: Vec<StateDetail>,
}

impl WindowStates {
    /// Its wire form.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.encode_to_vec()
    }

    /// The states `bytes` spell.
    ///
    /// # Errors
    ///
    /// Bytes that are not a window's states.
    pub fn from_bytes(bytes: &[u8]) -> Result<WindowStates, DecodeError> {
        WindowStates::decode_from_slice(bytes)
    }
}

/// One state and what reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, viso_macros::Encode, viso_macros::Decode)]
pub struct StateDetail {
    /// The view mount declaring it, by its index among the window's census
    /// mounts; `None` for a cell a Rust build allocated.
    pub mount: Option<u32>,
    /// Its name: the state's in its view, or for a Rust cell where it is
    /// allocated, `file:line`.
    pub name: String,
    /// The cell holding its value or tracking its changes, by index and
    /// generation; `None` for a view state nothing binds.
    pub cell: Option<(u32, u32)>,
    /// Its durable identity, when it carries one: what a source table names
    /// a view's state by.
    pub key: Option<(u64, u64)>,
    /// Its value as source would spell it: a text's text, a list's items, a
    /// record's fields in declaration order — not the revision a cell keeps
    /// for them.
    pub value: String,
    /// The nodes a change of it marks, static edges first.
    pub edges: Vec<StateEdge>,
    /// How many derivations read it.
    #[ende(varint)]
    pub computeds: u32,
    /// How many effects read it.
    #[ende(varint)]
    pub effects: u32,
    /// How many structure hooks (control flow, a router view) watch it.
    #[ende(varint)]
    pub hooks: u32,
}

/// A node a state's change marks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, viso_macros::Encode, viso_macros::Decode)]
pub struct StateEdge {
    /// The node, by index and generation.
    #[ende(varint)]
    pub node: (u32, u32),
    /// The classes it marks, as [`DirtyClass`](viso_schema::DirtyClass) bits.
    pub class: u8,
    /// Whether the edge is a dynamic one.
    pub dynamic: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_read_back_as_written() {
        let states = WindowStates {
            window: 1,
            states: vec![
                StateDetail {
                    mount: Some(0),
                    name: "items".into(),
                    cell: Some((4, 1)),
                    key: Some((7, 9)),
                    value: "[\"a\", \"b\"]".into(),
                    edges: vec![StateEdge {
                        node: (12, 0),
                        class: 0b1000_0110,
                        dynamic: false,
                    }],
                    computeds: 1,
                    effects: 0,
                    hooks: 2,
                },
                StateDetail {
                    mount: None,
                    name: "src/main.rs:20".into(),
                    cell: Some((5, 0)),
                    value: "3".into(),
                    ..StateDetail::default()
                },
            ],
        };
        assert_eq!(WindowStates::from_bytes(&states.to_bytes()), Ok(states));
    }
}
