//! Small formatting helpers that follow the Java app's output.
use std::ffi::CString;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn tm(ms: i64, utc: bool) -> libc::tm {
    unsafe {
        let t = ms.div_euclid(1000) as libc::time_t;
        let mut out: libc::tm = std::mem::zeroed();
        if utc { libc::gmtime_r(&t, &mut out) } else { libc::localtime_r(&t, &mut out) };
        out
    }
}
fn strftime(fmt: &str, tm: &libc::tm) -> String {
    let Ok(f) = CString::new(fmt) else { return String::new() };
    let mut buf = [0u8; 256];
    let n = unsafe { libc::strftime(buf.as_mut_ptr().cast(), buf.len(), f.as_ptr(), tm) };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}
/// `fmt` is a strftime pattern, applied in local time.
pub fn format_date(ms: i64, fmt: &str) -> String {
    strftime(fmt, &tm(ms, false))
}
pub fn utc_compact(ms: i64) -> String {
    strftime("%Y%m%d%H%M%S", &tm(ms, true))
}
/// (year, month, day, hour, minute, second) in local time.
pub fn local_parts(ms: i64) -> [i32; 6] {
    let t = tm(ms, false);
    [t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec]
}
/// Parses `YYYY-MM-DD HH:MM[:SS]` as local time.
pub fn parse_date(s: &str) -> Option<i64> {
    let n: Vec<i32> = s.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let [y, mo, d, h, mi, rest @ ..] = n.as_slice() else { return None };
    let sec = rest.first().copied().unwrap_or(0);
    unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        (t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec, t.tm_isdst) = (y - 1900, mo - 1, *d, *h, *mi, sec, -1);
        let r = libc::mktime(&mut t);
        // mktime silently turns Feb 31 into March; refuse instead.
        (r != -1 && t.tm_mday == *d && t.tm_mon == mo - 1 && t.tm_hour == *h && t.tm_min == *mi).then_some(r as i64 * 1000)
    }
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
