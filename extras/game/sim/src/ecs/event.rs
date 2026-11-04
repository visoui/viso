//! Events: typed records systems send each other, in commit order.
//!
//! An event lands at the commit of the writer that sent it, after those of
//! earlier writers and its own earlier ones, at the [`Moment`] of that
//! commit. A reader at moment `m` of tick `t` reads the events that landed
//! from `m` of tick `t - 1` up to `m` of tick `t`: a system running once a
//! tick at one moment reads every event exactly once, whatever moment it was
//! sent at.

use alloc::string::ToString;
use alloc::vec::Vec;

use viso_behavior::codec::{canonical_f32_bits, malformed, read_list, write_list};
use viso_ende::{DecodeError, Decoder, Encoder};

use super::component::{ComponentInfo, FieldKind, Token};
use super::table::{decode_entity, encode_entity};

/// An event type of a store, in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventId(pub(crate) u32);

impl EventId {
    /// Its registration index.
    pub fn index(self) -> u32 {
        self.0
    }
}

/// When a commit happens: the tick, and the commit point within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Moment {
    pub tick: u64,
    pub point: u8,
}

impl Moment {
    pub fn new(tick: u64, point: u8) -> Moment {
        Moment { tick, point }
    }

    /// The same point a tick earlier; the start of time at tick 0.
    pub fn tick_before(self) -> Moment {
        match self.tick.checked_sub(1) {
            Some(tick) => Moment { tick, ..self },
            None => Moment::default(),
        }
    }
}

/// The events of one type that landed, in order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EventQueue {
    pub(crate) info: ComponentInfo,
    pub(crate) landed: Vec<Moment>,
    /// Each event's tokens, one per field.
    pub(crate) tokens: Vec<Token>,
}

impl EventQueue {
    pub(crate) fn new(info: ComponentInfo) -> EventQueue {
        EventQueue {
            info,
            landed: Vec::new(),
            tokens: Vec::new(),
        }
    }

    fn width(&self) -> usize {
        self.info.fields.len()
    }

    pub(crate) fn push(&mut self, at: Moment, value: &[Token]) {
        self.landed.push(at);
        self.tokens.extend_from_slice(value);
    }

    /// The events that landed in `[from, to)`, each its tokens.
    pub(crate) fn between(&self, from: Moment, to: Moment) -> impl Iterator<Item = &[Token]> {
        let first = self.landed.partition_point(|&m| m < from);
        let last = self.landed.partition_point(|&m| m < to);
        let w = self.width();
        (first..last).map(move |i| &self.tokens[i * w..(i + 1) * w])
    }

    /// Drops the events that landed before `before`.
    pub(crate) fn prune(&mut self, before: Moment) {
        let n = self.landed.partition_point(|&m| m < before);
        if n > 0 {
            self.landed.drain(..n);
            self.tokens.drain(..n * self.width());
        }
    }

    pub(crate) fn is_consistent(&self) -> bool {
        let w = self.width();
        self.landed.windows(2).all(|p| p[0] <= p[1])
            && self.tokens.len() == self.landed.len() * w
            && self
                .tokens
                .chunks(w.max(1))
                .all(|value| w == 0 || self.info.accepts(value))
    }

    pub(crate) fn encode(&self, enc: &mut Encoder) {
        enc.write_str(&self.info.name);
        write_list(enc, &self.info.fields, |enc, (name, kind)| {
            enc.write_str(name);
            enc.write_u8(*kind as u8);
        });
        write_list(enc, &self.landed, |enc, m| {
            enc.write_varint(m.tick);
            enc.write_u8(m.point);
        });
        for &token in &self.tokens {
            encode_token(enc, token);
        }
    }

    pub(crate) fn decode(dec: &mut Decoder<'_>) -> Result<EventQueue, DecodeError> {
        let name = dec.read_str()?.to_string();
        let fields = read_list(dec, |d| {
            let name = d.read_str()?.to_string();
            let kind = FieldKind::from_u8(d.read_u8()?).ok_or_else(|| malformed(d))?;
            Ok((name, kind))
        })?;
        let landed = read_list(dec, |d| Ok(Moment::new(d.read_varint()?, d.read_u8()?)))?;
        let mut tokens = Vec::new();
        for _ in 0..landed.len() {
            for &(_, kind) in &fields {
                tokens.push(decode_token(dec, kind)?);
            }
        }
        let queue = EventQueue {
            info: ComponentInfo { name, fields },
            landed,
            tokens,
        };
        if !queue.is_consistent() {
            return Err(malformed(dec));
        }
        Ok(queue)
    }
}

pub(crate) fn encode_token(enc: &mut Encoder, token: Token) {
    match token {
        Token::F32(x) => enc.write_u32(canonical_f32_bits(x)),
        Token::F64(x) => enc.write_u64(if x.is_nan() { f64::NAN } else { x }.to_bits()),
        Token::I64(x) => enc.write_u64(x as u64),
        Token::Bool(x) => enc.write_bool(x),
        Token::Entity(id) => encode_entity(enc, id),
    }
}

pub(crate) fn decode_token(dec: &mut Decoder<'_>, kind: FieldKind) -> Result<Token, DecodeError> {
    Ok(match kind {
        FieldKind::F32 => Token::F32(f32::from_bits(dec.read_u32()?)),
        FieldKind::F64 => Token::F64(f64::from_bits(dec.read_u64()?)),
        FieldKind::I64 => Token::I64(dec.read_u64()? as i64),
        FieldKind::Bool => Token::Bool(dec.read_bool()?),
        FieldKind::Entity => Token::Entity(decode_entity(dec)?),
    })
}
