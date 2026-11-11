//! `Clone` whose `clone_from` reuses what the fields already hold: a world
//! state saved into the one kept from the tick before copies into the same
//! vectors, with no allocation a body, shape or island.

/// Implements `Clone` for struct `$t`, field by field. Every field is
/// named: a field added later fails to compile until it is listed here.
macro_rules! reusing_clone {
    ($t:ident { $($f:ident),* $(,)? }) => {
        impl Clone for $t {
            fn clone(&self) -> $t {
                let $t { $($f),* } = self;
                $t { $($f: Clone::clone($f)),* }
            }

            fn clone_from(&mut self, from: &$t) {
                let $t { $($f),* } = from;
                $(self.$f.clone_from($f);)*
            }
        }
    };
}

pub(crate) use reusing_clone;
