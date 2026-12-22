//! Preferences, bookmarks, window state and saved passwords.
use crate::sort::{Column, Sort};
use crate::vfs::{home_dir, url::Url};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub fn dir() -> PathBuf {
    let d = std::env::var_os("RUSTCOMMANDER_HOME").map(PathBuf::from)
        .unwrap_or_else(|| {
            let env = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
            if cfg!(target_os = "macos") {
                home_dir().join("Library/Application Support/RustCommander")
            } else if cfg!(windows) {
                env("APPDATA").unwrap_or_else(home_dir).join("RustCommander")
            } else {
                env("XDG_CONFIG_HOME").unwrap_or_else(|| home_dir().join(".config")).join("rustcommander")
            }
        });
    let _ = std::fs::create_dir_all(&d);
    d
}
/// The Java app's settings. Only ever read.
pub fn java_dir() -> PathBuf {
    std::env::var_os("MUCOMMANDER_JAVA_HOME").map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(if cfg!(target_os = "macos") { "Library/Preferences/muCommander" } else { ".mucommander" }))
}

/// Replaces the file in one step, so a crash cannot leave half a settings file behind.
pub fn save_atomic(p: &Path, data: &[u8], private: bool) -> io::Result<()> {
    use std::io::Write;
    let tmp = p.with_file_name(crate::vfs::temp_name());
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, if private { 0o600 } else { 0o644 });
    // On Windows the user's profile is private already.
    let _ = private;
    let r = o.open(&tmp)
        .and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, p));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TabState {
    pub path: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub title: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelState {
    pub tabs: Vec<TabState>,
    pub current: usize,
    pub sort: Sort,
    pub columns: Vec<Column>,
    pub tree: bool,
}
impl Default for PanelState {
    fn default() -> Self {
        PanelState { tabs: vec![], current: 0, sort: Sort { by: Column::Name, asc: true }, columns: vec![Column::Extension, Column::Name, Column::Size, Column::Date], tree: false }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Empty = the system language.
    pub language: String,
    /// strftime pattern
    pub date_format: String,
    pub compact_size: bool,
    pub confirm_quit: bool,
    pub show_hidden: bool,
    pub show_ds_store: bool,
    pub show_system_folders: bool,
    pub folders_first: bool,
    pub show_parent: bool,
    pub natural_sort: bool,
    pub cd_follows_symlinks: bool,
    pub auto_size_columns: bool,
    pub always_show_tabs: bool,
    pub quick_search_timeout: u32,
    pub toolbar: bool,
    pub status_bar: bool,
    pub command_bar: bool,
    pub split_horizontal: bool,
    pub single_panel: bool,
    pub theme: String,
    /// Seconds between checks for changed folders, 0 = never.
    pub refresh_period: u32,
    pub close_progress_when_done: bool,
    /// "last" or "custom"
    pub startup: String,
    pub startup_left: String,
    pub startup_right: String,
    pub terminal: String,
    pub shell: String,
    pub keys: BTreeMap<String, [String; 2]>,
    pub left: PanelState,
    pub right: PanelState,
    pub window: Option<[f64; 4]>,
    pub recent: Vec<String>,
    pub recent_files: Vec<String>,
}
impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            language: "".into(), date_format: "%m/%d/%y %I:%M %p".into(), compact_size: true, confirm_quit: true, show_hidden: false,
            show_ds_store: true, show_system_folders: true, folders_first: true, show_parent: true, natural_sort: true, cd_follows_symlinks: false,
            auto_size_columns: true, always_show_tabs: false, quick_search_timeout: 2, toolbar: true, status_bar: true, command_bar: true,
            split_horizontal: false, single_panel: false, theme: "Native".into(), refresh_period: 3, close_progress_when_done: true,
            startup: "last".into(), startup_left: "".into(), startup_right: "".into(), terminal: "Terminal".into(), shell: "".into(),
            keys: BTreeMap::new(), left: Default::default(), right: Default::default(), window: None, recent: vec![], recent_files: vec![],
        }
    }
}

/// `MM/dd/yy` + `hh:mm a` → strftime
pub fn java_date_format(f: &str) -> String {
    [("yyyy", "%Y"), ("yy", "%y"), ("MM", "%m"), ("dd", "%d"), ("HH", "%H"), ("hh", "%I"), ("mm", "%M"), ("ss", "%S"), ("a", "%p")]
        .iter().fold(f.to_string(), |s, (j, c)| s.replace(j, c))
}

impl Prefs {
    pub fn load() -> Prefs {
        let p = dir().join("preferences.json");
        match std::fs::read_to_string(&p) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                // Keep what we could not read instead of silently overwriting it on exit.
                eprintln!("{}: {e}", p.display());
                let _ = std::fs::rename(&p, p.with_extension("json.broken"));
                Prefs::default()
            }),
            Err(_) => std::fs::read_to_string(java_dir().join("preferences.xml")).map(|x| Prefs::from_java(&x)).unwrap_or_default(),
        }
    }
    pub fn save(&self) -> io::Result<()> {
        save_atomic(&dir().join("preferences.json"), &serde_json::to_vec_pretty(self)?, false)
    }
    /// First start: take over what a user of the Java app has already chosen.
    pub fn from_java(xml: &str) -> Prefs {
        let mut p = Prefs::default();
        let Ok(d) = roxmltree::Document::parse(xml) else { return p };
        let get = |path: &str| -> Option<String> {
            let mut n = d.root_element();
            for part in path.split('.') {
                n = n.children().find(|c| c.tag_name().name() == part)?;
            }
            Some(n.text()?.trim().to_string()).filter(|s| !s.is_empty())
        };
        let flag = |path: &str, to: &mut bool| {
            if let Some(v) = get(path) {
                *to = v == "true"
            }
        };
        flag("display_compact_file_size", &mut p.compact_size);
        flag("quit_confirmation", &mut p.confirm_quit);
        flag("file_table.show_hidden_files", &mut p.show_hidden);
        flag("file_table.show_ds_store_files", &mut p.show_ds_store);
        flag("file_table.show_system_folders", &mut p.show_system_folders);
        flag("file_table.show_folders_first", &mut p.folders_first);
        flag("file_table.show_parent_folder", &mut p.show_parent);
        flag("file_table.cd_follows_symlinks", &mut p.cd_follows_symlinks);
        flag("file_table.auto_size_columns", &mut p.auto_size_columns);
        flag("file_table.show_single_tab_header", &mut p.always_show_tabs);
        flag("toolbar.visible", &mut p.toolbar);
        flag("status_bar.visible", &mut p.status_bar);
        flag("command_bar.visible", &mut p.command_bar);
        let mut lexicographic = false;
        flag("lexicographic_order_of_files", &mut lexicographic);
        p.natural_sort = !lexicographic;
        if let Some(l) = get("language") {
            p.language = l.replace('-', "_");
        }
        if let (Some(d), Some(t)) = (get("date_format"), get("time_format")) {
            let sep = get("date_separator").unwrap_or("/".into());
            p.date_format = java_date_format(&format!("{} {t}", d.replace('/', &sep)));
        }
        if let (Some(ty), Some(n)) = (get("theme.type"), get("theme.path"))
            && ty != "user"
        {
            // Built-in themes are stored without spaces here.
            let n = n.replace(' ', "");
            if crate::theme::available().contains(&n) {
                p.theme = n;
            }
        }
        p
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub name: String,
    pub location: String,
}
/// Same file format as the Java app.
pub fn parse_bookmarks(xml: &str) -> Vec<Bookmark> {
    let Ok(d) = roxmltree::Document::parse(xml) else { return vec![] };
    d.root_element().children().filter(|c| c.tag_name().name() == "bookmark").filter_map(|b| {
        let get = |t: &str| b.children().find(|c| c.tag_name().name() == t).and_then(|c| c.text()).map(|s| s.trim().to_string());
        Some(Bookmark { name: get("name")?, location: get("location").or_else(|| get("url"))? })
    }).collect()
}
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
pub fn load_bookmarks() -> Vec<Bookmark> {
    let own = std::fs::read_to_string(dir().join("bookmarks.xml"));
    own.or_else(|_| std::fs::read_to_string(java_dir().join("bookmarks.xml"))).map(|x| parse_bookmarks(&x)).unwrap_or_default()
}
pub fn save_bookmarks(b: &[Bookmark]) -> io::Result<()> {
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<bookmarks version=\"rs\">\n");
    for b in b {
        x += &format!("    <bookmark>\n        <name>{}</name>\n        <location>{}</location>\n    </bookmark>\n", xml_escape(&b.name), xml_escape(&b.location));
    }
    save_atomic(&dir().join("bookmarks.xml"), (x + "</bookmarks>\n").as_bytes(), true)
}

/// Saved servers: the list is a plain file, the secrets are in the login Keychain. Only macOS has them.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    servers: Vec<String>,
}
#[cfg(target_os = "macos")]
mod secrets {
    use security_framework::passwords as p;
    const SERVICE: &str = "RustCommander";
    pub fn set(account: &str, secret: &[u8]) -> std::io::Result<()> {
        p::set_generic_password(SERVICE, account, secret).map_err(std::io::Error::other)
    }
    pub fn get(account: &str) -> Option<Vec<u8>> {
        p::get_generic_password(SERVICE, account).ok()
    }
    pub fn delete(account: &str) {
        let _ = p::delete_generic_password(SERVICE, account);
    }
}
// ponytail: passwords are asked for each time; the `keyring` crate if that gets tiresome.
#[cfg(not(target_os = "macos"))]
mod secrets {
    pub fn set(_: &str, _: &[u8]) -> std::io::Result<()> {
        crate::vfs::unsupported()
    }
    pub fn get(_: &str) -> Option<Vec<u8>> {
        None
    }
    pub fn delete(_: &str) {}
}

pub fn servers() -> Vec<String> {
    std::fs::read(dir().join("servers.json")).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok()).unwrap_or_default().servers
}
fn save_servers(servers: Vec<String>) -> io::Result<()> {
    save_atomic(&dir().join("servers.json"), &serde_json::to_vec_pretty(&Saved { servers })?, true)
}
fn is_secret(k: &str) -> bool {
    crate::vfs::url::SECRET_OPTS.contains(&k)
}
pub fn save_credentials(u: &Url) -> io::Result<()> {
    let mut s: Vec<(String, String)> = u.opts.iter().filter(|(k, _)| is_secret(k)).cloned().collect();
    s.push((String::new(), u.password.clone()));
    secrets::set(&u.base(), &serde_json::to_vec(&s)?)?;
    let mut v = servers();
    v.retain(|x| Url::parse(x).map(|x| x.base()).ok() != Some(u.base()));
    v.insert(0, u.to_public());
    save_servers(v)
}
pub fn forget_credentials(url: &str) -> io::Result<()> {
    if let Ok(u) = Url::parse(url) {
        secrets::delete(&u.base());
    }
    save_servers(servers().into_iter().filter(|s| s != url).collect())
}
/// Fills in the password and options saved for this server, if there are any.
pub fn with_credentials(mut u: Url) -> Url {
    if !u.password.is_empty() {
        return u;
    }
    let same = |s: &Url| s.scheme == u.scheme && s.host == u.host && s.port == u.port && (u.user.is_empty() || s.user == u.user);
    let Some(s) = servers().iter().filter_map(|s| Url::parse(s).ok()).find(same) else { return u };
    u.user = s.user.clone();
    for o in &s.opts {
        if !u.opts.iter().any(|x| x.0 == o.0) {
            u.opts.push(o.clone());
        }
    }
    if let Some(b) = secrets::get(&s.base())
        && let Ok(v) = serde_json::from_slice::<Vec<(String, String)>>(&b)
    {
        for (k, val) in v {
            if k.is_empty() {
                u.password = val;
            } else if !u.opts.iter().any(|x| x.0 == k) {
                u.opts.push((k, val));
            }
        }
    }
    u
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bookmarks_roundtrip() {
        let x = "<bookmarks><bookmark><name>a &amp; b</name><location>sftp://h/x</location></bookmark><bookmark><name>n</name></bookmark></bookmarks>";
        assert_eq!(parse_bookmarks(x), [Bookmark { name: "a & b".into(), location: "sftp://h/x".into() }]);
        assert_eq!(xml_escape("<a&b>"), "&lt;a&amp;b&gt;");
        assert!(parse_bookmarks("junk").is_empty());
    }
    #[test]
    fn java_preferences() {
        let p = Prefs::from_java("<preferences><file_table><show_hidden_files>true</show_hidden_files></file_table><date_format>dd/MM/yyyy</date_format><date_separator>.</date_separator><time_format>HH:mm</time_format><theme><type>predefined</type><path>Retro Commander</path></theme></preferences>");
        assert!(p.show_hidden && p.toolbar);
        assert_eq!(p.date_format, "%d.%m.%Y %H:%M");
        assert_eq!(p.theme, "RetroCommander");
    }
    #[test]
    fn old_settings_files_still_load() {
        let p: Prefs = serde_json::from_str(r#"{"show_hidden":true,"unknown":1,"left":{"tabs":[{"path":"/x"}]}}"#).unwrap();
        assert!(p.show_hidden && p.left.tabs[0].path == "/x" && p.left.columns.len() == 4);
    }
}
