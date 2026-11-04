//! A question about a running session: what `viso game peek`, `viso game
//! record` and `viso game replay` ask a dev runtime through `viso run`, and
//! its answer.
//!
//! The host names the session by the file whose mounts run it, and the
//! runtime asks the first session running it, in mount order. A peek is answered at
//! the next frame boundary with the state's value in its wire form, which the
//! host writes as JSON by the state's type. A recording restarts the World, so
//! the tape replays from tick 0 on a session started with its seed, and is
//! answered with the tape once the session ran the ticks asked for. A replay
//! runs the last stretch of play again on the code running now, from the
//! history the dev runtime keeps of every session.

use viso_ende::{Decoder, Encoder};

use crate::wire::{
    FileId, MAX_LOG, MAX_NAME, WireError, malformed, read_file, read_string, read_u32, write_string,
};

/// The most ticks one recording runs: over three days at 60 Hz.
pub const MAX_RECORD_TICKS: u64 = 1 << 24;

/// What the host asks of the session the mounts of `file` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQuery {
    /// The host's handle on the question, which the answer repeats.
    pub id: u32,
    pub file: FileId,
    pub ask: SessionAsk,
}

/// The question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionAsk {
    /// The value of state `state` of system `system`.
    Peek { system: String, state: String },
    /// A tape of the next `span` of play, from a restarted World.
    Record { span: RecordSpan },
    /// The last `millis` of play, or all the history keeps, run again on the
    /// current code by every session running the file; a span past what the
    /// history keeps replays from its oldest snapshot.
    Replay { millis: Option<u64> },
}

/// How long a recording runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordSpan {
    /// Fixed ticks, at most [`MAX_RECORD_TICKS`].
    Ticks(u64),
    /// Milliseconds of simulated time, in the session's ticks rounded up, at most
    /// [`MAX_RECORD_TICKS`].
    Millis(u64),
}

/// The runtime's answer to the query `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAnswer {
    pub id: u32,
    pub reply: Result<SessionReply, SessionRefusal>,
}

/// What a query found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionReply {
    /// The state's value in its wire form, the ticks the session ran, and how
    /// many sessions run the file.
    State {
        value: Vec<u8>,
        tick: u64,
        sessions: u32,
    },
    /// The tape, in its binary form.
    Tape { tape: Vec<u8> },
    /// The tick the first session went back to, the ticks it ran again, and
    /// how many sessions replayed.
    Replayed {
        from: u64,
        ticks: u64,
        sessions: u32,
    },
}

/// Why a query has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionRefusal {
    /// No mount of the file runs a session.
    NotRunning,
    /// The session has no such system, or the system no such state.
    UnknownState,
    /// The session replays a tape: its input is not play to record.
    Replaying,
    /// The session is being recorded already.
    Recording,
    /// The session ended before the recording did.
    Ended,
    /// The World did not restart: the fault, naming the system.
    Fault(String),
    /// The tape outgrew a dev frame.
    TooLarge,
    /// A session keeps no history to replay, or none yet.
    NoHistory,
}

impl std::fmt::Display for SessionRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionRefusal::NotRunning => f.write_str("no mount of the file runs a session"),
            SessionRefusal::UnknownState => f.write_str("the session has no such state"),
            SessionRefusal::Replaying => f.write_str("the session replays a tape"),
            SessionRefusal::Recording => f.write_str("the session is being recorded already"),
            SessionRefusal::Ended => f.write_str("the session ended before the recording did"),
            SessionRefusal::Fault(line) => write!(f, "the World did not restart: {line}"),
            SessionRefusal::TooLarge => f.write_str("the tape outgrew a dev frame"),
            SessionRefusal::NoHistory => f.write_str("the session keeps no history to replay yet"),
        }
    }
}

pub(super) fn write_query(enc: &mut Encoder, query: &SessionQuery) {
    enc.write_varint(u64::from(query.id));
    enc.write_varint(u64::from(query.file.0));
    match &query.ask {
        SessionAsk::Peek { system, state } => {
            enc.write_u8(0);
            write_string(enc, system);
            write_string(enc, state);
        }
        SessionAsk::Record { span } => {
            let (tag, n) = match *span {
                RecordSpan::Ticks(n) => (1, n),
                RecordSpan::Millis(n) => (2, n),
            };
            enc.write_u8(tag);
            enc.write_varint(n);
        }
        SessionAsk::Replay { millis } => {
            enc.write_u8(3);
            match millis {
                Some(ms) => {
                    enc.write_u8(1);
                    enc.write_varint(*ms);
                }
                None => enc.write_u8(0),
            }
        }
    }
}

pub(super) fn read_query(dec: &mut Decoder<'_>) -> Result<SessionQuery, WireError> {
    let id = read_u32(dec)?;
    let file = read_file(dec)?;
    let ask = match dec.read_u8()? {
        0 => SessionAsk::Peek {
            system: read_string(dec, MAX_NAME, "system name")?,
            state: read_string(dec, MAX_NAME, "state name")?,
        },
        tag @ (1 | 2) => {
            let n = dec.read_varint()?;
            let span = if tag == 1 {
                if n > MAX_RECORD_TICKS {
                    return Err(WireError::Bound {
                        what: "recorded ticks",
                    });
                }
                RecordSpan::Ticks(n)
            } else {
                RecordSpan::Millis(n)
            };
            SessionAsk::Record { span }
        }
        3 => SessionAsk::Replay {
            millis: match dec.read_u8()? {
                0 => None,
                1 => Some(dec.read_varint()?),
                _ => return Err(malformed(dec)),
            },
        },
        _ => return Err(malformed(dec)),
    };
    Ok(SessionQuery { id, file, ask })
}

pub(super) fn write_answer(enc: &mut Encoder, answer: &SessionAnswer) {
    enc.write_varint(u64::from(answer.id));
    match &answer.reply {
        Ok(SessionReply::State {
            value,
            tick,
            sessions,
        }) => {
            enc.write_u8(0);
            enc.write_bytes(value);
            enc.write_varint(*tick);
            enc.write_varint(u64::from(*sessions));
        }
        Ok(SessionReply::Tape { tape }) => {
            enc.write_u8(1);
            enc.write_bytes(tape);
        }
        Ok(SessionReply::Replayed {
            from,
            ticks,
            sessions,
        }) => {
            enc.write_u8(3);
            enc.write_varint(*from);
            enc.write_varint(*ticks);
            enc.write_varint(u64::from(*sessions));
        }
        Err(refusal) => {
            enc.write_u8(2);
            match refusal {
                SessionRefusal::NotRunning => enc.write_u8(0),
                SessionRefusal::UnknownState => enc.write_u8(1),
                SessionRefusal::Replaying => enc.write_u8(2),
                SessionRefusal::Recording => enc.write_u8(3),
                SessionRefusal::Ended => enc.write_u8(4),
                SessionRefusal::Fault(line) => {
                    enc.write_u8(5);
                    write_string(enc, line);
                }
                SessionRefusal::TooLarge => enc.write_u8(6),
                SessionRefusal::NoHistory => enc.write_u8(7),
            }
        }
    }
}

pub(super) fn read_answer(dec: &mut Decoder<'_>) -> Result<SessionAnswer, WireError> {
    let id = read_u32(dec)?;
    // A byte string is bounded by the frame it is in.
    let bytes = |dec: &mut Decoder<'_>| dec.read_bytes().map(<[u8]>::to_vec);
    let reply = match dec.read_u8()? {
        0 => Ok(SessionReply::State {
            value: bytes(dec)?,
            tick: dec.read_varint()?,
            sessions: read_u32(dec)?,
        }),
        1 => Ok(SessionReply::Tape { tape: bytes(dec)? }),
        3 => Ok(SessionReply::Replayed {
            from: dec.read_varint()?,
            ticks: dec.read_varint()?,
            sessions: read_u32(dec)?,
        }),
        2 => Err(match dec.read_u8()? {
            0 => SessionRefusal::NotRunning,
            1 => SessionRefusal::UnknownState,
            2 => SessionRefusal::Replaying,
            3 => SessionRefusal::Recording,
            4 => SessionRefusal::Ended,
            5 => SessionRefusal::Fault(read_string(dec, MAX_LOG, "fault line")?),
            6 => SessionRefusal::TooLarge,
            7 => SessionRefusal::NoHistory,
            _ => return Err(malformed(dec)),
        }),
        _ => return Err(malformed(dec)),
    };
    Ok(SessionAnswer { id, reply })
}
