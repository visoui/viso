//! The runtime's half of a window's states: each state of a view mount and
//! each Rust cell, its value spelled as source would and what reads it.

use viso_behavior::Value;
use viso_dev_protocol::inspect::{StateDetail, StateEdge, spell_value};
use viso_ui::state::StateKey;
use viso_ui::{BindingTable, ComputedStore, EffectStore, NodeStore, StateId, StateStore};

use crate::ViewHost;

/// The most items of a list, or fields of a record, a spelled value shows.
const SHOWN_ITEMS: usize = 32;

/// The longest a spelled value grows before it is cut.
const SHOWN_CHARS: usize = 2000;

/// What a window reads its states through.
pub struct StateReaders<'a> {
    pub store: &'a NodeStore,
    pub states: &'a StateStore,
    pub bindings: &'a BindingTable,
    pub computeds: &'a ComputedStore,
    pub effects: &'a EffectStore,
}

impl StateReaders<'_> {
    /// The states of the view mount `mount` holds, `host` its behavior and
    /// `cells` the cells it reads by key: each state of the host in
    /// declaration order, then each cell no state holds (an input, a
    /// computed).
    pub fn view(
        &self,
        mount: u32,
        host: Option<&ViewHost>,
        cells: &[(StateKey, StateId)],
        out: &mut Vec<StateDetail>,
    ) {
        let key_of = |id: StateId| {
            cells
                .iter()
                .find(|&&(_, cell)| cell == id)
                .map(|&(key, _)| (key.hi, key.lo))
        };
        let mut held = Vec::new();
        if let Some(host) = host {
            let mut slot = 0;
            while host.state(slot).is_some() {
                let cell = host.linked_cell(slot).filter(|&id| self.states.is_live(id));
                held.extend(cell);
                let value = host
                    .current(slot, self.states)
                    .map_or_else(String::new, |value| spell(&value));
                let mut detail = self.reads(cell);
                detail.mount = Some(mount);
                detail.name = host.state_name(slot).unwrap_or_default().to_owned();
                detail.key = cell.and_then(key_of);
                detail.value = value;
                out.push(detail);
                slot += 1;
            }
        }
        for &(key, id) in cells {
            if held.contains(&id) || !self.states.is_live(id) {
                continue;
            }
            let mut detail = self.reads(Some(id));
            detail.mount = Some(mount);
            detail.key = Some((key.hi, key.lo));
            detail.value = self.cell_value(id);
            out.push(detail);
        }
    }

    /// A cell a Rust build allocated at `site` (`file:line`).
    pub fn rust(&self, id: StateId, site: String, out: &mut Vec<StateDetail>) {
        if !self.states.is_live(id) {
            return;
        }
        let mut detail = self.reads(Some(id));
        detail.name = site;
        detail.value = self.cell_value(id);
        out.push(detail);
    }

    /// Cell `id`'s value: a text cell's text, else its value.
    fn cell_value(&self, id: StateId) -> String {
        match self.states.text(id) {
            Some(text) => format!("{:?}", &*text),
            None => self.states.get(id).map(spell_value).unwrap_or_default(),
        }
    }

    /// What reads `cell`, the rest of the detail left empty.
    fn reads(&self, cell: Option<StateId>) -> StateDetail {
        let Some(id) = cell else {
            return StateDetail::default();
        };
        let mut edges = Vec::new();
        self.bindings.edges_from(self.store, id, &mut edges);
        StateDetail {
            cell: Some((id.index(), id.generation())),
            edges: edges
                .into_iter()
                .map(|(node, class, dynamic)| StateEdge {
                    node: (node.index(), node.generation()),
                    class: class.bits(),
                    dynamic,
                })
                .collect(),
            computeds: self.computeds.readers_of(id),
            effects: self.effects.readers_of(id),
            hooks: self.store.hooks_watching(id),
            ..StateDetail::default()
        }
    }
}

/// `value` as source would spell it: a list's items and a record's fields
/// in order, the first [`SHOWN_ITEMS`] of each, cut at [`SHOWN_CHARS`].
pub fn spell(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    if out.len() > SHOWN_CHARS {
        let mut end = SHOWN_CHARS;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push('…');
    }
    out
}

fn write_value(value: &Value, out: &mut String) {
    use std::fmt::Write;
    if out.len() > SHOWN_CHARS {
        return;
    }
    match value {
        Value::Nil => out.push_str("none"),
        Value::Int(n) => {
            let _ = write!(out, "{n}");
        }
        Value::Float(x) => {
            let _ = write!(out, "{x:?}");
        }
        Value::Str(text) => {
            let _ = write!(out, "{:?}", text.as_str());
        }
        Value::List(items) => {
            out.push('[');
            write_items(items, out);
            out.push(']');
        }
        Value::Agg(agg) => {
            // A record is its fields; a variant with a payload, its index
            // and the payload.
            if agg.tag != 0 {
                let _ = write!(out, "#{}", agg.tag);
            }
            out.push('{');
            write_items(&agg.fields, out);
            out.push('}');
        }
        Value::Closure(_) => out.push_str("<closure>"),
        Value::Handle(_) => out.push_str("<native>"),
    }
}

fn write_items(items: &[Value], out: &mut String) {
    for (at, item) in items.iter().take(SHOWN_ITEMS).enumerate() {
        if at > 0 {
            out.push_str(", ");
        }
        write_value(item, out);
    }
    if items.len() > SHOWN_ITEMS {
        use std::fmt::Write;
        let _ = write!(out, ", … {} more", items.len() - SHOWN_ITEMS);
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use viso_behavior::Text;

    use super::*;

    #[test]
    fn a_value_is_spelled_with_its_items_not_its_revision() {
        let text = |s: &str| Value::Str(Rc::new(Text::Owned(s.to_owned())));
        let list = Value::List(Rc::new(vec![Value::Int(1), text("a\"b"), Value::Nil]));
        assert_eq!(spell(&list), r#"[1, "a\"b", none]"#);
        let long = Value::List(Rc::new((0..40).map(Value::Int).collect()));
        assert!(spell(&long).ends_with(", … 8 more]"), "{}", spell(&long));
        assert_eq!(spell(&Value::Float(0.5)), "0.5");
    }
}
