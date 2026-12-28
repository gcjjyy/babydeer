//! Sizes as people write them.

use babydeer_core::{Error, Result};

/// Understand `1234`, `700M`, `4GB`, `1.44 MB` or `64KiB`. Units are powers of
/// 1024, as everywhere in Baby Deer.
pub fn parse_size(text: &str) -> Result<u64> {
    let invalid = || {
        Error::invalid_argument(format!(
            "{text:?} is not a size; write for example 1000000, 700M or 1.5GB"
        ))
    };
    let trimmed = text.trim();
    let digits = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let (number, unit) = trimmed.split_at(digits);
    let unit = unit.trim().to_lowercase();
    // French has "Mo", Russian "МБ".
    let unit = unit.strip_suffix(['b', 'o', 'б']).unwrap_or(&unit);
    let exponent = match unit.strip_suffix('i').unwrap_or(unit) {
        "" => 0,
        "k" | "к" => 1,
        "m" | "м" => 2,
        "g" | "г" => 3,
        "t" | "т" => 4,
        _ => return Err(invalid()),
    };
    let factor = 1024u64.pow(exponent);
    if let Ok(whole) = number.parse::<u64>() {
        return whole.checked_mul(factor).ok_or_else(invalid);
    }
    let value = number.parse::<f64>().map_err(|_| invalid())? * factor as f64;
    if exponent == 0 || !(0.0..1e18).contains(&value) {
        return Err(invalid());
    }
    Ok(value as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_with_and_without_units() {
        for (text, expected) in [
            ("0", 0),
            ("1234", 1234),
            ("1234b", 1234),
            ("1k", 1024),
            ("700M", 700 << 20),
            ("4GB", 4 << 30),
            ("4 gb", 4 << 30),
            ("64KiB", 64 << 10),
            ("1.5G", 3 << 29),
            ("1.44MB", 1_509_949),
            ("2T", 2 << 40),
            ("200 Mo", 200 << 20),
            ("200 МБ", 200 << 20),
            ("3г", 3 << 30),
        ] {
            assert_eq!(parse_size(text).unwrap(), expected, "{text}");
        }
        for text in [
            "",
            "M",
            "-1",
            "1.5",
            "1x",
            "1bb",
            "12 34",
            "99999999999T",
            "1e9",
            ".",
            "NaN",
        ] {
            assert!(parse_size(text).is_err(), "{text}");
        }
    }
}
