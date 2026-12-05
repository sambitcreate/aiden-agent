//! JavaScript number formatting and rounding.

/// `String(n)`: ECMAScript `Number::toString` (shortest round-trip digits, `1e+21`, `-0` as `0`,
/// `NaN`, `Infinity`).
pub fn js_number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if n == 0.0 {
        return "0".to_owned();
    }
    let mut buffer = ryu_js::Buffer::new();
    buffer.format_finite(n).to_owned()
}

/// `n.toFixed(digits)` for `digits` in `0..=100`.
///
/// Rounds the exact binary value half up (away from zero), as the spec's "pick the larger n"
/// does; values with `|n| >= 1e21` print as `String(n)`.
pub fn js_to_fixed(n: f64, digits: usize) -> String {
    let digits = digits.min(100);
    if n.is_nan() {
        return "NaN".to_owned();
    }
    if n.abs() >= 1e21 || n.is_infinite() {
        return js_number_to_string(n);
    }
    if n < 0.0 {
        let positive = js_to_fixed(-n, digits);
        return format!("-{positive}");
    }
    // Every finite double has a finite decimal expansion; 1100 fraction digits hold it exactly.
    let n = if n == 0.0 { 0.0 } else { n };
    let exact = format!("{n:.1100}");
    let (int_part, frac_part) = exact.split_once('.').unwrap_or((exact.as_str(), ""));
    let mut digits_vec: Vec<u8> = int_part.bytes().chain(frac_part.bytes().take(digits)).map(|b| b - b'0').collect();
    let round_up = frac_part.as_bytes().get(digits).is_some_and(|&b| b >= b'5');
    if round_up {
        let mut i = digits_vec.len();
        loop {
            if i == 0 {
                digits_vec.insert(0, 1);
                break;
            }
            i -= 1;
            if digits_vec[i] == 9 {
                digits_vec[i] = 0;
            } else {
                digits_vec[i] += 1;
                break;
            }
        }
    }
    let int_len = digits_vec.len() - digits;
    let mut out = String::with_capacity(digits_vec.len() + 1);
    for (i, d) in digits_vec.iter().enumerate() {
        if i == int_len {
            out.push('.');
        }
        out.push(char::from(b'0' + d));
    }
    out
}

/// `Math.round(n)`: the closest integer, ties toward +infinity, `-0` kept for `-0.5..=-0`.
pub fn js_round(n: f64) -> f64 {
    if !n.is_finite() || n.fract() == 0.0 {
        return n;
    }
    let floor = n.floor();
    let rounded = if n - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && n < 0.0 { -0.0 } else { rounded }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_to_string_matches_javascript() {
        for (n, s) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-1.5, "-1.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (0.000001, "0.000001"),
            (123456789012345680000.0, "123456789012345680000"),
            (f64::MAX, "1.7976931348623157e+308"),
            (5e-324, "5e-324"),
        ] {
            assert_eq!(js_number_to_string(n), s, "{n:e}");
        }
        assert_eq!(js_number_to_string(f64::NAN), "NaN");
        assert_eq!(js_number_to_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn to_fixed_rounds_the_exact_value_half_up() {
        for (n, d, s) in [
            (0.5, 0, "1"),
            (1.5, 0, "2"),
            (2.5, 0, "3"),
            (-2.5, 0, "-3"),
            (1.005, 2, "1.00"),
            (1.45, 1, "1.4"),
            (1.55, 1, "1.6"),
            (0.0, 2, "0.00"),
            (-0.0, 2, "0.00"),
            (-0.001, 2, "-0.00"),
            (9.995, 2, "9.99"),
            (99.5, 0, "100"),
            (1e21, 2, "1e+21"),
            (123.456, 4, "123.4560"),
        ] {
            assert_eq!(js_to_fixed(n, d), s, "{n}.toFixed({d})");
        }
    }

    #[test]
    fn round_matches_math_round() {
        for (n, r) in [(0.5, 1.0), (-0.5, -0.0), (2.5, 3.0), (-2.5, -2.0), (-2.6, -3.0), (0.49999999999999994, 0.0)] {
            let got = js_round(n);
            assert_eq!(got, r, "{n}");
            assert_eq!(got.is_sign_negative(), r.is_sign_negative(), "{n}");
        }
        assert!(js_round(-0.2).is_sign_negative());
    }
}
