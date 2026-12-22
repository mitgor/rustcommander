//! Key events → the names used by the keymap.
use super::*;

pub fn name(e: &NSEvent) -> String {
    let m = e.modifierFlags();
    let mut s = String::new();
    for (f, n) in [
        (NSEventModifierFlags::Control, "CTRL+"), (NSEventModifierFlags::Option, "ALT+"),
        (NSEventModifierFlags::Shift, "SHIFT+"), (NSEventModifierFlags::Command, "CMD+"),
    ] {
        if m.contains(f) {
            s += n;
        }
    }
    let code = e.keyCode();
    if let Some(n) = special(code) {
        return s + n;
    }
    // The key as printed on the keyboard: no shift, but the user's layout.
    let c = e.charactersByApplyingModifiers(NSEventModifierFlags::empty()).map(|c| c.to_string().to_uppercase()).unwrap_or_default();
    // On e.g. a Russian layout Cmd+C arrives as Cmd+С; shortcuts then go by key position.
    if c.is_ascii() && !c.is_empty() { s + &c } else { s + us(code).map(String::from).unwrap_or(c).as_str() }
}

const SPECIAL: [(u16, &str); 38] = [
    (36, "ENTER"), (76, "ENTER"), (51, "BACKSPACE"), (117, "DELETE"), (53, "ESCAPE"), (48, "TAB"), (49, "SPACE"), (123, "LEFT"),
    (124, "RIGHT"), (125, "DOWN"), (126, "UP"), (115, "HOME"), (119, "END"), (116, "PAGEUP"), (121, "PAGEDOWN"), (114, "INSERT"),
    (122, "F1"), (120, "F2"), (99, "F3"), (118, "F4"), (96, "F5"), (97, "F6"), (98, "F7"), (100, "F8"), (101, "F9"), (109, "F10"),
    (103, "F11"), (111, "F12"), (105, "F13"), (107, "F14"), (113, "F15"), (106, "F16"), (64, "F17"), (79, "F18"), (80, "F19"),
    (69, "KP+"), (78, "KP-"), (67, "KP*"),
];
fn special(code: u16) -> Option<&'static str> {
    SPECIAL.iter().find(|x| x.0 == code).map(|x| x.1)
}
const US: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
fn us(code: u16) -> Option<char> {
    US.chars().nth(code as usize).filter(|c| *c != '\0').map(|c| c.to_ascii_uppercase())
}
/// Key code and typed characters for a key name (test scripts).
pub fn code(name: &str) -> Option<u16> {
    SPECIAL.iter().find(|x| x.1 == name).map(|x| x.0).or_else(|| US.chars().position(|c| c.to_ascii_uppercase().to_string() == name).map(|i| i as u16))
}

/// Menu representation, only for shortcuts a menu may own without stealing keys from text fields.
pub fn equivalent(k: &str) -> Option<(String, NSEventModifierFlags)> {
    let mut rest = k;
    let mut m = NSEventModifierFlags::empty();
    for (n, f) in [
        ("CTRL+", NSEventModifierFlags::Control), ("ALT+", NSEventModifierFlags::Option),
        ("SHIFT+", NSEventModifierFlags::Shift), ("CMD+", NSEventModifierFlags::Command),
    ] {
        if rest.len() > n.len() && rest.starts_with(n) {
            m |= f;
            rest = &rest[n.len()..];
        }
    }
    let uni = |c: u32| char::from_u32(c).unwrap().to_string();
    let c = match rest {
        "ENTER" => "\r".into(),
        "BACKSPACE" => "\u{8}".into(),
        "DELETE" => uni(0xF728),
        "TAB" => "\t".into(),
        "SPACE" => " ".into(),
        "UP" => uni(0xF700),
        "DOWN" => uni(0xF701),
        "LEFT" => uni(0xF702),
        "RIGHT" => uni(0xF703),
        "HOME" => uni(0xF729),
        "END" => uni(0xF72B),
        "PAGEUP" => uni(0xF72C),
        "PAGEDOWN" => uni(0xF72D),
        "" | "ESCAPE" | "INSERT" => return None,
        r if r.starts_with("KP") => return None,
        r if r.len() > 1 && r.starts_with('F') => uni(0xF704 + r[1..].parse::<u32>().ok()? - 1),
        r => r.to_lowercase(),
    };
    let f_key = rest.len() > 1 && rest.starts_with('F');
    (f_key || m.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control | NSEventModifierFlags::Option)).then_some((c, m))
}

#[test]
fn us_positions() {
    for (c, k) in [(0, 'A'), (8, 'C'), (12, 'Q'), (13, 'W'), (24, '='), (27, '-'), (33, '['), (30, ']'), (42, '\\'), (45, 'N'), (47, '.'), (35, 'P'), (38, 'J'), (50, '\0')] {
        assert_eq!(us(c).unwrap_or('\0'), k, "{c}");
    }
}
