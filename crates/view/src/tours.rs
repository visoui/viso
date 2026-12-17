//! The tours a view holds and their steps: a step finds the tour round it,
//! and its place among that tour's steps in reading order, by them.
//!
//! Each tour and each step is kept as its node first shows, and a node gone
//! is passed over. A step's place is found from the tree as it shows, so
//! steps a region mounts or takes away count as they stand; the steps of a
//! tour inside another are that tour's.

use viso_ui::{NodeId, NodeStore};

/// The tours and the steps the view's nodes have shown as.
#[derive(Debug, Default)]
pub(crate) struct Tours {
    tours: Vec<NodeId>,
    steps: Vec<NodeId>,
}

impl Tours {
    /// Keeps `node` as a tour.
    pub(crate) fn add_tour(&mut self, store: &NodeStore, node: NodeId) {
        add(&mut self.tours, store, node);
    }

    /// Keeps `node` as a tour's step.
    pub(crate) fn add_step(&mut self, store: &NodeStore, node: NodeId) {
        add(&mut self.steps, store, node);
    }

    /// The tour round step `node`, the step's place among the tour's steps,
    /// and how many it has; `None` outside any tour.
    pub(crate) fn place(&self, store: &NodeStore, node: NodeId) -> Option<(NodeId, usize, usize)> {
        let mut up = store.parent(node);
        let tour = loop {
            let id = up?;
            if self.tours.contains(&id) {
                break id;
            }
            up = store.parent(id);
        };
        let (mut at, mut count) = (None, 0);
        let mut stack = vec![tour];
        while let Some(id) = stack.pop() {
            if id != tour && self.tours.contains(&id) {
                continue;
            }
            if self.steps.contains(&id) {
                if id == node {
                    at = Some(count);
                }
                count += 1;
            }
            let first = stack.len();
            stack.extend(store.arena().children(id));
            stack[first..].reverse();
        }
        Some((tour, at?, count))
    }
}

/// Adds `node` to `nodes` unless it is there, passing over those gone.
fn add(nodes: &mut Vec<NodeId>, store: &NodeStore, node: NodeId) {
    nodes.retain(|&n| store.arena().is_live(n));
    if !nodes.contains(&node) {
        nodes.push(node);
    }
}
