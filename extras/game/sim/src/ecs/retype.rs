//! Changing a component or event type's fields in place, for a reload whose
//! record changed: each new field takes the old field of its name, converted
//! when its kind changed, and a field without one starts at zero. The
//! conversion is the same on every target.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::component::{ComponentId, FieldKind, Token};
use super::event::EventId;
use super::store::ComponentStore;
use super::table::Column;
use crate::EntityId;

/// The entity a new `EntityId` field starts at: no live one.
const NO_ENTITY: EntityId = EntityId::new(u32::MAX, 0);

/// The zero value of `kind`.
fn zero(kind: FieldKind) -> Token {
    match kind {
        FieldKind::F32 => Token::F32(0.0),
        FieldKind::F64 => Token::F64(0.0),
        FieldKind::I64 => Token::I64(0),
        FieldKind::Bool => Token::Bool(false),
        FieldKind::Entity => Token::Entity(NO_ENTITY),
    }
}

/// `token` as a value of `kind`: numbers and `Bool`s convert into one
/// another (a float to an integer truncates toward zero and saturates), an
/// entity converts only to an entity; anything else is the zero value.
fn convert(token: Token, kind: FieldKind) -> Token {
    let number = match token {
        Token::F32(x) => Some(f64::from(x)),
        Token::F64(x) => Some(x),
        Token::I64(i) => Some(i as f64),
        Token::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        Token::Entity(_) => None,
    };
    match (token, kind) {
        (Token::Entity(id), FieldKind::Entity) => Token::Entity(id),
        (Token::I64(i), FieldKind::I64) => Token::I64(i),
        (Token::F32(x), FieldKind::F32) => Token::F32(x),
        (Token::Bool(b), FieldKind::Bool) => Token::Bool(b),
        (Token::I64(i), FieldKind::Bool) => Token::Bool(i != 0),
        (_, FieldKind::Entity) => zero(kind),
        (_, _) => match (number, kind) {
            (Some(x), FieldKind::F32) => Token::F32(x as f32),
            (Some(x), FieldKind::F64) => Token::F64(x),
            (Some(x), FieldKind::I64) => Token::I64(x as i64),
            (Some(x), FieldKind::Bool) => Token::Bool(x != 0.0),
            _ => zero(kind),
        },
    }
}

/// For each new field, the old field of its name, if any.
fn sources(old: &[(String, FieldKind)], new: &[(&str, FieldKind)]) -> Vec<Option<usize>> {
    new.iter()
        .map(|(name, _)| old.iter().position(|(n, _)| n == name))
        .collect()
}

impl ComponentStore {
    /// Gives `component` the fields `fields`, converting every value held:
    /// a field keeps the old field of its name (converted if its kind
    /// changed), a new one starts at zero, a dropped one goes. Its id, its
    /// entities and their change ticks stay.
    pub fn retype(&mut self, component: ComponentId, fields: &[(&str, FieldKind)]) {
        let Some(info) = self.components.get_mut(component.0 as usize) else {
            return;
        };
        let from = sources(&info.fields, fields);
        info.fields = fields.iter().map(|&(n, k)| (n.to_string(), k)).collect();
        for table in &mut self.tables {
            let Some(c) = table.find(component) else {
                continue;
            };
            let span = table.span(c);
            let rows = table.len();
            let old: Vec<Column> = table.columns.drain(span.clone()).collect();
            let new: Vec<Column> = fields
                .iter()
                .zip(&from)
                .map(|(&(_, kind), source)| {
                    let mut column = Column::new(kind);
                    for row in 0..rows {
                        let token = match source {
                            Some(i) => convert(old[*i].get(row), kind),
                            None => zero(kind),
                        };
                        column.push(token);
                    }
                    column
                })
                .collect();
            let delta = new.len() as i64 - old.len() as i64;
            table.columns.splice(span.start..span.start, new);
            for offset in &mut table.offsets[c + 1..] {
                *offset = (i64::from(*offset) + delta) as u32;
            }
        }
    }

    /// Gives the event type `event` the fields `fields`, converting the
    /// events queued as [`retype`](Self::retype) converts components.
    pub fn retype_event(&mut self, event: EventId, fields: &[(&str, FieldKind)]) {
        let Some(queue) = self.events.get_mut(event.0 as usize) else {
            return;
        };
        let from = sources(&queue.info.fields, fields);
        let width = queue.info.fields.len();
        let mut tokens = Vec::with_capacity(queue.landed.len() * fields.len());
        if width > 0 {
            for old in queue.tokens.chunks(width) {
                for (&(_, kind), source) in fields.iter().zip(&from) {
                    tokens.push(match source {
                        Some(i) => convert(old[*i], kind),
                        None => zero(kind),
                    });
                }
            }
        } else {
            for _ in &queue.landed {
                tokens.extend(fields.iter().map(|&(_, kind)| zero(kind)));
            }
        }
        queue.tokens = tokens;
        queue.info.fields = fields.iter().map(|&(n, k)| (n.to_string(), k)).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{Commands, Moment};

    #[test]
    fn a_retype_keeps_fields_by_name_and_converts_kinds() {
        let mut store = ComponentStore::new();
        let a = store
            .register("a", &[("x", FieldKind::I64), ("gone", FieldKind::Bool)])
            .expect("a");
        let b = store.register("b", &[("y", FieldKind::F32)]).expect("b");
        let mut commands = Commands::default();
        commands
            .writer(&store, 0)
            .spawn(&[
                (a, &[Token::I64(7), Token::Bool(true)]),
                (b, &[Token::F32(2.5)]),
            ])
            .expect("spawns");
        store.commit(&mut commands, Moment::new(0, 1));
        let id = store.spawned()[0];
        store.retype(a, &[("new", FieldKind::Entity), ("x", FieldKind::F64)]);
        assert!(store.is_consistent());
        let mut tokens = Vec::new();
        assert!(store.read(id, a, &mut tokens));
        assert_eq!(tokens, [Token::Entity(NO_ENTITY), Token::F64(7.0)]);
        // The component after it in the table moved with its columns.
        assert!(store.read(id, b, &mut tokens));
        assert_eq!(tokens, [Token::F32(2.5)]);
    }

    #[test]
    fn conversions_are_total() {
        assert_eq!(convert(Token::F64(-2.7), FieldKind::I64), Token::I64(-2));
        assert_eq!(
            convert(Token::F64(1e300), FieldKind::I64),
            Token::I64(i64::MAX)
        );
        assert_eq!(convert(Token::I64(3), FieldKind::Bool), Token::Bool(true));
        assert_eq!(convert(Token::Bool(true), FieldKind::F32), Token::F32(1.0));
        assert_eq!(
            convert(Token::I64(1), FieldKind::Entity),
            Token::Entity(NO_ENTITY)
        );
        assert_eq!(
            convert(Token::Entity(NO_ENTITY), FieldKind::I64),
            Token::I64(0)
        );
    }
}
