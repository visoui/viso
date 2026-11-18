//! Letters and digits into the Unicode mathematical alphabets: `x` in
//! italic is `𝑥`, in `\mathbb` `𝕩`.

use crate::parse::Variant;

/// `c` drawn in `variant`; `c` itself when the alphabet has no form of it.
pub(crate) fn styled(c: char, variant: Variant) -> char {
    use Variant::*;
    let latin = |upper: u32, lower: u32| -> Option<char> {
        let base = match c {
            'A'..='Z' => upper + (c as u32 - 'A' as u32),
            'a'..='z' => lower + (c as u32 - 'a' as u32),
            _ => return None,
        };
        char::from_u32(base)
    };
    let digits = |zero: u32| -> Option<char> {
        c.is_ascii_digit()
            .then(|| char::from_u32(zero + (c as u32 - '0' as u32)))
            .flatten()
    };
    let mapped = match variant {
        Normal => match c {
            'a'..='z' | 'A'..='Z' => italic_latin(c),
            _ if is_lower_greek(c) => greek(c, 0x1D6E2, 0x1D6FC),
            'ı' => Some('𝚤'),
            'ȷ' => Some('𝚥'),
            _ => None,
        },
        Upright => None,
        Italic => match c {
            'a'..='z' | 'A'..='Z' => italic_latin(c),
            'ı' => Some('𝚤'),
            'ȷ' => Some('𝚥'),
            _ => greek(c, 0x1D6E2, 0x1D6FC),
        },
        Bold => latin(0x1D400, 0x1D41A)
            .or_else(|| digits(0x1D7CE))
            .or_else(|| greek(c, 0x1D6A8, 0x1D6C2)),
        BoldItalic => latin(0x1D468, 0x1D482).or_else(|| greek(c, 0x1D71C, 0x1D736)),
        Script => match c {
            'B' => Some('ℬ'),
            'E' => Some('ℰ'),
            'F' => Some('ℱ'),
            'H' => Some('ℋ'),
            'I' => Some('ℐ'),
            'L' => Some('ℒ'),
            'M' => Some('ℳ'),
            'R' => Some('ℛ'),
            'e' => Some('ℯ'),
            'g' => Some('ℊ'),
            'o' => Some('ℴ'),
            _ => latin(0x1D49C, 0x1D4B6),
        },
        BoldScript => latin(0x1D4D0, 0x1D4EA),
        Fraktur => match c {
            'C' => Some('ℭ'),
            'H' => Some('ℌ'),
            'I' => Some('ℑ'),
            'R' => Some('ℜ'),
            'Z' => Some('ℨ'),
            _ => latin(0x1D504, 0x1D51E),
        },
        BoldFraktur => latin(0x1D56C, 0x1D586),
        DoubleStruck => match c {
            'C' => Some('ℂ'),
            'H' => Some('ℍ'),
            'N' => Some('ℕ'),
            'P' => Some('ℙ'),
            'Q' => Some('ℚ'),
            'R' => Some('ℝ'),
            'Z' => Some('ℤ'),
            _ => latin(0x1D538, 0x1D552).or_else(|| digits(0x1D7D8)),
        },
        Sans => latin(0x1D5A0, 0x1D5BA).or_else(|| digits(0x1D7E2)),
        SansBold => latin(0x1D5D4, 0x1D5EE)
            .or_else(|| digits(0x1D7EC))
            .or_else(|| greek(c, 0x1D756, 0x1D770)),
        SansItalic => latin(0x1D608, 0x1D622),
        SansBoldItalic => latin(0x1D63C, 0x1D656).or_else(|| greek(c, 0x1D790, 0x1D7AA)),
        Mono => latin(0x1D670, 0x1D68A).or_else(|| digits(0x1D7F6)),
    };
    mapped.unwrap_or(c)
}

fn italic_latin(c: char) -> Option<char> {
    match c {
        'h' => Some('ℎ'),
        'A'..='Z' => char::from_u32(0x1D434 + (c as u32 - 'A' as u32)),
        'a'..='z' => char::from_u32(0x1D44E + (c as u32 - 'a' as u32)),
        _ => None,
    }
}

fn is_lower_greek(c: char) -> bool {
    matches!(c, 'α'..='ω' | 'ϵ' | 'ϑ' | 'ϰ' | 'ϕ' | 'ϱ' | 'ϖ' | '∂' | '∇') && c != '∇'
}

/// `c` in the Greek alphabet whose capitals start at `upper` and small
/// letters at `lower`: the letters, then `∇`, `∂` and the variant forms in
/// the order Unicode gives them.
fn greek(c: char, upper: u32, lower: u32) -> Option<char> {
    let at = match c {
        'Α'..='Ω' => upper + (c as u32 - 'Α' as u32),
        'ϴ' => upper + 17,
        '∇' => upper + 25,
        'α'..='ω' => lower + (c as u32 - 'α' as u32),
        '∂' => lower + 25,
        'ϵ' => lower + 26,
        'ϑ' => lower + 27,
        'ϰ' => lower + 28,
        'ϕ' => lower + 29,
        'ϱ' => lower + 30,
        'ϖ' => lower + 31,
        _ => return None,
    };
    char::from_u32(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_take_their_alphabets_and_the_holes_their_old_places() {
        assert_eq!(styled('x', Variant::Normal), '𝑥');
        assert_eq!(styled('h', Variant::Normal), 'ℎ');
        assert_eq!(styled('R', Variant::DoubleStruck), 'ℝ');
        assert_eq!(styled('A', Variant::DoubleStruck), '𝔸');
        assert_eq!(styled('L', Variant::Script), 'ℒ');
        assert_eq!(styled('A', Variant::Script), '𝒜');
        assert_eq!(styled('g', Variant::Fraktur), '𝔤');
        assert_eq!(styled('1', Variant::Bold), '𝟏');
        assert_eq!(styled('α', Variant::Normal), '𝛼');
        assert_eq!(styled('Γ', Variant::Normal), 'Γ');
        assert_eq!(styled('Γ', Variant::Bold), '𝚪');
        assert_eq!(styled('ϕ', Variant::Normal), '𝜙');
        assert_eq!(styled('∂', Variant::Normal), '𝜕');
        assert_eq!(styled('x', Variant::Upright), 'x');
        assert_eq!(styled('+', Variant::Bold), '+');
    }
}
