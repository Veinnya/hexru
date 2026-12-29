//! Decoding bytes as common data types.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Endian {
    #[default]
    Little,
    Big,
}

const MISSING: &str = "—";

/// Decodes the start of `bytes` as each type; "—" when it does not fit.
pub fn inspect(bytes: &[u8], e: Endian) -> Vec<(&'static str, String)> {
    macro_rules! num {
        ($t:ty) => {
            bytes.first_chunk().map(|b| match e {
                Endian::Little => <$t>::from_le_bytes(*b),
                Endian::Big => <$t>::from_be_bytes(*b),
            })
        };
    }
    fn show<T: ToString>(v: Option<T>) -> String {
        v.map_or_else(|| MISSING.into(), |v| v.to_string())
    }
    vec![
        ("bin", show(bytes.first().map(|b| format!("{b:08b}")))),
        ("u8", show(num!(u8))),
        ("i8", show(num!(i8))),
        ("u16", show(num!(u16))),
        ("i16", show(num!(i16))),
        ("u32", show(num!(u32))),
        ("i32", show(num!(i32))),
        ("u64", show(num!(u64))),
        ("i64", show(num!(i64))),
        ("f32", show(num!(f32).map(|v| short(v, v.abs().into())))),
        ("f64", show(num!(f64).map(|v| short(v, v.abs())))),
        ("unix time", show(num!(u32).map(unix_time))),
        ("utf8", show(first_char(bytes))),
    ]
}

/// Uses scientific notation where plain decimals would be very long.
pub(crate) fn short<T: std::fmt::Display + std::fmt::LowerExp>(v: T, magnitude: f64) -> String {
    if magnitude == 0.0 || !magnitude.is_finite() || (1e-4..1e15).contains(&magnitude) {
        v.to_string()
    } else {
        // Trim digits that would not fit the panel.
        let full = format!("{v:e}");
        if full.len() > 18 {
            format!("{v:.10e}")
        } else {
            full
        }
    }
}

fn unix_time(secs: u32) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Days to a civil date, counting years from March so that the leap day
    // comes last. 719468 is the number of days from 0000-03-01 to 1970-01-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u32::from(month <= 2);
    let (h, m, s) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02}")
}

fn first_char(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(4)];
    let c = head.utf8_chunks().next()?.valid().chars().next()?;
    let code = format!("U+{:04X}", c as u32);
    Some(if c.is_control() {
        code
    } else {
        format!("{c} {code}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(rows: &[(&'static str, String)], k: &str) -> String {
        rows.iter().find(|r| r.0 == k).unwrap().1.clone()
    }

    #[test]
    fn rows_are_in_order() {
        let names: Vec<_> = inspect(&[], Endian::Little).iter().map(|r| r.0).collect();
        let want = [
            "bin",
            "u8",
            "i8",
            "u16",
            "i16",
            "u32",
            "i32",
            "u64",
            "i64",
            "f32",
            "f64",
            "unix time",
            "utf8",
        ];
        assert_eq!(names, want);
    }

    #[test]
    fn decodes_both_endians() {
        let b = [0x7f, 0x45, 0x4c, 0x46];
        let le = inspect(&b, Endian::Little);
        assert_eq!(get(&le, "bin"), "01111111");
        assert_eq!(get(&le, "u16"), "17791");
        assert_eq!(get(&le, "u32"), "1179403647");
        assert_eq!(get(&le, "u64"), "—");
        assert_eq!(get(&inspect(&b, Endian::Big), "u16"), "32581");
        assert_eq!(get(&inspect(&[0xfe, 0xff], Endian::Little), "i16"), "-2");
    }

    #[test]
    fn floats_stay_short() {
        let f = |v: f64| get(&inspect(&v.to_le_bytes(), Endian::Little), "f64");
        assert_eq!(f(1.5), "1.5");
        assert_eq!(f(0.0), "0");
        assert_eq!(f(1e300), "1e300");
        assert_eq!(f(f64::NAN), "NaN");
        assert!(f(1.0 / 3.0 * 1e-9).len() <= 20);
    }

    #[test]
    fn unix_time_and_utf8() {
        let t = |s: u32| get(&inspect(&s.to_le_bytes(), Endian::Little), "unix time");
        assert_eq!(t(0), "1970-01-01 00:00:00");
        assert_eq!(t(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(t(u32::MAX), "2106-02-07 06:28:15");
        let c = |b: &[u8]| get(&inspect(b, Endian::Little), "utf8");
        assert_eq!(c("\u{e9}x".as_bytes()), "\u{e9} U+00E9");
        assert_eq!(c(b"\n"), "U+000A");
        assert_eq!(c(b"\xff"), "—");
    }
}
