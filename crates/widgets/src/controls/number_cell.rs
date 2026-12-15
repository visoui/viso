//! The number a control bound to a state cell reads and writes, in the kind
//! the cell holds: a cell made `Int` stays `Int` however the control steps.

use viso_ui::StateValue;

/// The number `value` holds: an `Int` or a `Float`, `None` for any other.
pub(crate) fn held_number(value: Option<StateValue>) -> Option<f64> {
    match value {
        Some(StateValue::Int(n)) => Some(f64::from(n)),
        Some(StateValue::Float(x)) => Some(f64::from(x)),
        _ => None,
    }
}

/// `x` for a cell holding `held`: rounded for an `Int` cell, else a `Float`.
pub(crate) fn float_like(held: Option<StateValue>, x: f64) -> StateValue {
    match held {
        Some(StateValue::Int(_)) => StateValue::Int(x.round() as i32),
        _ => StateValue::Float(x as f32),
    }
}

/// `n` for a cell holding `held`: a `Float` for a `Float` cell, else an `Int`.
pub(crate) fn int_like(held: Option<StateValue>, n: i64) -> StateValue {
    match held {
        Some(StateValue::Float(_)) => StateValue::Float(n as f32),
        _ => StateValue::Int(n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_keeps_the_kind_its_cell_holds() {
        assert_eq!(
            float_like(Some(StateValue::Int(3)), 4.6),
            StateValue::Int(5)
        );
        assert_eq!(
            float_like(Some(StateValue::Float(3.0)), 4.5),
            StateValue::Float(4.5)
        );
        assert_eq!(float_like(None, 0.25), StateValue::Float(0.25));
        assert_eq!(
            int_like(Some(StateValue::Float(1.0)), 2),
            StateValue::Float(2.0)
        );
        assert_eq!(int_like(Some(StateValue::Int(1)), 2), StateValue::Int(2));
        assert_eq!(held_number(Some(StateValue::Bool(true))), None);
    }
}
