//! A phase's plan: its systems put in `system_order` by their order
//! constraints, then in batches whose systems may run side by side.

use alloc::vec::Vec;

use super::access::{Access, Conflict};

/// Order constraints that loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle {
    /// The systems on the loop or waiting behind it, by registration index.
    pub systems: Vec<usize>,
}

/// The `system_order` of `n` systems, as registration indices: each
/// `(before, after)` pair runs `before` first; among the systems free to
/// go, the one registered first goes first, so the order is a function of
/// the registrations alone.
pub fn order(n: usize, edges: &[(usize, usize)]) -> Result<Vec<usize>, Cycle> {
    let mut waits = alloc::vec![0u32; n];
    let mut next: Vec<Vec<usize>> = (0..n).map(|_| Vec::new()).collect();
    for &(a, b) in edges {
        next[a].push(b);
        waits[b] += 1;
    }
    let mut ready: alloc::collections::BTreeSet<usize> =
        (0..n).filter(|&i| waits[i] == 0).collect();
    let mut out = Vec::with_capacity(n);
    while let Some(i) = ready.pop_first() {
        out.push(i);
        for &j in &next[i] {
            waits[j] -= 1;
            if waits[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if out.len() < n {
        return Err(Cycle {
            systems: (0..n).filter(|&i| waits[i] > 0).collect(),
        });
    }
    Ok(out)
}

/// Why a system waits for an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// They conflict on a datum.
    Conflict(Conflict),
    /// An order constraint puts it after.
    Order,
}

/// A phase's systems in batches: each batch's systems, in `system_order`,
/// conflict with none of the others, and each system comes after every
/// earlier one it conflicts with or is ordered after. The result is that of
/// running them one by one in `system_order`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub batches: Vec<Vec<usize>>,
    /// Per system (in `system_order`), the earlier system that put it in
    /// its batch rather than an earlier one, and why: what the dev tools
    /// show of a system run serially.
    pub waits: Vec<Option<(usize, Wait)>>,
}

/// The plan of systems with `access`, in `system_order`; `after[i]` lists
/// the systems (earlier in order) that `i` is constrained to follow.
pub fn plan(access: &[Access], after: &[Vec<usize>]) -> Plan {
    let n = access.len();
    let mut level = alloc::vec![0usize; n];
    let mut waits = alloc::vec![None; n];
    for i in 0..n {
        for j in 0..i {
            let why = match access[i].conflict(&access[j]) {
                Some(c) => Some(Wait::Conflict(c)),
                None => after
                    .get(i)
                    .is_some_and(|a| a.contains(&j))
                    .then_some(Wait::Order),
            };
            if let Some(why) = why
                && level[j] + 1 > level[i]
            {
                level[i] = level[j] + 1;
                waits[i] = Some((j, why));
            }
        }
    }
    let depth = level.iter().max().map_or(0, |&l| l + 1);
    let mut batches: Vec<Vec<usize>> = (0..depth).map(|_| Vec::new()).collect();
    for (i, &l) in level.iter().enumerate() {
        batches[l].push(i);
    }
    Plan { batches, waits }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ComponentId;

    #[test]
    fn order_follows_constraints_then_registration() {
        assert_eq!(order(4, &[(3, 0), (2, 1)]), Ok(alloc::vec![2, 1, 3, 0]));
        assert_eq!(order(3, &[]), Ok(alloc::vec![0, 1, 2]));
        assert_eq!(
            order(3, &[(0, 1), (1, 0), (1, 2)]),
            Err(Cycle {
                systems: alloc::vec![0, 1, 2]
            })
        );
    }

    #[test]
    fn conflicting_systems_wait_others_share_a_batch() {
        let (pos, vel, hp) = (ComponentId(0), ComponentId(1), ComponentId(2));
        let mut a = Access::default();
        a.write(pos).read(vel);
        let mut b = Access::default();
        b.write(hp);
        let mut c = Access::default();
        c.read(pos);
        let mut d = Access::default();
        d.read(hp);
        let p = plan(
            &[a, b, c, d.clone(), d],
            &[
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                alloc::vec![2],
            ],
        );
        assert_eq!(
            p.batches,
            alloc::vec![alloc::vec![0, 1], alloc::vec![2, 3], alloc::vec![4]]
        );
        assert_eq!(
            p.waits[2],
            Some((
                0,
                Wait::Conflict(super::super::access::Conflict::Component(pos))
            ))
        );
        assert_eq!(p.waits[4], Some((2, Wait::Order)));
        assert_eq!(p.waits[1], None);
    }
}
