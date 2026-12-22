//! Reads the Java app's theme XML. A colour the theme does not set stays `None`: the UI then uses
//! the matching system colour, which is how the "Native" theme follows light and dark mode.
use std::collections::HashMap;
use std::path::PathBuf;

pub const BUILTIN: [(&str, &str); 6] = [
    ("Native", include_str!("../assets/themes/Native.xml")),
    ("ClassicCommander", include_str!("../assets/themes/ClassicCommander.xml")),
    ("RetroCommander", include_str!("../assets/themes/RetroCommander.xml")),
    ("SolarizedDark", include_str!("../assets/themes/SolarizedDark.xml")),
    ("SolarizedLight", include_str!("../assets/themes/SolarizedLight.xml")),
    ("Striped", include_str!("../assets/themes/Striped.xml")),
];

/// 0xRRGGBBAA
pub type Rgba = u32;

#[derive(Default, Clone, Debug)]
pub struct Theme {
    pub name: String,
    /// `file_table/folder/normal/foreground` → colour
    colors: HashMap<String, Rgba>,
    /// `file_table` → (families, size)
    fonts: HashMap<String, (Vec<String>, f64)>,
}

impl Theme {
    pub fn parse(name: &str, xml: &str) -> Result<Theme, String> {
        fn walk(n: roxmltree::Node, path: &str, t: &mut Theme) {
            for c in n.children().filter(|c| c.is_element()) {
                let tag = c.tag_name().name();
                let p = if path.is_empty() { tag.to_string() } else { format!("{path}/{tag}") };
                if tag == "font" {
                    let fam = c.attribute("family").unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    let size = c.attribute("size").and_then(|s| s.trim().parse().ok()).unwrap_or(12.0);
                    t.fonts.insert(path.into(), (fam, size));
                } else if let Some(rgb) = c.attribute("color").and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok()) {
                    let a = c.attribute("alpha").and_then(|s| u32::from_str_radix(s, 16).ok()).unwrap_or(0xff);
                    t.colors.insert(p, rgb << 8 | a & 0xff);
                } else {
                    walk(c, &p, t);
                }
            }
        }
        let d = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
        if d.root_element().tag_name().name() != "theme" {
            return Err("Not a muCommander theme".into());
        }
        let mut t = Theme { name: name.into(), ..Default::default() };
        walk(d.root_element(), "", &mut t);
        Ok(t)
    }
    pub fn color(&self, path: &str) -> Option<Rgba> {
        self.colors.get(path).copied()
    }
    pub fn font(&self, section: &str) -> Option<&(Vec<String>, f64)> {
        self.fonts.get(section)
    }
}

pub fn dir() -> PathBuf {
    crate::conf::dir().join("themes")
}
/// Built-in, own and (read-only) the Java app's themes: name → where from.
pub fn available() -> Vec<String> {
    let mut v: Vec<String> = BUILTIN.iter().map(|b| b.0.to_string()).collect();
    for d in [dir(), crate::conf::java_dir().join("themes")] {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if let Some(n) = e.file_name().to_string_lossy().strip_suffix(".xml")
                && !v.iter().any(|x| x == n)
            {
                v.push(n.into());
            }
        }
    }
    v
}
pub fn load(name: &str) -> Theme {
    if let Some(b) = BUILTIN.iter().find(|b| b.0 == name) {
        return Theme::parse(b.0, b.1).expect("built-in theme");
    }
    [dir(), crate::conf::java_dir().join("themes")].iter()
        .find_map(|d| std::fs::read_to_string(d.join(format!("{name}.xml"))).ok())
        .and_then(|x| Theme::parse(name, &x).ok())
        .unwrap_or_else(|| load("Native"))
}

#[test]
fn themes() {
    for (n, x) in BUILTIN {
        Theme::parse(n, x).unwrap();
    }
    let t = load("ClassicCommander");
    assert_eq!(t.color("file_table/selected/background"), Some(0x3875d7ff));
    assert_eq!(t.color("file_table/folder/selected/foreground"), Some(0xffffffff));
    assert_eq!(t.color("location_bar/progress"), Some(0x3875d740));
    assert_eq!(t.font("file_table").unwrap().1, 12.0);
    assert!(load("Native").color("file_table/normal/background").is_none());
    assert!(Theme::parse("x", "<a/>").is_err());
}

/// Every kind of file must stay readable on every row colour it can appear on.
#[test]
fn readable() {
    fn light(c: Rgba) -> f64 {
        let f = |s: u32| {
            let v = (c >> s & 0xff) as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(24) + 0.7152 * f(16) + 0.0722 * f(8)
    }
    let mut bad = vec![];
    for (n, x) in BUILTIN {
        let t = Theme::parse(n, x).unwrap();
        let mut check = |fg: String, bg: &str, min: f64| {
            if let (Some(f), Some(b)) = (t.color(&fg), t.color(bg)) {
                let (f, b) = (light(f), light(b));
                let c = (f.max(b) + 0.05) / (f.min(b) + 0.05);
                if c < min {
                    bad.push(format!("{n}: {fg} on {bg}: {c:.1}"));
                }
            }
        };
        for kind in ["file", "folder", "archive", "symlink", "marked", "hidden"] {
            for (state, rows) in [("normal", &["normal", "alternate"][..]), ("selected", &["selected"])] {
                for r in rows {
                    for a in ["", "inactive_"] {
                        // Hidden files are meant to stand back.
                        let min = if kind == "hidden" { 2.8 } else { 3.5 };
                        check(format!("file_table/{kind}/{state}/{a}foreground"), &format!("file_table/{r}/{a}background"), min);
                    }
                }
            }
        }
        for bar in ["location_bar/normal", "status_bar", "editor/normal"] {
            check(format!("{bar}/foreground"), &format!("{bar}/background"), 4.5);
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
