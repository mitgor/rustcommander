//! muCommander's dictionaries, unchanged; only the app's name is replaced. Values may refer to others with `$[key]`; `{0}` are arguments.
use std::collections::HashMap;
use std::sync::OnceLock;

const BASE: &str = include_str!("../assets/lang/dictionary.properties");
/// (code, own name, dictionary)
pub const LANGUAGES: &[(&str, &str, &str)] = &[
    ("ar", "العربية", include_str!("../assets/lang/dictionary_ar.properties")),
    ("be", "Беларуская", include_str!("../assets/lang/dictionary_be.properties")),
    ("ca", "Català", include_str!("../assets/lang/dictionary_ca.properties")),
    ("cs", "Čeština", include_str!("../assets/lang/dictionary_cs.properties")),
    ("da", "Dansk", include_str!("../assets/lang/dictionary_da.properties")),
    ("de", "Deutsch", include_str!("../assets/lang/dictionary_de.properties")),
    ("en", "English", include_str!("../assets/lang/dictionary_en.properties")),
    ("en_GB", "English (UK)", include_str!("../assets/lang/dictionary_en_GB.properties")),
    ("es", "Español", include_str!("../assets/lang/dictionary_es.properties")),
    ("fr", "Français", include_str!("../assets/lang/dictionary_fr.properties")),
    ("hu", "Magyar", include_str!("../assets/lang/dictionary_hu.properties")),
    ("it", "Italiano", include_str!("../assets/lang/dictionary_it.properties")),
    ("ja", "日本語", include_str!("../assets/lang/dictionary_ja.properties")),
    ("ko", "한국어", include_str!("../assets/lang/dictionary_ko.properties")),
    ("nb", "Norsk bokmål", include_str!("../assets/lang/dictionary_nb.properties")),
    ("nl", "Nederlands", include_str!("../assets/lang/dictionary_nl.properties")),
    ("pl", "Polski", include_str!("../assets/lang/dictionary_pl.properties")),
    ("pt_BR", "Português (Brasil)", include_str!("../assets/lang/dictionary_pt_BR.properties")),
    ("ro", "Română", include_str!("../assets/lang/dictionary_ro.properties")),
    ("ru", "Русский", include_str!("../assets/lang/dictionary_ru.properties")),
    ("sk", "Slovenčina", include_str!("../assets/lang/dictionary_sk.properties")),
    ("sl", "Slovenščina", include_str!("../assets/lang/dictionary_sl.properties")),
    ("sv", "Svenska", include_str!("../assets/lang/dictionary_sv.properties")),
    ("tr", "Türkçe", include_str!("../assets/lang/dictionary_tr.properties")),
    ("uk", "Українська", include_str!("../assets/lang/dictionary_uk.properties")),
    ("zh_CN", "简体中文", include_str!("../assets/lang/dictionary_zh_CN.properties")),
    ("zh_TW", "繁體中文", include_str!("../assets/lang/dictionary_zh_TW.properties")),
];

type Dict = HashMap<String, String>;
static DICT: OnceLock<Dict> = OnceLock::new();

fn unescape(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('n') => o.push('\n'),
            Some('t') => o.push('\t'),
            Some('u') => {
                let h: String = it.by_ref().take(4).collect();
                o.extend(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32));
            }
            Some(c) => o.push(c),
            None => {}
        }
    }
    // MessageFormat quoting
    o.replace("''", "'")
}
fn load(d: &mut Dict, text: &str) {
    for l in text.lines() {
        let l = l.trim_start_matches('\u{feff}').trim();
        if l.starts_with(['#', '!']) {
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            let v = unescape(v.trim()).replace("muCommander", "RustCommander");
            if !v.is_empty() {
                d.insert(k.trim().into(), v);
            }
        }
    }
}
fn expand(d: &Dict, v: &str, depth: u8) -> String {
    let Some(i) = v.find("$[").filter(|_| depth < 8) else { return v.into() };
    let Some(j) = v[i..].find(']') else { return v.into() };
    let key = &v[i + 2..i + j];
    let inner = d.get(key).map(|x| expand(d, x, depth + 1)).unwrap_or_else(|| key.into());
    format!("{}{inner}{}", &v[..i], expand(d, &v[i + j + 1..], depth + 1))
}
fn build(lang: &str) -> Dict {
    let mut d = Dict::new();
    load(&mut d, BASE);
    // English has a few keys the base dictionary lacks.
    load(&mut d, LANGUAGES.iter().find(|l| l.0 == "en").unwrap().2);
    // `pt-BR`, `pt_BR.UTF-8` and plain `pt` all mean the Brazilian dictionary.
    let want = lang.split(['.', '@']).next().unwrap_or("").replace('-', "_").to_lowercase();
    let base = want.split('_').next().unwrap_or("");
    let hit = |f: &dyn Fn(&str) -> bool| LANGUAGES.iter().find(|(c, ..)| f(&c.to_lowercase()));
    let traditional = ["zh_hant", "zh_hk", "zh_mo"].iter().any(|p| want.starts_with(p));
    let found = hit(&|c| c == want)
        .or_else(|| hit(&|c| traditional && c == "zh_tw"))
        .or_else(|| hit(&|c| c == base))
        .or_else(|| hit(&|c| !base.is_empty() && c.split('_').next() == Some(base)));
    if let Some((.., text)) = found {
        load(&mut d, text);
    }
    d.iter().map(|(k, v)| (k.clone(), expand(&d, v, 0))).collect()
}

/// Has to be called before the first `tr`; later calls have no effect (as in Java, a restart is needed).
pub fn init(lang: &str) {
    let _ = DICT.set(build(lang));
}
pub fn try_tr(key: &str) -> Option<String> {
    DICT.get_or_init(|| build("en")).get(key).cloned()
}
pub fn tr(key: &str) -> String {
    try_tr(key).unwrap_or_else(|| key.into())
}
pub fn fmt(key: &str, args: &[&str]) -> String {
    args.iter().enumerate().fold(tr(key), |s, (i, a)| s.replace(&format!("{{{i}}}"), a))
}

#[test]
fn dictionaries() {
    let en = build("en-US");
    assert_eq!(en["dont_save"], "Don't save");
    assert_eq!(en["Copy.label"], "Copy");
    assert_eq!(en["ShowAbout.label"], "About RustCommander");
    assert_eq!(en["server_connect_dialog.dropbox.sign_in"], "Sign in with Dropbox");
    assert_eq!(en["duration.infinite"], "\u{221e}");
    for (c, ..) in LANGUAGES {
        let d = build(c);
        assert!(en.keys().all(|k| d.contains_key(k)), "{c}");
        assert!(!d["file_menu"].is_empty());
    }
    assert_ne!(build("de_DE.UTF-8")["cancel"], en["cancel"]);
    assert_eq!(build("zh-Hant-TW")["cancel"], build("zh_TW")["cancel"]);
    assert_eq!(build("pt")["cancel"], build("pt_BR")["cancel"]);
    assert_eq!(build("xx")["cancel"], "Cancel");
}
