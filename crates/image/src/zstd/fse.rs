//! Finite-state entropy tables: the normalized symbol counts a table
//! description stores, and the decoding table they spread into, whose every
//! state names a symbol and how to reach the next state.

use super::ZstdError;
use super::bits::Forward;

/// The most states a table has, at the largest accuracy the format allows.
pub(super) const MAX_STATES: usize = 1 << 9;

/// One decoding state: its symbol, and the next state as `base` plus the
/// next `bits` bits of the stream.
#[derive(Clone, Copy, Default)]
pub(super) struct Cell {
    pub(super) symbol: u8,
    pub(super) bits: u8,
    pub(super) base: u16,
}

/// Reads the table description at the start of `src` into `counts`, by
/// symbol, and returns its accuracy log, how many symbols it counts and
/// the bytes it takes. A count of -1 marks a symbol rarer than one state
/// in the table.
pub(super) fn read_counts(
    src: &[u8],
    max_log: u32,
    max_symbol: usize,
    counts: &mut [i16; 256],
) -> Result<(u32, usize, usize), ZstdError> {
    let mut bits = Forward::new(src);
    let log = (bits.peek32() & 15) + 5;
    bits.skip(4);
    if log > max_log {
        return Err(ZstdError("entropy table accuracy too large"));
    }
    let mut remaining = (1i32 << log) + 1;
    let mut threshold = 1i32 << log;
    let mut width = log + 1;
    let mut symbol = 0usize;
    let mut previous_zero = false;
    while remaining > 1 {
        if previous_zero {
            loop {
                let repeat = (bits.peek32() & 3) as usize;
                bits.skip(2);
                for _ in 0..repeat {
                    if symbol > max_symbol {
                        return Err(ZstdError("entropy table symbol out of range"));
                    }
                    counts[symbol] = 0;
                    symbol += 1;
                }
                if repeat != 3 {
                    break;
                }
            }
        }
        if symbol > max_symbol {
            return Err(ZstdError("entropy table symbol out of range"));
        }
        let peek = bits.peek32() as i32;
        let max = 2 * threshold - 1 - remaining;
        let mut value;
        if peek & (threshold - 1) < max {
            value = peek & (threshold - 1);
            bits.skip(width - 1);
        } else {
            value = peek & (2 * threshold - 1);
            if value >= threshold {
                value -= max;
            }
            bits.skip(width);
        }
        let count = value - 1;
        remaining -= count.abs();
        counts[symbol] = count as i16;
        symbol += 1;
        previous_zero = count == 0;
        while remaining < threshold && threshold > 1 {
            width -= 1;
            threshold >>= 1;
        }
    }
    if remaining != 1 {
        return Err(ZstdError("entropy table counts do not add up"));
    }
    let used = bits.bytes();
    if used > src.len() {
        return Err(ZstdError("entropy table description truncated"));
    }
    Ok((log, symbol, used))
}

/// Spreads `counts`, by symbol, over the `1 << log` states of `table`.
pub(super) fn build(
    counts: &[i16],
    log: u32,
    table: &mut [Cell; MAX_STATES],
) -> Result<(), ZstdError> {
    let size = 1usize << log;
    let mut next = [0u16; 256];
    let mut high = size - 1;
    for (symbol, &count) in counts.iter().enumerate() {
        if count == -1 {
            table[high].symbol = symbol as u8;
            high = high.wrapping_sub(1);
            next[symbol] = 1;
        } else {
            next[symbol] = count.max(0) as u16;
        }
    }
    let step = (size >> 1) + (size >> 3) + 3;
    let mask = size - 1;
    let mut position = 0usize;
    for (symbol, &count) in counts.iter().enumerate() {
        for _ in 0..count.max(0) {
            table[position].symbol = symbol as u8;
            position = (position + step) & mask;
            while position > high {
                position = (position + step) & mask;
            }
        }
    }
    if position != 0 {
        return Err(ZstdError("entropy table counts do not spread"));
    }
    for cell in &mut table[..size] {
        let state = &mut next[usize::from(cell.symbol)];
        let n = u32::from(*state);
        *state += 1;
        let bits = log - (31 - n.leading_zeros());
        cell.bits = bits as u8;
        cell.base = ((n << bits) - size as u32) as u16;
    }
    Ok(())
}
