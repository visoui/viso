// Controls the pages share.

import viso::math::round

// `v` to two decimals.
export fn two(v: F32) -> String {
    let r = round(v as F64 * 100.0) / 100.0
    "{r}"
}

// A labelled slider showing its value.
export component Knob {
    input name: String
    input value: F32
    input min: F32
    input max: F32
    event changed(value: F32)
    view {
        Column {
            width: fill
            gap: 4dp
            Row {
                width: fill
                Text(name) { width: fill; font_size: 12sp; color: #c4cad6 }
                Text(two(value)) { font_size: 12sp; color: #8a93a6 }
            }
            Slider {
                width: fill
                min: min
                max: max
                value: value
                tint: Option::Some(#8ab4ff)
                semantics.label: name
                on changed(e) { emit changed(e.value) }
            }
        }
    }
}

// A rounded button, lit when it is the one chosen.
export component Pill {
    input text: String
    input lit: Bool = false
    event pressed()
    view {
        Row {
            padding: EdgeInsets::axes(inline: 12dp, block: 7dp)
            corner_radius: 50%
            background: if lit { #8ab4ff } else { #ffffff14 }
            border: Border { width: 1dp, color: if lit { #8ab4ff } else { #ffffff26 } }
            transition.background: Transition { duration: 160ms }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: text
            on click { emit pressed() }
            Text(text) { font_size: 12sp; font_weight: FontWeight::semibold; color: if lit { #0a0d18 } else { #e8ecf4 } }
        }
    }
}

// `n` with its thousands set apart: 12 500.
export fn grouped(n: I64) -> String {
    if n < 1000 {
        "{n}"
    } else {
        let (k, r) = (n / 1000, n % 1000)
        let pad = if r < 10 { "00" } else if r < 100 { "0" } else { "" }
        let head = grouped(k)
        "{head} {pad}{r}"
    }
}
