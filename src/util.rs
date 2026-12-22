//! Small formatting helpers that follow the Java app's output.
use jiff::{Timestamp, ZonedDateTime, civil::DateTime, tz::TimeZone};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn zoned(ms: i64, tz: TimeZone) -> ZonedDateTime {
    Timestamp::from_millisecond(ms).unwrap_or_default().to_zoned_datetime(tz)
}
fn strftime(fmt: &str, t: &ZonedDateTime) -> String {
    // The pattern may come from the settings file: a wrong one is shown as it is.
    jiff::fmt::strtime::format(fmt, t).unwrap_or_else(|_| fmt.into())
}
/// `fmt` is a strftime pattern, applied in local time.
pub fn format_date(ms: i64, fmt: &str) -> String {
    strftime(fmt, &zoned(ms, TimeZone::system()))
}
pub fn utc_compact(ms: i64) -> String {
    strftime("%Y%m%d%H%M%S", &zoned(ms, TimeZone::UTC))
}
/// (year, month, day, hour, minute, second) in local time.
pub fn local_parts(ms: i64) -> [i32; 6] {
    let t = zoned(ms, TimeZone::system());
    [t.year() as i32, t.month() as i32, t.day() as i32, t.hour() as i32, t.minute() as i32, t.second() as i32]
}
/// Parses `YYYY-MM-DD HH:MM[:SS]` as local time. `None` for a time that does not exist, such as Feb 31.
pub fn parse_date(s: &str) -> Option<i64> {
    let n: Vec<i16> = s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [y, mo, d, h, mi, rest @ ..] = n.as_slice() else { return None };
    let small = |x: i16| i8::try_from(x).ok();
    let t = DateTime::new(*y, small(*mo)?, small(*d)?, small(*h)?, small(*mi)?, small(rest.first().copied().unwrap_or(0))?, 0).ok()?;
    let z = t.to_zoned_datetime(TimeZone::system()).ok()?;
    (z.datetime() == t).then(|| z.timestamp().as_millisecond())
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// `SizeFormat.format` with DIGITS_MEDIUM|UNIT_SHORT|INCLUDE_SPACE: one decimal below ten units, truncated.
pub fn size_short(n: u64) -> String {
    const U: [&str; 6] = ["b", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} {}", U[0]);
    }
    let mut i = 0;
    let mut div = 1u64;
    while i < 5 && n / div >= 1024 {
        div *= 1024;
        i += 1;
    }
    let whole = n / div;
    if whole < 10 { format!("{whole}.{} {}", ((n % div) as u128 * 10 / div as u128), U[i]) } else { format!("{whole} {}", U[i]) }
}
/// The size column: compact ("round displayed file sizes", at least 1 KB) or every digit.
pub fn size_column(n: u64, compact: bool) -> String {
    if !compact {
        thousands(n)
    } else if n == 0 {
        "0 KB".into()
    } else if n < 1024 {
        "1 KB".into()
    } else {
        size_short(n)
    }
}

/// Java's `DurationFormat`: `1h 2m 3s`.
pub fn duration(secs: u64) -> String {
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, s) => format!("{h}h {m}m {s}s"),
    }
}

/// Decodes text by BOM, then UTF-8, then Windows-1252. Returns the encoding for saving it back.
pub fn decode_text(b: &[u8]) -> (String, &'static encoding_rs::Encoding, bool) {
    if let Some((enc, n)) = encoding_rs::Encoding::for_bom(b) {
        return (enc.decode_without_bom_handling(&b[n..]).0.into_owned(), enc, true);
    }
    match std::str::from_utf8(b) {
        Ok(s) => (s.into(), encoding_rs::UTF_8, false),
        Err(_) => (encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0.into_owned(), encoding_rs::WINDOWS_1252, false),
    }
}
/// `None` when the text has characters the encoding cannot store.
pub fn encode_text(s: &str, enc: &'static encoding_rs::Encoding, bom: bool) -> Option<Vec<u8>> {
    let utf16 = |le: bool| -> Vec<u8> { s.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }).collect() };
    if enc == encoding_rs::UTF_16LE {
        return Some([&[0xFF, 0xFE][..], &utf16(true)].concat());
    }
    if enc == encoding_rs::UTF_16BE {
        return Some([&[0xFE, 0xFF][..], &utf16(false)].concat());
    }
    let (out, _, lossy) = enc.encode(s);
    if lossy {
        return None;
    }
    Some(if bom { [&[0xEF, 0xBB, 0xBF][..], &out].concat() } else { out.into_owned() })
}
/// Same heuristic as the Java text viewer: a NUL in the first block means binary.
pub fn looks_binary(b: &[u8]) -> bool {
    if encoding_rs::Encoding::for_bom(b).is_some() {
        return false;
    }
    b[..b.len().min(8192)].contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        assert_eq!(size_short(1023), "1023 b");
        assert_eq!(size_short(1536), "1.5 KB");
        assert_eq!(size_short(10240), "10 KB");
        assert_eq!(size_short(1 << 30), "1.0 GB");
        assert_eq!(size_column(5, true), "1 KB");
        assert_eq!(size_column(1234567, false), "1,234,567");
        assert_eq!(size_short(u64::MAX), "16384 PB".replace("16384", "16383"));
    }
    #[test]
    fn dates() {
        let t = parse_date("2024-02-29 13:45:10").unwrap();
        assert_eq!(local_parts(t), [2024, 2, 29, 13, 45, 10]);
        assert!(parse_date("2023-02-29 00:00").is_none());
        assert_eq!(utc_compact(0), "19700101000000");
        assert_eq!(utc_compact(-1000), "19691231235959");
        assert_eq!(format_date(t, "%m/%d/%y %I:%M %p"), "02/29/24 01:45 PM");
        assert_eq!(format_date(t, "%!"), "%!");
    }
    #[test]
    fn text_roundtrip() {
        for b in [&b"h\xc3\xa9"[..], b"caf\xe9", b"\xff\xfeh\0i\0", b"\xef\xbb\xbfx"] {
            let (s, e, bom) = decode_text(b);
            assert_eq!(encode_text(&s, e, bom).unwrap(), b);
        }
        assert!(encode_text("日本", encoding_rs::WINDOWS_1252, false).is_none());
    }
}
