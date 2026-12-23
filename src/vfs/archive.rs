//! Archives as folders. Reads go straight to libarchive; changes are staged in memory and temp
//! files, and `commit` writes a complete new archive next to the old one before replacing it.
use super::libarchive::{Format, Header, IFDIR, IFLNK, IFREG, NewEntry, Reader, Writer};
use super::*;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Weak;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Can be modified and created.
    Rw(Format),
    Ro,
    /// A single compressed file (`.gz`, `.bz2`, ...).
    Single,
}

const RW: [(&str, Format); 13] = [
    (".tar.gz", Format::TarGz), (".tgz", Format::TarGz), (".tar.bz2", Format::TarBz2), (".tbz2", Format::TarBz2),
    (".tbz", Format::TarBz2), (".tar.xz", Format::TarXz), (".txz", Format::TarXz), (".tar", Format::Tar),
    (".zip", Format::Zip), (".jar", Format::Zip), (".war", Format::Zip), (".ear", Format::Zip), (".7z", Format::SevenZip),
];
/// Zip containers whose internals (signatures, entry order) a rewrite would break, plus formats libarchive only reads.
const RO: [&str; 24] = [
    ".apk", ".ipa", ".xpi", ".wal", ".wmz", ".odt", ".docx", ".xlsx", ".pptx", ".epub", ".rar", ".cbr", ".cbz", ".iso",
    ".cpio", ".ar", ".a", ".deb", ".rpm", ".xar", ".pkg", ".cab", ".tar.zst", ".tar.z",
];
const SINGLE: [&str; 5] = [".gz", ".bz2", ".xz", ".lzma", ".z"];

impl Kind {
    pub fn of(name: &str) -> Option<Kind> {
        let n = name.to_lowercase();
        let has = |s: &str| n.len() > s.len() && n.ends_with(s);
        RW.iter().find(|(s, _)| has(s)).map(|(_, f)| Kind::Rw(*f))
            .or_else(|| RO.iter().any(|s| has(s)).then_some(Kind::Ro))
            .or_else(|| SINGLE.iter().any(|s| has(s)).then_some(Kind::Single))
    }
    /// `a.tar.gz` → `a`
    pub fn stem(name: &str) -> &str {
        let n = name.to_ascii_lowercase();
        let all = RW.iter().map(|r| r.0).chain(RO).chain(SINGLE);
        all.filter(|s| n.len() > s.len() && n.ends_with(s)).max_by_key(|s| s.len()).map_or(name, |s| &name[..name.len() - s.len()])
    }
}

/// Offered by the Pack dialog.
pub const PACK_FORMATS: [(&str, &str, Format); 6] = [
    ("Zip", "zip", Format::Zip), ("Tar", "tar", Format::Tar), ("Tar/Gzip", "tar.gz", Format::TarGz),
    ("Tar/Bzip2", "tar.bz2", Format::TarBz2), ("Tar/XZ", "tar.xz", Format::TarXz), ("7-Zip", "7z", Format::SevenZip),
];

#[derive(Clone)]
struct Node {
    e: Entry,
    /// Position of the member holding the data in the archive on disk.
    ord: Option<usize>,
    target: Option<String>,
    staged: Option<PathBuf>,
}

#[derive(Default)]
struct Index {
    nodes: BTreeMap<String, Node>,
    /// Folder → child names, in archive order (sequential reads are fastest that way).
    kids: HashMap<String, Vec<String>>,
    encrypted: bool,
}

struct Cursor {
    r: Reader,
    /// Ordinal the next `next()` call returns.
    pos: usize,
    generation: u64,
}

#[derive(Default)]
struct State {
    index: Option<Index>,
    stamp: Option<(Option<u64>, Option<i64>)>,
    file: Option<PathBuf>,
    dirty: bool,
    password: Option<String>,
    cursor: Option<Cursor>,
    /// Which loading of the index this is; readers of an earlier one must not be used again.
    generation: u64,
}

pub struct ArchiveFs {
    me: Weak<ArchiveFs>,
    container: Loc,
    kind: Kind,
    st: Mutex<State>,
}

/// One instance per archive, so both panels see the same staged state.
static OPEN: Mutex<Vec<Weak<ArchiveFs>>> = Mutex::new(Vec::new());

pub fn open(container: &Loc) -> io::Result<Arc<dyn Fs>> {
    let kind = Kind::of(&container.name()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Not an archive"))?;
    let base = container.display();
    let fs = {
        let mut open = OPEN.lock().unwrap();
        open.retain(|w| w.strong_count() > 0);
        match open.iter().filter_map(Weak::upgrade).find(|f| f.container.display() == base) {
            Some(f) => f,
            None => {
                let password = PASSWORDS.lock().unwrap().iter().find(|x| x.0 == base).map(|x| x.1.clone());
                let st = Mutex::new(State { password, ..Default::default() });
                let f = Arc::new_cyclic(|me| ArchiveFs { me: me.clone(), container: container.clone(), kind, st });
                open.push(Arc::downgrade(&f));
                f
            }
        }
    };
    drop(fs.ready()?);
    Ok(fs)
}

/// Passwords for archives that could not even be listed yet, by location.
static PASSWORDS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// Sets the password of the archive a `Need::Password` was about.
pub fn set_password(archive: &str, p: &str) {
    let mut all = PASSWORDS.lock().unwrap();
    all.retain(|x| x.0 != archive);
    all.push((archive.into(), p.into()));
    let open: Vec<_> = OPEN.lock().unwrap().iter().filter_map(Weak::upgrade).filter(|f| f.container.display() == archive).collect();
    drop(all);
    open.iter().for_each(|f| f.set_password(p));
}

/// Apple's libarchive hands out decomposed accents, APFS keeps whatever it was given. Names inside
/// archives are therefore always compared and stored composed, or "é" could exist twice.
pub fn nfc(s: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(s).into_owned()
}

fn not_found(p: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("No such file in archive: {p}"))
}

impl Index {
    fn add_dirs(&mut self, path: &str) {
        let Some(p) = parent_of(path).map(String::from) else { return };
        if p != "/" {
            match self.nodes.get_mut(&p) {
                // "a" listed as a file and "a/b" existing: the folder wins.
                Some(n) => n.e.dir = true,
                None => {
                    self.add_dirs(&p);
                    self.put(&p, Node { e: Entry::new(p.rsplit('/').next().unwrap(), true), ord: None, target: None, staged: None });
                }
            }
        }
    }
    fn put(&mut self, path: &str, n: Node) {
        let name = n.e.name.clone();
        if self.nodes.insert(path.into(), n).is_none() {
            self.kids.entry(parent_of(path).unwrap_or("/").into()).or_default().push(name);
        }
    }
    fn take(&mut self, path: &str) -> Option<Node> {
        let n = self.nodes.remove(path)?;
        if let Some(k) = self.kids.get_mut(parent_of(path).unwrap_or("/")) {
            k.retain(|x| *x != n.e.name);
        }
        Some(n)
    }
    fn load(file: &Path, kind: Kind, container: &str, password: Option<&str>) -> io::Result<Index> {
        let mut ix = Index::default();
        let mut r = Reader::open(file, kind == Kind::Single, password)?;
        let mut ords: HashMap<String, (usize, Option<u64>)> = HashMap::new();
        let mut ord = 0;
        while let Some(h) = r.next().map_err(|e| need_password(e, container))? {
            ix.encrypted |= h.encrypted;
            let path = if kind == Kind::Single { format!("/{}", stem_of(container.rsplit('/').next().unwrap())) } else { nfc(&clean(&h.path)) };
            if path != "/" {
                let mut n = node_of(&h, &path, ord);
                if let Some(l) = &h.hardlink {
                    // Tar stores the data once; every other name refers back to it.
                    if let Some(&(o, s)) = ords.get(&nfc(&clean(l))) {
                        (n.ord, n.e.size) = (Some(o), s);
                    }
                }
                ords.insert(path.clone(), (n.ord.unwrap_or(ord), n.e.size));
                ix.add_dirs(&path);
                if ix.kids.contains_key(&path) {
                    n.e.dir = true;
                }
                ix.put(&path, n);
            }
            ord += 1;
        }
        Ok(ix)
    }
}

fn node_of(h: &Header, path: &str, ord: usize) -> Node {
    let dir = h.filetype == IFDIR || h.path.ends_with('/');
    let mut e = Entry::new(path.rsplit('/').next().unwrap_or(""), dir);
    e.link = h.symlink.is_some();
    e.size = if dir { None } else { h.size };
    e.mtime = h.mtime;
    e.mode = Some(h.mode);
    e.owner = h.owner.as_deref().map(Into::into);
    e.group = h.group.as_deref().map(Into::into);
    Node { e, ord: Some(ord), target: h.symlink.clone(), staged: None }
}

fn need_password(e: io::Error, archive: &str) -> io::Error {
    let m = e.to_string().to_lowercase();
    if m.contains("passphrase") || m.contains("password") || m.contains("encrypted") {
        Need::Password { archive: archive.into() }.err()
    } else {
        e
    }
}

impl ArchiveFs {
    /// Locks the state with an up-to-date index loaded.
    fn ready(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        let mut st = self.st.lock().unwrap();
        if st.dirty {
            return Ok(st);
        }
        let e = self.container.stat()?;
        let stamp = Some((e.size, e.mtime));
        if st.index.is_none() || st.stamp != stamp {
            st.cursor = None;
            st.generation = 0;
            let file = local_copy(&self.container)?;
            st.index = Some(Index::load(&file, self.kind, &self.container.display(), st.password.as_deref())?);
            st.file = Some(file);
            st.stamp = stamp;
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            st.generation = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(st)
    }
    fn change<T>(&self, f: impl FnOnce(&mut Index) -> io::Result<T>) -> io::Result<T> {
        let mut st = self.ready()?;
        if !self.writable() {
            return Err(io::Error::new(io::ErrorKind::ReadOnlyFilesystem, "This archive is read-only"));
        }
        let ix = st.index.as_mut().unwrap();
        if ix.encrypted {
            return Err(io::Error::new(io::ErrorKind::ReadOnlyFilesystem, "Encrypted archives cannot be modified"));
        }
        let r = f(ix)?;
        st.dirty = true;
        Ok(r)
    }
    fn rewrite(&self, st: &State, format: Format, out: &Path) -> io::Result<()> {
        let ix = st.index.as_ref().unwrap();
        let mut w = Writer::create(out, format)?;
        // Which names want the data of member N? (Several, for hard links.)
        let mut wanted: HashMap<usize, Vec<(&String, &Node)>> = HashMap::new();
        let mut rest = vec![];
        for (p, n) in &ix.nodes {
            match (n.ord, &n.staged) {
                (Some(o), None) if !n.e.dir && n.target.is_none() => wanted.entry(o).or_default().push((p, n)),
                _ => rest.push((p, n)),
            }
        }
        for (p, n) in rest {
            let (ft, size) = if let Some(f) = &n.staged { (IFREG, std::fs::metadata(f)?.len()) } else if n.e.dir { (IFDIR, 0) } else { (IFLNK, 0) };
            w.start(&new_entry(p, n, ft, size))?;
            if let Some(f) = &n.staged {
                io::copy(&mut std::fs::File::open(f)?, &mut w)?;
            }
            w.end()?;
        }
        if !wanted.is_empty() {
            let mut r = Reader::open(st.file.as_ref().unwrap(), false, None)?;
            let (mut ord, mut found) = (0, 0);
            while let Some(h) = r.next()? {
                if let Some(names) = wanted.get(&ord) {
                    found += 1;
                    // Sizes can be unknown up front (streamed zips) or be needed twice: go through a temp file then.
                    let mut spool = None;
                    if names.len() > 1 || h.size.is_none() {
                        let t = temp_file("member");
                        io::copy(&mut r, &mut std::fs::File::create(&t)?)?;
                        spool = Some(t);
                    }
                    for (p, n) in names {
                        if let Some(t) = &spool {
                            w.start(&new_entry(p, n, IFREG, std::fs::metadata(t)?.len()))?;
                            io::copy(&mut std::fs::File::open(t)?, &mut w)?;
                        } else {
                            w.start(&new_entry(p, n, IFREG, h.size.unwrap()))?;
                            let copied = io::copy(&mut r, &mut w)?;
                            if Some(copied) != h.size {
                                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("{p}: archive is damaged")));
                            }
                        }
                        w.end()?;
                    }
                    if let Some(t) = spool {
                        let _ = std::fs::remove_file(t);
                    }
                }
                ord += 1;
            }
            if found != wanted.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Archive changed while it was being updated"));
            }
        }
        w.close()
    }
}

fn new_entry<'a>(path: &'a str, n: &'a Node, filetype: u16, size: u64) -> NewEntry<'a> {
    NewEntry {
        path: &path[1..],
        filetype,
        size,
        mtime: n.e.mtime,
        mode: n.e.mode.filter(|m| *m != 0).unwrap_or(if n.e.dir { 0o755 } else { 0o644 }),
        symlink: n.target.as_deref(),
    }
}

/// Streams one member and gives the reader back afterwards, so that reading members in order is one pass.
/// ponytail: random access restarts from the beginning; solid 7z/rar have no better way through libarchive.
struct MemberReader {
    cur: Option<Cursor>,
    fs: Arc<ArchiveFs>,
}
impl Read for MemberReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.cur.as_mut().unwrap().r.read(buf).map_err(|e| {
            let e = need_password(e, &self.fs.container.display());
            // A damaged zip and a wrong AES password look alike; only ask when encryption is involved.
            let enc = self.fs.st.lock().unwrap().index.as_ref().is_some_and(|i| i.encrypted);
            if enc && Need::of(&e).is_none() { Need::Password { archive: self.fs.container.display() }.err() } else { e }
        })
    }
}
impl Drop for MemberReader {
    fn drop(&mut self) {
        let mut st = self.fs.st.lock().unwrap();
        st.cursor = self.cur.take().filter(|c| c.generation == st.generation);
    }
}

struct StageSink {
    f: std::fs::File,
    tmp: PathBuf,
    path: String,
    fs: Arc<ArchiveFs>,
}
impl Write for StageSink {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.f.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.f.flush()
    }
}
impl Sink for StageSink {
    fn finish(self: Box<Self>) -> io::Result<()> {
        let mut e = Entry::new(self.path.rsplit('/').next().unwrap(), false);
        e.size = Some(self.f.metadata()?.len());
        e.mtime = Some(crate::util::now_ms());
        e.mode = Some(0o644);
        let StageSink { tmp, path, fs, .. } = *self;
        fs.change(|ix| {
            if ix.nodes.get(&path).is_some_and(|n| n.e.dir) {
                return Err(io::ErrorKind::IsADirectory.into());
            }
            ix.add_dirs(&path);
            ix.put(&path, Node { e, ord: None, target: None, staged: Some(tmp) });
            Ok(())
        })
    }
}

impl Fs for ArchiveFs {
    fn base(&self) -> String {
        self.container.display()
    }
    fn container(&self) -> Option<Loc> {
        Some(self.container.clone())
    }
    fn writable(&self) -> bool {
        matches!(self.kind, Kind::Rw(_)) && self.container.fs.writable()
    }
    fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        let path = nfc(path);
        let path = path.as_str();
        let st = self.ready()?;
        let ix = st.index.as_ref().unwrap();
        if path != "/" && !ix.nodes.get(path).ok_or_else(|| not_found(path))?.e.dir {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        let kids = ix.kids.get(path).map(Vec::as_slice).unwrap_or(&[]);
        Ok(kids.iter().filter_map(|k| ix.nodes.get(&join(path, k))).map(|n| n.e.clone()).collect())
    }
    fn stat(&self, path: &str) -> io::Result<Entry> {
        let path = nfc(path);
        let path = path.as_str();
        if path == "/" {
            let mut e = self.container.stat()?;
            (e.dir, e.size) = (true, None);
            return Ok(e);
        }
        Ok(self.ready()?.index.as_ref().unwrap().nodes.get(path).ok_or_else(|| not_found(path))?.e.clone())
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let path = nfc(path);
        let path = path.as_str();
        let mut st = self.ready()?;
        let n = st.index.as_ref().unwrap().nodes.get(path).ok_or_else(|| not_found(path))?.clone();
        let mut r: Box<dyn Read + Send> = if let Some(f) = &n.staged {
            Box::new(std::fs::File::open(f)?)
        } else {
            let Some(ord) = n.ord.filter(|_| !n.e.dir) else { return Err(io::ErrorKind::IsADirectory.into()) };
            let mut cur = match st.cursor.take() {
                Some(c) if c.pos <= ord => c,
                _ => Cursor { r: Reader::open(st.file.as_ref().unwrap(), self.kind == Kind::Single, st.password.as_deref())?, pos: 0, generation: st.generation },
            };
            while cur.pos <= ord {
                cur.r.next()?.ok_or_else(|| not_found(path))?;
                cur.pos += 1;
            }
            Box::new(MemberReader { cur: Some(cur), fs: self.me.upgrade().unwrap() })
        };
        drop(st);
        if offset > 0 {
            io::copy(&mut (&mut r).take(offset), &mut io::sink())?;
        }
        Ok(r)
    }
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        let path = nfc(path);
        let path = path.as_str();
        if append {
            return unsupported();
        }
        self.change(|_| Ok(()))?;
        let tmp = temp_file("staged");
        Ok(Box::new(StageSink { f: std::fs::File::create(&tmp)?, tmp, path: path.into(), fs: self.me.upgrade().unwrap() }))
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        let path = nfc(path);
        let path = path.as_str();
        self.change(|ix| {
            if ix.nodes.contains_key(path) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            ix.add_dirs(path);
            let mut e = Entry::new(path.rsplit('/').next().unwrap(), true);
            (e.mtime, e.mode) = (Some(crate::util::now_ms()), Some(0o755));
            ix.put(path, Node { e, ord: None, target: None, staged: None });
            Ok(())
        })
    }
    fn remove(&self, path: &str, _dir: bool) -> io::Result<()> {
        let path = nfc(path);
        let path = path.as_str();
        self.change(|ix| {
            if ix.kids.get(path).is_some_and(|k| !k.is_empty()) {
                return Err(io::ErrorKind::DirectoryNotEmpty.into());
            }
            ix.take(path).map(drop).ok_or_else(|| not_found(path))
        })
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (nfc(from), nfc(to));
        let (from, to) = (from.as_str(), to.as_str());
        self.change(|ix| {
            if !ix.nodes.contains_key(from) {
                return Err(not_found(from));
            }
            let sub = format!("{from}/");
            if to.starts_with(&sub) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if ix.nodes.get(to).is_some_and(|n| n.e.dir) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            ix.take(to);
            let moved: Vec<String> = ix.nodes.keys().filter(|k| *k == from || k.starts_with(&sub)).cloned().collect();
            ix.add_dirs(to);
            for old in moved {
                let new = format!("{to}{}", &old[from.len()..]);
                let mut n = ix.take(&old).unwrap();
                n.e.name = new.rsplit('/').next().unwrap().into();
                n.e.hidden = n.e.name.starts_with('.');
                ix.put(&new, n);
            }
            Ok(())
        })
    }
    fn set_mtime(&self, path: &str, ms: i64) -> io::Result<()> {
        let path = nfc(path);
        let path = path.as_str();
        self.change(|ix| ix.nodes.get_mut(path).map(|n| n.e.mtime = Some(ms)).ok_or_else(|| not_found(path)))
    }
    fn set_mode(&self, path: &str, mode: u32) -> io::Result<()> {
        let path = nfc(path);
        let path = path.as_str();
        self.change(|ix| ix.nodes.get_mut(path).map(|n| n.e.mode = Some(mode)).ok_or_else(|| not_found(path)))
    }
    fn read_link(&self, path: &str) -> io::Result<String> {
        let path = nfc(path);
        let path = path.as_str();
        self.ready()?.index.as_ref().unwrap().nodes.get(path).and_then(|n| n.target.clone()).ok_or_else(|| not_found(path))
    }
    fn symlink(&self, target: &str, path: &str) -> io::Result<()> {
        let path = nfc(path);
        let path = path.as_str();
        self.change(|ix| {
            ix.add_dirs(path);
            let mut e = Entry::new(path.rsplit('/').next().unwrap(), false);
            (e.link, e.mtime, e.mode) = (true, Some(crate::util::now_ms()), Some(0o755));
            ix.put(path, Node { e, ord: None, target: Some(target.into()), staged: None });
            Ok(())
        })
    }
    fn staged(&self) -> bool {
        self.st.lock().unwrap().dirty
    }
    fn commit(&self) -> io::Result<()> {
        let mut st = self.st.lock().unwrap();
        if !st.dirty {
            return Ok(());
        }
        let Kind::Rw(format) = self.kind else { return unsupported() };
        let e = self.container.stat()?;
        if st.stamp != Some((e.size, e.mtime)) {
            return Err(io::Error::other("The archive was modified by another program"));
        }
        // Windows does not replace a file that is still open.
        st.cursor = None;
        if let Some(p) = self.container.local_path() {
            // Follow links, so that a linked archive is updated rather than replaced.
            let p = std::fs::canonicalize(p)?;
            let tmp = p.with_file_name(temp_name());
            let done = self.rewrite(&st, format, &tmp).and_then(|_| {
                // For writing: Windows flushes nothing else. So before the permissions, which may forbid it.
                std::fs::File::options().write(true).open(&tmp)?.sync_all()?;
                std::fs::set_permissions(&tmp, std::fs::metadata(&p)?.permissions())?;
                std::fs::rename(&tmp, &p)
            });
            if let Err(e) = done {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        } else {
            let tmp = temp_file("archive");
            let done = self
                .rewrite(&st, format, &tmp)
                .and_then(|_| self.container.store(&mut |w| io::copy(&mut std::fs::File::open(&tmp)?, w).map(drop)))
                .and_then(|_| self.container.fs.commit());
            let _ = std::fs::remove_file(&tmp);
            if let Err(e) = done {
                // Not to be written by some later, unrelated change to the outer archive.
                self.container.fs.discard();
                return Err(e);
            }
        }
        let password = st.password.take();
        *st = State { password, ..Default::default() };
        Ok(())
    }
    fn discard(&self) {
        let mut st = self.st.lock().unwrap();
        if st.dirty {
            let password = st.password.take();
            *st = State { password, ..Default::default() };
        }
    }
    fn set_password(&self, p: &str) {
        let mut st = self.st.lock().unwrap();
        st.password = Some(p.into());
        st.cursor = None;
        st.generation = 0;
        if !st.dirty {
            st.index = None;
        }
    }
    fn space(&self, _: &str) -> Option<(u64, u64)> {
        self.container.fs.space(&self.container.path)
    }
}
