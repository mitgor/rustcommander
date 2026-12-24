//! Virtual file system: everything a panel can show is an `Fs` plus a path inside it (`Loc`).
pub mod archive;
pub mod dal;
pub mod ftp;
pub mod libarchive;
pub mod local;
pub mod mount;
pub mod sftp;
pub mod url;

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// True for directories and for symlinks that point to one.
    pub dir: bool,
    pub link: bool,
    pub size: Option<u64>,
    /// Milliseconds since the epoch.
    pub mtime: Option<i64>,
    /// Permission bits only (`& 0o7777`).
    pub mode: Option<u32>,
    pub owner: Option<Arc<str>>,
    pub group: Option<Arc<str>>,
    pub hidden: bool,
}

impl Entry {
    pub fn new(name: impl Into<String>, dir: bool) -> Self {
        let name = name.into();
        let hidden = name.starts_with('.');
        Entry { name, dir, link: false, size: None, mtime: None, mode: None, owner: None, group: None, hidden }
    }
    /// Extension as Java's `AbstractFile.getExtension`: text after the last dot, not for `.name` files.
    pub fn ext(&self) -> &str {
        ext_of(&self.name)
    }
    pub fn is_archive(&self) -> bool {
        !self.dir && archive::Kind::of(&self.name).is_some()
    }
    /// `-rwxr-xr-x` style string.
    pub fn perm_string(&self) -> String {
        let t = if self.link { 'l' } else if self.dir { 'd' } else { '-' };
        let mut s = String::from(t);
        match self.mode {
            None => s.push_str("---------"),
            Some(m) => {
                for i in (0..9).rev() {
                    s.push(if m >> i & 1 == 1 { ['x', 'w', 'r'][i % 3] } else { '-' });
                }
            }
        }
        s
    }
}

pub fn ext_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i + 1..],
        _ => "",
    }
}
pub fn stem_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// A write stream whose success is only known after `finish`.
pub trait Sink: Write + Send {
    fn finish(self: Box<Self>) -> io::Result<()>;
}
impl Sink for std::fs::File {
    fn finish(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
}

pub fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Operation not supported here"))
}

/// Paths are absolute, `/`-separated, without a trailing slash (the root is `/`).
#[allow(unused_variables)]
pub trait Fs: Send + Sync {
    /// Prefix that makes a path of this file system globally unique; empty for local files.
    fn base(&self) -> String;
    fn list(&self, path: &str) -> io::Result<Vec<Entry>>;
    fn stat(&self, path: &str) -> io::Result<Entry>;
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>>;
    /// Creates or truncates; with `append` continues an existing file.
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        unsupported()
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        unsupported()
    }
    /// Removes a file, a symlink or an *empty* directory.
    fn remove(&self, path: &str, dir: bool) -> io::Result<()> {
        unsupported()
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        unsupported()
    }
    fn set_mtime(&self, path: &str, ms: i64) -> io::Result<()> {
        unsupported()
    }
    fn set_mode(&self, path: &str, mode: u32) -> io::Result<()> {
        unsupported()
    }
    fn read_link(&self, path: &str) -> io::Result<String> {
        unsupported()
    }
    fn symlink(&self, target: &str, path: &str) -> io::Result<()> {
        unsupported()
    }
    fn writable(&self) -> bool {
        true
    }
    /// `write` changes the file while it runs, so whole files have to go through `Loc::store`.
    fn in_place(&self) -> bool {
        false
    }
    /// How many files to copy at the same time; more than one only where that is faster.
    fn at_once(&self) -> usize {
        1
    }
    /// Copies a file within this file system without its contents coming here. Replaces `to`.
    /// Ends early, with an error, once `stop` says so.
    fn copy(&self, from: &str, to: &str, size: u64, stop: &dyn Fn() -> bool) -> io::Result<()> {
        unsupported()
    }
    /// Absolute path with every link followed; `None` when it can't be told.
    fn real_path(&self, path: &str) -> Option<String> {
        None
    }
    fn local_path(&self, path: &str) -> Option<PathBuf> {
        None
    }
    /// File systems that stage changes (archives) apply them here. No-op elsewhere.
    fn commit(&self) -> io::Result<()> {
        Ok(())
    }
    /// Drops staged changes.
    fn discard(&self) {}
    fn staged(&self) -> bool {
        false
    }
    fn set_password(&self, password: &str) {}
    /// The file this file system lives in, for archives.
    fn container(&self) -> Option<Loc> {
        None
    }
    /// (free, total) bytes.
    fn space(&self, path: &str) -> Option<(u64, u64)> {
        None
    }
}

/// For `Fs::at_once`.
pub const WORKERS: usize = 8;

/// Raised (inside an `io::Error`) when the user has to supply something before a retry can work.
#[derive(Debug, Clone)]
pub enum Need {
    Auth { url: String },
    HostKey { host: String, port: u16, fingerprint: String, key: String },
    Password { archive: String },
}
impl std::fmt::Display for Need {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Need::Auth { url } => write!(f, "Authentication required for {url}"),
            Need::HostKey { host, fingerprint, .. } => write!(f, "Unknown host key for {host}: {fingerprint}"),
            Need::Password { archive } => write!(f, "{archive} is encrypted: password missing or wrong"),
        }
    }
}
impl std::error::Error for Need {}
impl Need {
    pub fn err(self) -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, self)
    }
    pub fn of(e: &io::Error) -> Option<&Need> {
        e.get_ref()?.downcast_ref()
    }
}

#[derive(Clone)]
pub struct Loc {
    pub fs: Arc<dyn Fs>,
    pub path: String,
}

impl PartialEq for Loc {
    fn eq(&self, o: &Self) -> bool {
        self.path == o.path && self.fs.base() == o.fs.base()
    }
}
impl std::fmt::Debug for Loc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}

/// Collapses `//`, `.` and `..`; the result never climbs above `/`.
pub fn clean(path: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for c in path.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    format!("/{}", out.join("/"))
}

pub fn join(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
}
pub fn parent_of(path: &str) -> Option<&str> {
    if path == "/" {
        return None;
    }
    Some(match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    })
}

impl Loc {
    pub fn local(path: impl AsRef<str>) -> Loc {
        let p = path.as_ref();
        // `C:\dir` is called `/C:/dir` in here.
        Loc { fs: local::fs(), path: if cfg!(windows) { clean(&p.replace('\\', "/")) } else { clean(p) } }
    }
    pub fn display(&self) -> String {
        let base = self.fs.base();
        if base.is_empty() {
            // `C:/dir`, not `/C:/dir`.
            self.path.strip_prefix('/').filter(|p| cfg!(windows) && !p.is_empty()).unwrap_or(&self.path).into()
        } else if self.path == "/" && self.fs.container().is_some() {
            base
        } else if !base.contains("://") {
            base + &self.path
        } else {
            // Part of a URL: whatever is shown has to lead back here when parsed again.
            base + &self.path.replace('%', "%25").replace('?', "%3F").replace('#', "%23")
        }
    }
    pub fn name(&self) -> String {
        if self.path == "/" {
            return match self.fs.container() {
                Some(c) => c.name(),
                None if self.fs.base().is_empty() => "/".into(),
                None => self.fs.base(),
            };
        }
        self.path.rsplit('/').next().unwrap_or("").into()
    }
    pub fn join(&self, name: &str) -> Loc {
        Loc { fs: self.fs.clone(), path: join(&self.path, name) }
    }
    pub fn parent(&self) -> Option<Loc> {
        match parent_of(&self.path) {
            Some(p) => Some(Loc { fs: self.fs.clone(), path: p.into() }),
            None => self.fs.container()?.parent(),
        }
    }
    pub fn root(&self) -> Loc {
        let mut l = self.clone();
        while let Some(c) = l.fs.container() {
            l = c;
        }
        Loc { fs: l.fs, path: "/".into() }
    }
    pub fn list(&self) -> io::Result<Vec<Entry>> {
        let mut v = self.fs.list(&self.path)?;
        // Names come from servers and archives; one like "../x" would lead a copy out of its folder.
        v.retain(|e| !matches!(e.name.as_str(), "" | "." | "..") && !e.name.contains(['/', '\0']));
        Ok(v)
    }
    pub fn stat(&self) -> io::Result<Entry> {
        self.fs.stat(&self.path)
    }
    /// `Ok(None)` when the file does not exist; other failures stay errors.
    pub fn lookup(&self) -> io::Result<Option<Entry>> {
        match self.stat() {
            Ok(e) => Ok(Some(e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn local_path(&self) -> Option<PathBuf> {
        self.fs.local_path(&self.path)
    }
    pub fn read_all(&self) -> io::Result<Vec<u8>> {
        let mut v = vec![];
        self.fs.read(&self.path, 0)?.read_to_end(&mut v)?;
        Ok(v)
    }
    pub fn write_all(&self, data: &[u8]) -> io::Result<()> {
        self.store(&mut |w| w.write_all(data))?;
        self.fs.commit()
    }
    /// Writes a whole file. One that already exists stays as it is until the new contents are complete.
    pub fn store(&self, fill: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
        if let Some(p) = self.parent() {
            crate::sizes::forget(&p);
        }
        if !self.fs.in_place() {
            let mut w = self.fs.write(&self.path, false)?;
            fill(&mut w)?;
            return w.finish();
        }
        // Links are written through, as every other program does.
        let mut to = self.clone();
        let mut old = to.lookup()?;
        for _ in 0..16 {
            if !old.as_ref().is_some_and(|e| e.link) {
                break;
            }
            let Ok(t) = to.fs.read_link(&to.path) else { break };
            to.path = clean(&if t.starts_with('/') { t } else { join(parent_of(&to.path).unwrap_or("/"), &t) });
            old = to.lookup()?;
        }
        if old.as_ref().is_some_and(|e| e.dir) {
            return Err(io::Error::new(io::ErrorKind::IsADirectory, format!("{} is a folder", self.display())));
        }
        let tmp = to.parent().ok_or(io::ErrorKind::InvalidInput)?.join(&temp_name());
        let done = (|| {
            let mut w = tmp.fs.write(&tmp.path, false)?;
            if let Some(o) = &old {
                if let Some(m) = o.mode {
                    let _ = tmp.fs.set_mode(&tmp.path, m);
                }
                if let (Some(a), Some(b)) = (to.local_path(), tmp.local_path()) {
                    local::copy_metadata(&a, &b)?;
                }
            }
            fill(&mut w)?;
            w.finish()?;
            to.replace_with(&tmp)
        })();
        if done.is_err() {
            let _ = tmp.fs.remove(&tmp.path, false);
        }
        done
    }
    /// Renames `tmp`, a file in the same folder, over this one.
    pub fn replace_with(&self, tmp: &Loc) -> io::Result<()> {
        let Err(e) = self.fs.rename(&tmp.path, &self.path) else { return Ok(()) };
        if self.local_path().is_some() || self.lookup()?.is_none_or(|e| e.dir && !e.link) {
            return Err(e);
        }
        // Some servers refuse to rename over a file: move the old one aside first.
        let old = self.parent().ok_or(io::ErrorKind::InvalidInput)?.join(&temp_name());
        self.fs.rename(&self.path, &old.path)?;
        if let Err(e) = self.fs.rename(&tmp.path, &self.path) {
            return Err(match self.fs.rename(&old.path, &self.path) {
                Ok(()) => e,
                Err(_) => io::Error::new(e.kind(), format!("{e}. The previous version is now called {}", old.display())),
            });
        }
        let _ = self.fs.remove(&old.path, false);
        Ok(())
    }
    pub fn same_fs(&self, o: &Loc) -> bool {
        self.fs.base() == o.fs.base()
    }
    /// True when `o` is this location or somewhere below it, through archives as well.
    pub fn contains(&self, o: &Loc) -> bool {
        let mut o = Some(o.clone());
        while let Some(l) = o {
            if self.same_fs(&l) && (l.path == self.path || self.path == "/" || l.path.starts_with(&format!("{}/", self.path))) {
                return true;
            }
            o = l.fs.container();
        }
        false
    }
    /// Turns an archive file into the root folder of its contents.
    pub fn open_archive(&self) -> io::Result<Loc> {
        Ok(Loc { fs: archive::open(self)?, path: "/".into() })
    }
}

/// Tokio runtime shared by the async back-ends.
pub fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime")
    })
}

/// Open server connections, keyed by `Fs::base`.
static CONNECTIONS: Mutex<Vec<Arc<dyn Fs>>> = Mutex::new(Vec::new());

pub fn connections() -> Vec<String> {
    CONNECTIONS.lock().unwrap().iter().map(|f| f.base()).collect()
}
pub fn disconnect(base: &str) {
    CONNECTIONS.lock().unwrap().retain(|f| f.base() != base);
}

/// Opens (or reuses) the server a URL points to. `Need::Auth` when credentials are missing or refused.
pub fn connect(u: &url::Url) -> io::Result<Loc> {
    let mut u = u.clone();
    if u.scheme == "sftp" && u.user.is_empty() {
        // One account, one name: otherwise the same file could look like two.
        u.user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
    }
    let u = &u;
    let base = u.base();
    if let Some(fs) = CONNECTIONS.lock().unwrap().iter().find(|f| f.base() == base) {
        return Ok(Loc { fs: fs.clone(), path: clean(&u.path) });
    }
    let (fs, home): (Arc<dyn Fs>, Option<String>) = match u.scheme.as_str() {
        "sftp" => {
            let f = sftp::Sftp::connect(u)?;
            let h = f.home();
            (Arc::new(f), h)
        }
        "ftp" | "ftps" => {
            let f = ftp::Ftp::connect(u)?;
            let h = f.home();
            (Arc::new(f), h)
        }
        "smb" | "nfs" | "afp" => return mount::mount(u),
        s if dal::SCHEMES.contains(&s) => (Arc::new(dal::Dal::connect(u)?), None),
        s => return Err(io::Error::new(io::ErrorKind::Unsupported, format!("Unknown protocol: {s}"))),
    };
    let path = if u.path.is_empty() { home.unwrap_or_else(|| "/".into()) } else { clean(&u.path) };
    CONNECTIONS.lock().unwrap().push(fs.clone());
    Ok(Loc { fs, path })
}

/// `C:\dir` or `C:/dir`, on Windows only.
pub fn has_drive(text: &str) -> bool {
    cfg!(windows) && text.as_bytes().get(1) == Some(&b':')
}

/// Finds what a typed location means: local path (`~` allowed), URL, or a path running through archives.
pub fn resolve(text: &str) -> io::Result<Loc> {
    let text = text.trim();
    let loc = if text.starts_with("file://") {
        Loc::local(url::decode(text.trim_start_matches("file://").trim_start_matches("localhost")))
    } else if text.contains("://") {
        let u = url::Url::parse(text)?;
        let open = connections().contains(&u.base());
        connect(&if open { u } else { crate::conf::with_credentials(u) })?
    } else if let Some(rest) = text.strip_prefix('~').filter(|r| r.is_empty() || r.starts_with('/')) {
        Loc::local(format!("{}{rest}", home()))
    } else if text.starts_with('/') || has_drive(text) {
        Loc::local(text)
    } else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("Invalid path: {text}")));
    };
    through_archives(loc)
}

pub fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| "/".into())
}
pub fn home() -> String {
    Loc::local(home_dir().to_string_lossy()).path
}

fn through_archives(loc: Loc) -> io::Result<Loc> {
    let parts: Vec<&str> = loc.path.split('/').filter(|s| !s.is_empty()).collect();
    if !parts.iter().any(|p| archive::Kind::of(p).is_some()) {
        return Ok(loc);
    }
    let mut cur = Loc { fs: loc.fs.clone(), path: "/".into() };
    for (i, p) in parts.iter().enumerate() {
        cur = cur.join(p);
        let last = i + 1 == parts.len();
        if !last && archive::Kind::of(p).is_some() && matches!(cur.lookup()?, Some(e) if !e.dir) {
            cur = cur.open_archive()?;
        }
    }
    Ok(cur)
}

/// Hidden, unique and short enough for any folder; used next to files that are about to be replaced.
pub fn temp_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!(".rustcommander-{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// Private per-process directory for spooled and staged files.
pub fn temp_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        // The time as well: on Linux others can write to /tmp and could have taken the name.
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
        let d = std::env::temp_dir().join(format!("rustcommander-{}-{t}", std::process::id()));
        #[allow(unused_mut)]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&d).expect("temp dir");
        d
    })
    .clone()
}
pub fn temp_file(hint: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let d = temp_dir().join(N.fetch_add(1, Ordering::Relaxed).to_string());
    let _ = std::fs::create_dir_all(&d);
    d.join(hint.replace(['/', '\\', ':'], "_"))
}
/// Local file with the contents of `loc`: the file itself when local, else a downloaded copy.
pub fn local_copy(loc: &Loc) -> io::Result<PathBuf> {
    if let Some(p) = loc.local_path() {
        return Ok(p);
    }
    let p = temp_file(&loc.name());
    let mut r = loc.fs.read(&loc.path, 0)?;
    io::copy(&mut r, &mut std::fs::File::create(&p)?)?;
    Ok(p)
}
pub fn cleanup_temp() {
    let _ = std::fs::remove_dir_all(temp_dir());
}
