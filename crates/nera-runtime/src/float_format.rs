//! Float text shared by term printing and conversion BIFs.

/// Erlang short formatting uses nearest, ties-to-even shortest digits, then
/// chooses the shorter notation (fixed on ties). At |value| >= 2^53 it always
/// uses scientific notation, even when a fixed spelling would be shorter.
pub(crate) fn format_short_float(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return if value == 0.0 {
            if value.is_sign_negative() {
                "-0.0"
            } else {
                "0.0"
            }
            .to_owned()
        } else {
            value.to_string()
        };
    }
    let mut buffer = ryu::Buffer::new();
    let raw = buffer.format_finite(value.abs());
    let (mantissa, exponent) = match raw.split_once('e') {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().unwrap()),
        None => (raw, 0),
    };
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i32;
    let digits = mantissa.replace('.', "");
    let leading = digits.bytes().take_while(|&c| c == b'0').count();
    let exponent = exponent + point - leading as i32 - 1;
    let digits = digits[leading..].trim_end_matches('0');
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let fraction = if digits.len() == 1 { "0" } else { &digits[1..] };
    let scientific = format!("{sign}{}.{fraction}e{exponent}", &digits[..1]);
    if value.abs() >= 9_007_199_254_740_992.0 {
        return scientific;
    }
    let point = exponent + 1;
    let fixed = if point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-point) as usize))
    } else if point as usize >= digits.len() {
        format!(
            "{sign}{digits}{}.0",
            "0".repeat(point as usize - digits.len())
        )
    } else {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{sign}{whole}.{fraction}")
    };
    if scientific.len() < fixed.len() {
        scientific
    } else {
        fixed
    }
}

/// Legacy scientific spelling: twenty decimals by default, with an explicit
/// exponent sign and at least two exponent digits, unlike shortest spelling.
fn scientific(value: f64, precision: usize) -> String {
    // No Erlang float is infinite or NaN. Should one reach this conversion,
    // keep its native text: it has no exponent separator and must not panic
    // across the C ABI.
    if !value.is_finite() {
        return value.to_string();
    }
    let raw = format!("{value:.precision$e}");
    let (mantissa, exponent) = raw.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    format!("{mantissa}e{exponent:+03}")
}

const MAX_FLOAT_TEXT_BYTES: usize = 255;

// OTP 29's sys_double_to_chars_fast splits and scales in binary64 through
// 18 decimals and 2^53 inclusive. The printf fallback rounds to even.
fn decimals(value: f64, precision: usize, compact: bool) -> Result<String, ()> {
    let magnitude = value.abs();
    let fast = magnitude <= 9_007_199_254_740_992.0 && precision <= 18;
    let mut output = if !fast {
        format!("{value:.precision$}")
    } else {
        let sign = if value.is_sign_negative() { "-" } else { "" };
        if precision == 0 {
            format!("{sign}{}", magnitude.round() as u64)
        } else {
            let integer = magnitude.floor();
            // Every power of ten used here is exactly representable in binary64.
            let scale = 10_u64.pow(precision as u32);
            let fraction = ((magnitude - integer) * scale as f64).round() as u64;
            let (whole, fraction) = if fraction >= scale {
                (integer as u64 + 1, 0)
            } else {
                (integer as u64, fraction)
            };
            format!("{sign}{whole}.{fraction:0precision$}")
        }
    };
    // OTP rejects an overlong result before compact can shorten it.
    if output.len() > MAX_FLOAT_TEXT_BYTES {
        return Err(());
    }
    // Only the fallback strips integer zeroes when precision is zero.
    if compact && (!fast || precision > 0) {
        let trimmed = output.trim_end_matches('0');
        output.truncate(trimmed.len() + usize::from(trimmed.ends_with('.')));
    }
    Ok(output)
}

/// The last short/decimals/scientific option selects the format for both float
/// conversions. Compact affects only fixed conversion.
/// # Safety
/// The option graph must be live, immutable and unmoved; no GC occurs here.
pub(crate) unsafe fn with_options(
    value: f64,
    mut options: crate::term::ErlTerm,
) -> Result<String, ()> {
    use crate::atom_table::global_atom_table;
    use crate::term::{BoxedHeader, ErlTerm, BOXED_TUPLE};
    enum Format {
        Short,
        Decimals(i32),
        Scientific(i32),
    }
    let mut format = Format::Scientific(20);
    let mut compact = false;
    while !options.is_nil() {
        let cell = options.as_cons_ptr().ok_or(())?;
        let option = (*cell).head;
        options = (*cell).tail;
        if let Some(atom) = option.as_atom_id() {
            match global_atom_table().resolve(atom).ok_or(())?.as_str() {
                "short" => format = Format::Short,
                "compact" => compact = true,
                _ => return Err(()),
            }
        } else {
            let ptr = option.as_boxed_ptr().ok_or(())?;
            let header = BoxedHeader(*ptr);
            if header.subtype() != BOXED_TUPLE || header.arity() != 2 {
                return Err(());
            }
            let key = ErlTerm(*ptr.add(1)).as_atom_id().ok_or(())?;
            // A 64-bit BEAM small integer has one fewer payload bit than
            // Nera's. OTP narrows it to C int before selecting the format.
            const OTP_SMALL_LIMIT: i64 = 1 << 59;
            let precision = ErlTerm(*ptr.add(2))
                .as_small_int()
                .filter(|n| (-OTP_SMALL_LIMIT..OTP_SMALL_LIMIT).contains(n))
                .ok_or(())? as i32;
            format = match global_atom_table().resolve(key).ok_or(())?.as_str() {
                "decimals" => Format::Decimals(precision),
                "scientific" => Format::Scientific(precision),
                _ => return Err(()),
            };
        }
    }
    match format {
        Format::Short => Ok(format_short_float(value)),
        Format::Scientific(n) if n <= 249 => {
            // A negative printf precision selects the default of six.
            let output = scientific(value, if n < 0 { 6 } else { n as usize });
            if output.len() > MAX_FLOAT_TEXT_BYTES {
                return Err(());
            }
            Ok(output)
        }
        Format::Decimals(n) if (0..=253).contains(&n) => decimals(value, n as usize, compact),
        _ => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These NEW_FLOAT_EXT payloads are not Erlang floats, and the native ETF
    /// decoder rejects them as BEAM does. Conversion still retains safe text.
    #[test]
    fn scientific_nonfinite_retains_native_text() {
        for (bits, expected) in [
            (0x7ff0_0000_0000_0000, "inf"),
            (0xfff0_0000_0000_0000, "-inf"),
            (0x7ff8_0000_0000_0000, "NaN"),
        ] {
            for precision in [0, 2, 20, 249] {
                assert_eq!(scientific(f64::from_bits(bits), precision), expected);
            }
        }
    }

    /// OTP 29 readings check the rounded product, integer carry, and the
    /// precision boundary where formatting starts using exact digits.
    #[test]
    fn fixed_rounding_matches_beam() {
        for (value, precision, expected) in [
            (-1.25, 1, "-1.3"),
            (9.5, 0, "10"),
            (99.5, 0, "100"),
            (1.125, 2, "1.13"),
            (-1.125, 2, "-1.13"),
            (1.2499999999999998, 1, "1.2"),
            (0.15, 1, "0.2"),
            (0.35, 1, "0.4"),
            (0.1, 18, "0.100000000000000000"),
            (0.1, 19, "0.1000000000000000056"),
        ] {
            assert_eq!(decimals(value, precision, false).unwrap(), expected);
        }
    }

    #[test]
    fn short_float_boundaries_match_beam() {
        for (value, expected) in [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (100.0, "100.0"),
            // Exact halfway value 1331752170181752.25: choose the even last digit.
            (f64::from_bits(0x4312_ece2_dc21_51e1), "1331752170181752.2"),
            (9_007_199_254_740_991.0, "9007199254740991.0"),
            (9_007_199_254_740_992.0, "9.007199254740992e15"),
            (563_761_063_810_007_800.0, "5.637610638100078e17"),
            (1000.0, "1.0e3"),
            (0.0001, "0.0001"),
            (0.00001, "1.0e-5"),
            (1.234e-4, "1.234e-4"),
            (99.99, "99.99"),
            (-9.9e100, "-9.9e100"),
            (0.1 + 0.2, "0.30000000000000004"),
            (f64::from_bits(1), "5.0e-324"),
            (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
            (f64::MAX, "1.7976931348623157e308"),
        ] {
            let text = format_short_float(value);
            assert_eq!(text, expected);
            assert_eq!(text.parse::<f64>().unwrap().to_bits(), value.to_bits());
        }
    }
}
