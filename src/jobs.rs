//! File operations. No UI in here: progress is read from `Ctl`, questions go through `JobUi`.
use crate::i18n::fmt;
use crate::vfs::libarchive::{Format, IFDIR, IFLNK, IFREG, NewEntry, Writer};
use crate::sizes;
use crate::vfs::{self, Entry, Loc, Need};
#[cfg(target_os = "macos")]
use std::ffi::c_void;
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnExists {
    Ask,
    Skip,
    Overwrite,
    OverwriteIfOlder,
    OverwriteIfSizeDiffers,
    Resume,
    Rename,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conflict {
    Exists,
    SameFile,
    IntoItself,
}
pub enum Answer {
    Do { how: OnExists, all: bool },
    RenameTo(String),
    Cancel,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnError {
    Retry,
    Skip,
    SkipAll,
    Cancel,
}

pub trait JobUi: Send + Sync {
    fn collision(&self, kind: Conflict, src: (&Loc, &Entry), dst: (&Loc, Option<&Entry>)) -> Answer;
    fn error(&self, message: &str, e: &io::Error) -> OnError;
    fn password(&self, archive: &str) -> Option<String>;
}

/// Shared between the worker and whoever shows its progress.
pub struct Ctl {
    pub cancel: Arc<AtomicBool>,
    pub paused: Arc<AtomicBool>,
    pub skip_file: AtomicBool,
    /// Bytes per second, 0 = unlimited.
    pub limit: Arc<AtomicU64>,
    pub files_done: AtomicU64,
    pub files_total: AtomicU64,
    pub bytes_done: Arc<AtomicU64>,
    pub bytes_total: AtomicU64,
    pub file_done: AtomicU64,
    pub file_size: AtomicU64,
    pub current: Mutex<String>,
    pub started: Instant,
}
impl Default for Ctl {
    fn default() -> Self {
        Ctl {
            cancel: Default::default(), paused: Default::default(), skip_file: false.into(), limit: Default::default(), files_done: 0.into(),
            files_total: 0.into(), bytes_done: Default::default(), bytes_total: 0.into(), file_done: 0.into(), file_size: 0.into(),
            current: Default::default(), started: Instant::now(),
        }
    }
}

#[derive(Debug)]
enum Stop {
    Cancelled,
    SkipFile,
}
impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Interrupted")
    }
}
impl std::error::Error for Stop {}
fn stopped(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<Stop>())
}

impl Ctl {
    fn begin(&self, name: &str, size: u64) {
        *self.current.lock().unwrap() = name.into();
        self.file_done.store(0, Relaxed);
        self.file_size.store(size, Relaxed);
        self.skip_file.store(false, Relaxed);
        self.files_done.fetch_add(1, Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
    /// Accounts for `n` transferred bytes; blocks while paused or over the speed limit.
    fn tick(&self, n: u64, since: &mut (Instant, u64)) -> io::Result<()> {
        self.file_done.fetch_add(n, Relaxed);
        self.bytes_done.fetch_add(n, Relaxed);
        since.1 += n;
        loop {
            if self.cancelled() {
                return Err(io::Error::other(Stop::Cancelled));
            }
            if self.skip_file.load(Relaxed) {
                return Err(io::Error::other(Stop::SkipFile));
            }
            let limit = self.limit.load(Relaxed);
            let late = limit > 0 && since.0.elapsed().as_secs_f64() < since.1 as f64 / limit as f64;
            if self.paused.load(Relaxed) || late {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            if since.0.elapsed().as_secs() > 1 {
                *since = (Instant::now(), 0);
            }
            return Ok(());
        }
    }
    fn pump(&self, r: &mut dyn Read, w: &mut dyn Write) -> io::Result<u64> {
        let mut buf = vec![0u8; 1 << 17];
        let (mut total, mut since) = (0, (Instant::now(), 0));
        loop {
            let n = match r.read(&mut buf) {
                Ok(0) => return Ok(total),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            w.write_all(&buf[..n])?;
            total += n as u64;
            self.tick(n as u64, &mut since)?;
        }
    }
}

pub type Item = (Loc, Entry);

/// Files up to this size are copied several at a time: with them the time goes into opening and creating.
const SMALL: u64 = 1 << 20;
/// How many of them. Within one server every copy may take two connections.
fn at_once(src: &Loc, dst: &Loc) -> usize {
    let n = src.fs.at_once().min(dst.fs.at_once());
    if src.same_fs(dst) && src.local_path().is_none() { n / 2 } else { n }
}
/// With this many names to look up on a server, listing the folder is faster.
// ponytail: a guess. It loses when a few files go into a folder with very many.
const MANY: usize = 10;

struct Task {
    src: Loc,
    e: Entry,
    dst: Loc,
    there: Option<Entry>,
    up: Option<usize>,
}
enum Small {
    Done,
    /// Only the original of a move is still there.
    Copied,
    Failed,
}
impl Task {
    fn run(&self, ctl: &Ctl, mv: bool, verify: bool) -> Small {
        let size = self.e.size.unwrap_or(0);
        let moved = mv && self.src.same_fs(&self.dst) && !self.there.as_ref().is_some_and(|t| t.dir) && self.src.fs.rename(&self.src.path, &self.dst.path).is_ok();
        if !moved {
            // The progress of one file is of no interest here, and would mix with that of the others.
            let own = Ctl {
                cancel: ctl.cancel.clone(),
                paused: ctl.paused.clone(),
                limit: ctl.limit.clone(),
                bytes_done: ctl.bytes_done.clone(),
                ..Default::default()
            };
            let r = copy_checked(&own, &self.src, &self.e, &self.dst, self.there.as_ref(), false, verify);
            ctl.bytes_done.fetch_sub(own.file_done.load(Relaxed), Relaxed);
            if r.is_err() {
                return Small::Failed;
            }
        }
        ctl.bytes_done.fetch_add(size, Relaxed);
        if mv && !moved && self.src.fs.remove(&self.src.path, false).is_err() { Small::Copied } else { Small::Done }
    }
}
/// A folder on its way, to be finished when everything in it is.
struct Folder {
    src: Loc,
    e: Entry,
    dst: Loc,
    new: bool,
    taken: Taken,
    /// All that is in it was looked at.
    read: bool,
    whole: bool,
    up: Option<usize>,
}
/// The names in a folder that something is copied to, as `fold` gives them: nothing else can be in the way
/// there. `None` when that isn't known, so that every name has to be looked up.
type Taken = Option<HashSet<String>>;
/// The same for names that may mean the same file: `a` and `A` are one on most Macs.
fn fold(name: &str) -> String {
    vfs::archive::nfc(name).to_uppercase().to_lowercase()
}
fn distinct<'a>(mut v: impl Iterator<Item = &'a Entry>) -> bool {
    let mut seen = HashSet::new();
    v.all(|e| seen.insert(fold(&e.name)))
}
/// For `n` files that are about to go into `dir`, which exists.
fn taken(dir: &Loc, n: usize) -> Taken {
    if n < MANY || !dir.fs.base().contains("://") || dir.fs.container().is_some() {
        return None;
    }
    Some(dir.list().ok()?.iter().map(|e| fold(&e.name)).collect())
}

pub struct Job<'a> {
    pub ctl: &'a Ctl,
    pub ui: &'a dyn JobUi,
    pub on_exists: OnExists,
    pub verify: bool,
    pub skip_errors: bool,
    /// Sources of a move into an archive: only removable once the archive is on disk.
    after: Vec<(Loc, bool)>,
    small: Vec<Task>,
    /// Something got another name, so names no longer tell which files get in each other's way.
    renamed: bool,
    folders: Vec<Folder>,
    /// Of the folder everything goes to.
    top: Taken,
}

/// Staged archive changes are shared state, so only one job at a time may be making them.
static ARCHIVE_JOBS: Mutex<()> = Mutex::new(());
/// To be held while changing anything in `l`, if that is an archive. Never on the main thread: the job
/// holding it may be waiting for an answer from there.
pub fn hold(l: &Loc) -> Option<std::sync::MutexGuard<'static, ()>> {
    l.fs.container().map(|_| ARCHIVE_JOBS.lock().unwrap_or_else(|p| p.into_inner()))
}
/// For the main thread, which must not wait.
pub fn try_hold(l: &Loc) -> io::Result<Option<std::sync::MutexGuard<'static, ()>>> {
    if l.fs.container().is_none() {
        return Ok(None);
    }
    match ARCHIVE_JOBS.try_lock() {
        Ok(g) => Ok(Some(g)),
        Err(std::sync::TryLockError::Poisoned(p)) => Ok(Some(p.into_inner())),
        Err(_) => Err(io::Error::new(io::ErrorKind::ResourceBusy, "Another operation is changing an archive. Try again when it is done.")),
    }
}

/// A new folder or empty file. "a/b/c" creates what is missing on the way.
pub fn create(l: &Loc, name: &str, dir: bool) -> io::Result<()> {
    if name.split('/').any(|s| s == ".." || s == ".") {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, fmt("invalid_path", &[name])));
    }
    let _one = hold(l);
    let mut parts: Vec<&str> = name.split('/').filter(|s| !s.is_empty()).collect();
    let last = parts.pop().ok_or(io::ErrorKind::InvalidInput)?;
    let mut d = l.clone();
    for x in parts {
        d = d.join(x);
        if d.lookup()?.is_none() {
            d.fs.mkdir(&d.path).inspect_err(|_| d.fs.discard())?;
        }
    }
    let t = d.join(last);
    if t.lookup()?.is_some() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, fmt("directory_already_exists", &[last])));
    }
    let r = if dir { t.fs.mkdir(&t.path).and_then(|_| t.fs.commit()) } else { t.write_all(b"") };
    r.inspect_err(|_| t.fs.discard())
}

const COPY_EXISTS_HINT: &str = "Cannot write destination file";

impl<'a> Job<'a> {
    pub fn new(ctl: &'a Ctl, ui: &'a dyn JobUi) -> Self {
        Job { ctl, ui, on_exists: OnExists::Ask, verify: false, skip_errors: false, after: vec![], small: vec![], renamed: false, folders: vec![], top: None }
    }

    /// Runs `f` until it works or the user gives up on it. `None` = skipped or cancelled.
    fn attempt<T>(&mut self, what: &str, mut f: impl FnMut(&mut Self) -> io::Result<T>) -> Option<T> {
        loop {
            if self.ctl.cancelled() {
                return None;
            }
            let e = match f(self) {
                Ok(v) => return Some(v),
                Err(e) => e,
            };
            if stopped(&e) {
                return None;
            }
            if let Some(Need::Password { archive }) = Need::of(&e) {
                let Some(p) = self.ui.password(archive) else {
                    self.ctl.cancel.store(true, Relaxed);
                    return None;
                };
                vfs::archive::set_password(archive, &p);
                continue;
            }
            if self.skip_errors {
                return None;
            }
            match self.ui.error(what, &e) {
                OnError::Retry => {}
                OnError::Skip => return None,
                OnError::SkipAll => {
                    self.skip_errors = true;
                    return None;
                }
                OnError::Cancel => {
                    self.ctl.cancel.store(true, Relaxed);
                    return None;
                }
            }
        }
    }

    /// Decides what to do about an existing destination. `None` = leave this file alone.
    /// Returns the final destination and whether to append to it. `free`: known not to exist.
    fn collide(&mut self, src: &Loc, e: &Entry, dst: Loc, renaming: bool, mut free: bool) -> Option<(Loc, Option<Entry>, bool)> {
        let mut dst = dst;
        loop {
            let d = dst.clone();
            let there = if std::mem::take(&mut free) { None } else { self.attempt(COPY_EXISTS_HINT, |_| d.lookup())? };
            let entry = same_entry(src, &dst);
            let kind = if entry || (there.is_some() && same_file(src, &dst)) {
                let case_only = entry && src.path != dst.path && src.path.to_lowercase() == dst.path.to_lowercase();
                if renaming && case_only {
                    return Some((dst, None, false));
                }
                Conflict::SameFile
            } else if !e.link && (e.dir || dst.fs.container().is_some()) && inside(src, &dst) {
                Conflict::IntoItself
            } else {
                match &there {
                    None => return Some((dst, None, false)),
                    // Folders are merged; a file meeting a folder fails later with a clear error.
                    Some(t) if t.dir && !t.link => return Some((dst, there, false)),
                    Some(_) => Conflict::Exists,
                }
            };
            let mut how = self.on_exists;
            // A default like "overwrite" makes no sense for a file onto itself.
            if how == OnExists::Ask || how == OnExists::Rename || (kind != Conflict::Exists && how != OnExists::Skip) {
                match self.ui.collision(kind, (src, e), (&dst, there.as_ref())) {
                    Answer::Cancel => {
                        self.ctl.cancel.store(true, Relaxed);
                        return None;
                    }
                    Answer::RenameTo(n) => {
                        self.flush(renaming);
                        self.renamed = true;
                        dst = dst.parent()?.join(&n);
                        continue;
                    }
                    Answer::Do { how: h, all } => {
                        if all {
                            self.on_exists = h;
                        }
                        how = h;
                    }
                }
            }
            if kind != Conflict::Exists {
                return None;
            }
            let t = there.clone().unwrap();
            return match how {
                OnExists::Overwrite => Some((dst, there, false)),
                OnExists::OverwriteIfOlder if e.mtime > t.mtime => Some((dst, there, false)),
                OnExists::OverwriteIfSizeDiffers if e.size != t.size => Some((dst, there, false)),
                OnExists::Resume if t.size.unwrap_or(0) < e.size.unwrap_or(0) => Some((dst, there, true)),
                _ => None,
            };
        }
    }

    /// Runs `f` while `items` are counted for the progress display. Not on servers, where counting takes long.
    fn counted(&mut self, items: &[Item], f: impl FnOnce(&mut Self)) {
        let (ctl, stop) = (self.ctl, AtomicBool::new(false));
        let was = (ctl.files_done.load(Relaxed), ctl.bytes_done.load(Relaxed));
        std::thread::scope(|s| {
            if !items.iter().any(|i| i.0.fs.base().contains("://")) {
                s.spawn(|| {
                    let (files, dirs, bytes) = measure(items, &stop, &mut |_, _, _| {});
                    if !stop.load(Relaxed) {
                        ctl.files_total.store(was.0 + files + dirs, Relaxed);
                        ctl.bytes_total.store(was.1 + bytes, Relaxed);
                    }
                });
            }
            f(self);
            stop.store(true, Relaxed);
        });
    }

    /// Copies or moves `items` into `dir`. `new_name` applies when there is exactly one item.
    pub fn transfer(&mut self, items: &[Item], dir: &Loc, new_name: Option<&str>, mv: bool) {
        let archives = dir.fs.container().is_some() || (mv && items.iter().any(|i| i.0.fs.container().is_some()));
        let _one = archives.then(|| ARCHIVE_JOBS.lock().unwrap_or_else(|p| p.into_inner()));
        self.counted(items, |j| {
            let apart = distinct(items.iter().map(|i| &i.1));
            j.top = if apart { taken(dir, items.len()) } else { None };
            for (src, e) in items {
                if j.ctl.cancelled() {
                    break;
                }
                let dst = dir.join(new_name.filter(|_| items.len() == 1).unwrap_or(&e.name));
                if !apart {
                    j.flush(mv);
                }
                j.one(src, e, dst, mv, None);
            }
            j.flush(mv);
            j.close_folders(mv);
        });
        sizes::forget(dir);
        if mv {
            items.iter().for_each(|i| sizes::forget_tree(&i.0));
        }
        self.settle(items.first().map(|i| &i.0).filter(|_| mv), Some(dir));
    }

    /// Copies the small files put aside, several at a time. Whatever goes wrong is done again one by one,
    /// where questions can be asked.
    fn flush(&mut self, mv: bool) {
        let list = std::mem::take(&mut self.small);
        if list.is_empty() {
            return;
        }
        self.ctl.file_size.store(0, Relaxed);
        let (ctl, verify, next) = (self.ctl, self.verify, AtomicUsize::new(0));
        let results: Vec<OnceLock<Small>> = list.iter().map(|_| OnceLock::new()).collect();
        std::thread::scope(|s| {
            for n in 0..at_once(&list[0].src, &list[0].dst).clamp(1, list.len()) {
                let (list, results, next) = (&list, &results, &next);
                s.spawn(move || {
                    loop {
                        // Obeys pause. With a speed limit there is only one at work, and fewer when a server
                        // turns out to allow fewer connections.
                        let extra = n > 0 && (ctl.limit.load(Relaxed) > 0 || n >= at_once(&list[0].src, &list[0].dst));
                        if (ctl.tick(0, &mut (Instant::now(), 0)).is_err() && ctl.cancelled()) || extra {
                            return;
                        }
                        let i = next.fetch_add(1, Relaxed);
                        let Some(t) = list.get(i) else { return };
                        *ctl.current.lock().unwrap() = t.e.name.clone();
                        ctl.files_done.fetch_add(1, Relaxed);
                        let _ = results[i].set(t.run(ctl, mv, verify));
                    }
                });
            }
        });
        for (t, r) in list.iter().zip(results) {
            let ok = match r.into_inner() {
                Some(Small::Done) => true,
                Some(Small::Copied) => self.remove_source(&t.src, false),
                Some(Small::Failed) => self.file(&t.src, &t.e, &t.dst, t.there.as_ref(), false) && (!mv || self.remove_source(&t.src, false)),
                None => false,
            };
            if !ok {
                self.failed(t.up);
            }
        }
    }
    fn remove_source(&mut self, src: &Loc, dir: bool) -> bool {
        self.attempt("Cannot delete source file", |_| src.fs.remove(&src.path, dir)).is_some()
    }
    /// Something in this folder did not arrive, so a move must leave the folder where it is.
    fn failed(&mut self, folder: Option<usize>) {
        if let Some(i) = folder {
            self.folders[i].whole = false;
        }
    }
    /// Dates of new folders, and removal of moved ones: only once everything is in them. Inner folders first.
    fn close_folders(&mut self, mv: bool) {
        while let Some(f) = self.folders.pop() {
            if f.new && f.read {
                // Attributes are a courtesy, not every file system has them.
                if let Some(m) = f.e.mode {
                    let _ = f.dst.fs.set_mode(&f.dst.path, m);
                }
                if let Some(t) = f.e.mtime {
                    let _ = f.dst.fs.set_mtime(&f.dst.path, t);
                }
            }
            let mut ok = f.whole && f.read;
            if ok && mv {
                if f.dst.fs.container().is_some() {
                    self.after.push((f.src, true));
                } else if self.ctl.cancelled() {
                    // Empty by now: all of it has been moved.
                    ok = f.src.fs.remove(&f.src.path, true).is_ok();
                } else {
                    ok = self.remove_source(&f.src, true);
                }
            }
            if !ok {
                self.failed(f.up);
            }
        }
    }

    /// Applies or drops what was staged in archives.
    fn settle(&mut self, src: Option<&Loc>, dst: Option<&Loc>) {
        if !self.after.is_empty() && !dst.is_some_and(|d| d.fs.staged()) {
            // What was moved is not waiting to be written any more, so the originals have to stay.
            self.after.clear();
        }
        if let Some(d) = dst.filter(|d| d.fs.staged()) {
            let ok = !self.ctl.cancelled() && self.attempt("Cannot update archive", |_| d.fs.commit()).is_some();
            if !ok {
                d.fs.discard();
                self.after.clear();
            }
        }
        for (l, dir) in std::mem::take(&mut self.after) {
            if self.ctl.cancelled() {
                break;
            }
            self.attempt("Cannot delete source file", |_| l.fs.remove(&l.path, dir));
        }
        if let Some(s) = src.filter(|s| s.fs.staged()) {
            let ok = !self.ctl.cancelled() && self.attempt("Cannot update archive", |_| s.fs.commit()).is_some();
            if !ok {
                s.fs.discard();
            }
        }
    }

    /// `up`: the folder being copied that this belongs to.
    fn one(&mut self, src: &Loc, e: &Entry, dst: Loc, mv: bool, up: Option<usize>) {
        let small = !e.dir && !e.link && e.size.is_some_and(|s| s <= SMALL) && at_once(src, &dst) > 1;
        let known = up.map_or(&self.top, |i| &self.folders[i].taken);
        let free = !self.renamed && known.as_ref().is_some_and(|t| !t.contains(&fold(&dst.name())));
        if small && free {
            return self.later(src, e, dst, None, mv, up);
        }
        if !small {
            self.ctl.begin(&e.name, e.size.unwrap_or(0));
        }
        let Some((dst, there, append)) = self.collide(src, e, dst, mv, free) else {
            if small {
                self.ctl.begin(&e.name, 0);
            }
            return self.failed(up);
        };
        if small && !append {
            return self.later(src, e, dst, there, mv, up);
        }
        if small {
            self.ctl.begin(&e.name, e.size.unwrap_or(0));
        }
        let merge = e.dir && !e.link && there.as_ref().is_some_and(|t| t.dir);
        if mv && !append && !merge && src.same_fs(&dst) && !there.as_ref().is_some_and(|t| t.dir) && src.fs.rename(&src.path, &dst.path).is_ok() {
            self.ctl.bytes_done.fetch_add(e.size.unwrap_or(0), Relaxed);
            return;
        }
        if e.dir && !e.link {
            return self.folder(src, e, &dst, merge, mv, up);
        }
        let done = if e.link {
            // Counted with what it points to.
            self.ctl.bytes_done.fetch_add(e.size.unwrap_or(0), Relaxed);
            self.link(src, &dst, there.is_some())
        } else {
            self.file(src, e, &dst, there.as_ref(), append)
        };
        let done = done && !self.ctl.cancelled();
        if done && mv && dst.fs.container().is_some() {
            self.after.push((src.clone(), false));
        } else if !done || (mv && !self.remove_source(src, false)) {
            self.failed(up);
        }
    }
    fn later(&mut self, src: &Loc, e: &Entry, dst: Loc, there: Option<Entry>, mv: bool, up: Option<usize>) {
        self.small.push(Task { src: src.clone(), e: e.clone(), dst, there, up });
        if self.renamed || self.small.len() >= 1024 {
            self.flush(mv);
        }
    }

    fn link(&mut self, src: &Loc, dst: &Loc, exists: bool) -> bool {
        self.attempt("Cannot copy symbolic link", |_| {
            let t = src.fs.read_link(&src.path)?;
            if !exists {
                return dst.fs.symlink(&t, &dst.path);
            }
            if dst.lookup()?.is_some_and(|d| d.dir && !d.link) {
                return Err(io::Error::new(io::ErrorKind::IsADirectory, format!("{} is a folder", dst.display())));
            }
            let tmp = dst.parent().ok_or(io::ErrorKind::InvalidInput)?.join(&vfs::temp_name());
            dst.fs.symlink(&t, &tmp.path)?;
            dst.replace_with(&tmp).inspect_err(|_| drop(tmp.fs.remove(&tmp.path, false)))
        })
        .is_some()
    }

    fn folder(&mut self, src: &Loc, e: &Entry, dst: &Loc, exists: bool, mv: bool, up: Option<usize>) {
        if exists {
            sizes::forget(dst);
        }
        if !exists && self.attempt("Cannot create folder", |_| dst.fs.mkdir(&dst.path)).is_none() {
            return self.failed(up);
        }
        let me = self.folders.len();
        self.folders.push(Folder { src: src.clone(), e: e.clone(), dst: dst.clone(), new: !exists, taken: None, read: false, whole: true, up });
        let Some(kids) = self.attempt("Cannot read folder", |_| src.list()) else { return };
        let apart = distinct(kids.iter());
        self.folders[me].taken = match (apart, exists) {
            (false, _) => None,
            (_, true) => taken(dst, kids.len()),
            _ => Some(HashSet::new()),
        };
        for k in kids {
            if self.ctl.cancelled() {
                return;
            }
            if !apart {
                // One by one: the first has to be there when the second comes.
                self.flush(mv);
            }
            self.one(&src.join(&k.name), &k, dst.join(&k.name), mv, Some(me));
        }
        self.folders[me].read = true;
    }

    fn file(&mut self, src: &Loc, e: &Entry, dst: &Loc, there: Option<&Entry>, append: bool) -> bool {
        let verify = self.verify;
        self.attempt(&format!("Error while transferring {}", e.name), |j| {
            j.ctl.file_done.store(0, Relaxed);
            let before = j.ctl.bytes_done.load(Relaxed);
            let r = copy_checked(j.ctl, src, e, dst, there, append, verify);
            j.ctl.bytes_done.store(before + if r.is_ok() { e.size.unwrap_or(0) } else { 0 }, Relaxed);
            r
        })
        .is_some()
    }

    pub fn delete(&mut self, items: &[Item], trash: bool) {
        let _one = items.iter().any(|i| i.0.fs.container().is_some()).then(|| ARCHIVE_JOBS.lock().unwrap_or_else(|p| p.into_inner()));
        for (l, e) in items {
            if self.ctl.cancelled() {
                break;
            }
            match l.local_path().filter(|_| trash) {
                Some(p) => {
                    self.ctl.begin(&e.name, 0);
                    self.attempt("Cannot move to trash", |_| move_to_trash(&p));
                }
                None => {
                    self.remove_tree(l, e);
                }
            }
            sizes::forget_tree(l);
        }
        self.settle(items.first().map(|i| &i.0), None);
    }
    fn remove_tree(&mut self, l: &Loc, e: &Entry) -> bool {
        self.ctl.begin(&e.name, 0);
        let dir = e.dir && !e.link;
        if dir {
            let Some(kids) = self.attempt("Cannot read folder", |_| l.list()) else { return false };
            let mut all = true;
            for k in kids {
                if self.ctl.cancelled() {
                    return false;
                }
                all &= self.remove_tree(&l.join(&k.name), &k);
            }
            if !all {
                return false;
            }
        }
        self.attempt("Cannot delete", |_| l.fs.remove(&l.path, dir)).is_some()
    }

    /// chmod / touch. `mode` as (bits to set, mask of bits to change).
    pub fn attributes(&mut self, items: &[Item], mode: Option<(u32, u32)>, date: Option<i64>, recurse: bool) {
        let _one = items.iter().any(|i| i.0.fs.container().is_some()).then(|| ARCHIVE_JOBS.lock().unwrap_or_else(|p| p.into_inner()));
        for (l, e) in items {
            self.attr_tree(l, e, mode, date, recurse);
        }
        self.settle(items.first().map(|i| &i.0), None);
    }
    fn attr_tree(&mut self, l: &Loc, e: &Entry, mode: Option<(u32, u32)>, date: Option<i64>, recurse: bool) {
        self.ctl.begin(&e.name, 0);
        // Children first: the new mode may take away the right to enter the folder.
        if recurse && e.dir && !e.link {
            for k in self.attempt("Cannot read folder", |_| l.list()).unwrap_or_default() {
                if self.ctl.cancelled() {
                    return;
                }
                // Changing a link changes what it points to, which may be anywhere.
                if k.link {
                    continue;
                }
                self.attr_tree(&l.join(&k.name), &k, mode, date, recurse);
            }
        }
        if let Some(d) = date {
            self.attempt("Cannot change date", |_| l.fs.set_mtime(&l.path, d));
        }
        if let Some((bits, mask)) = mode {
            let m = (e.mode.unwrap_or(0) & !mask) | (bits & mask);
            self.attempt("Cannot change permissions", |_| l.fs.set_mode(&l.path, m));
        }
    }

    /// Renames inside one folder, in the order given by `rename::plan`.
    pub fn batch_rename(&mut self, dir: &Loc, pairs: Vec<(String, String)>) {
        let _one = dir.fs.container().is_some().then(|| ARCHIVE_JOBS.lock().unwrap_or_else(|p| p.into_inner()));
        for (a, b) in crate::rename::plan(pairs) {
            self.ctl.begin(&a, 0);
            let (from, to) = (dir.join(&a), dir.join(&b));
            let ok = self.attempt("Cannot rename file", |_| {
                if !same_entry(&from, &to) && to.lookup()?.is_some() {
                    return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{b} already exists")));
                }
                from.fs.rename(&from.path, &to.path)
            });
            // Later renames may count on this name being free.
            if ok.is_none() {
                break;
            }
        }
        self.settle(None, Some(dir));
    }

    /// Creates an archive at `dst` containing `items`.
    pub fn pack(&mut self, items: &[Item], dst: &Loc, format: Format) -> bool {
        // Always complete the archive elsewhere first, an existing one stays intact until then.
        let _one = hold(dst);
        let near = dst.local_path().map(|p| p.with_file_name(vfs::temp_name()));
        let tmp = near.clone().unwrap_or_else(|| vfs::temp_file("pack"));
        let r = self.attempt("Cannot create archive", |j| {
            let mut w = Writer::create(&tmp, format)?;
            for (l, e) in items {
                j.pack_tree(&mut w, l, e, &e.name, dst)?;
            }
            w.close()?;
            if j.ctl.cancelled() {
                return Err(io::Error::other(Stop::Cancelled));
            }
            match &near {
                Some(_) => std::fs::rename(&tmp, dst.local_path().unwrap()),
                None => {
                    let done = dst.store(&mut |w| j.ctl.pump(&mut std::fs::File::open(&tmp)?, w).map(drop));
                    done.and_then(|_| dst.fs.commit()).inspect_err(|_| dst.fs.discard())
                }
            }
        });
        let _ = std::fs::remove_file(&tmp);
        r.is_some()
    }
    fn pack_tree(&mut self, w: &mut Writer, l: &Loc, e: &Entry, path: &str, dst: &Loc) -> io::Result<()> {
        if self.ctl.cancelled() {
            return Err(io::Error::other(Stop::Cancelled));
        }
        // The archive must not swallow its own predecessor.
        if l == dst {
            return Ok(());
        }
        self.ctl.begin(&e.name, e.size.unwrap_or(0));
        let mut n = NewEntry { path, filetype: IFREG, size: 0, mtime: e.mtime, mode: e.mode.unwrap_or(if e.dir { 0o755 } else { 0o644 }), symlink: None };
        if e.link {
            let t = l.fs.read_link(&l.path)?;
            (n.filetype, n.symlink) = (IFLNK, Some(t.as_str()));
            w.start(&n)?;
            return w.end();
        }
        if e.dir {
            n.filetype = IFDIR;
            w.start(&n)?;
            w.end()?;
            for k in l.list()? {
                if e.name.is_empty() || !k.name.starts_with(".rustcommander-") {
                    self.pack_tree(w, &l.join(&k.name), &k, &format!("{path}/{}", k.name), dst)?;
                }
            }
            return Ok(());
        }
        // The header needs the exact size, and the listing may be out of date.
        n.size = l.stat()?.size.or(e.size).unwrap_or(0);
        let mut r = l.fs.read(&l.path, 0)?.take(n.size);
        w.start(&n)?;
        let got = match self.ctl.pump(&mut r, w) {
            Err(e) if e.get_ref().is_some_and(|i| matches!(i.downcast_ref(), Some(Stop::SkipFile))) => {
                return Err(io::Error::other("A file cannot be skipped once its data is in the archive"));
            }
            r => r?,
        };
        if got != n.size {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("{} changed while it was being read", e.name)));
        }
        w.end()
    }

    /// `name.001`, `name.002`, ... plus an optional `name.sfv` holding the CRC32.
    pub fn split(&mut self, src: &Loc, e: &Entry, dir: &Loc, part: u64, crc: bool) {
        let _one = hold(dir);
        let size = e.size.unwrap_or(0);
        let parts = size.div_ceil(part.max(1)).max(1);
        self.ctl.files_total.store(parts, Relaxed);
        self.ctl.bytes_total.store(size, Relaxed);
        self.attempt("Split file error", |j| {
            j.ctl.bytes_done.store(0, Relaxed);
            j.ctl.files_done.store(0, Relaxed);
            let mut r = Hashing { r: src.fs.read(&src.path, 0)?, h: crc32fast::Hasher::new() };
            for i in 1..=parts {
                let name = format!("{}.{i:03}", e.name);
                let to = dir.join(&name);
                j.ctl.begin(&name, part.min(size - (i - 1) * part));
                if to.lookup()?.is_some() {
                    return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", to.display())));
                }
                let mut w = to.fs.write(&to.path, false)?;
                if let Err(e) = j.ctl.pump(&mut (&mut r).take(part), &mut w) {
                    drop(w);
                    let _ = to.fs.remove(&to.path, false);
                    return Err(e);
                }
                w.finish()?;
                if let Some(t) = e.mtime {
                    let _ = to.fs.set_mtime(&to.path, t);
                }
            }
            // More than announced: a link, or a file that is still growing.
            if r.read(&mut [0])? > 0 {
                return Err(io::Error::other(format!("{} is larger than expected, the parts are incomplete", e.name)));
            }
            if crc {
                let to = dir.join(&format!("{}.sfv", e.name));
                let line = format!("{} {:08x}", e.name, r.h.clone().finalize());
                to.store(&mut |w| w.write_all(line.as_bytes()))?;
            }
            Ok(())
        });
        self.settle(None, Some(dir));
    }

    /// Joins parts in the given order. `Some(None)`: done, there was no CRC file; `Some(Some(ok))`: CRC compared.
    pub fn combine(&mut self, parts: &[Item], dst: &Loc) -> Option<Option<bool>> {
        let first = parts.first()?;
        let _one = hold(dst);
        let (dst, _, _) = self.collide(&first.0, &first.1, dst.clone(), false, false)?;
        let r = self.attempt("Combine file error", |j| {
            j.ctl.bytes_done.store(0, Relaxed);
            let mut h = crc32fast::Hasher::new();
            dst.store(&mut |w| {
                for (l, e) in parts {
                    j.ctl.begin(&e.name, e.size.unwrap_or(0));
                    let mut r = Hashing { r: l.fs.read(&l.path, 0)?, h: h.clone() };
                    j.ctl.pump(&mut r, w)?;
                    h = r.h;
                }
                Ok(())
            })?;
            let sfv = first.0.parent().ok_or(io::ErrorKind::InvalidInput)?.join(&format!("{}.sfv", vfs::stem_of(&first.1.name)));
            let Some(_) = sfv.lookup()? else { return Ok(None) };
            let text = String::from_utf8_lossy(&sfv.read_all()?).into_owned();
            let want = text.lines().rev().find_map(|l| l.split_whitespace().last().map(String::from)).unwrap_or_default();
            Ok(Some(u32::from_str_radix(&want, 16).ok() == Some(h.finalize())))
        });
        self.settle(None, Some(&dst));
        r
    }
}

struct Hashing<R> {
    r: R,
    h: crc32fast::Hasher,
}
impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.h.update(&b[..n]);
        Ok(n)
    }
}

/// What a file is, no matter what it is called.
#[cfg(unix)]
fn id(m: std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((m.dev(), m.ino()))
}
/// Windows does not tell as easily; there the full names have to do.
#[cfg(windows)]
fn id(_: std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

/// The same directory entry, however it is spelled.
fn same_entry(a: &Loc, b: &Loc) -> bool {
    if a == b {
        return true;
    }
    let (Some(a), Some(b)) = (a.local_path(), b.local_path()) else { return false };
    let (Ok(x), Ok(y)) = (std::fs::symlink_metadata(&a), std::fs::symlink_metadata(&b)) else { return false };
    if cfg!(windows) {
        let full = |p: &Path| Some((p.parent()?.canonicalize().ok()?, p.file_name()?.to_string_lossy().to_lowercase()));
        return full(&a).is_some_and(|x| Some(x) == full(&b));
    }
    id(x) == id(y)
}

/// The same contents: also true when one is a link to the other.
fn same_file(a: &Loc, b: &Loc) -> bool {
    a.same_fs(b) && matches!((a.fs.real_path(&a.path), b.fs.real_path(&b.path)), (Some(x), Some(y)) if x == y)
}

/// Would writing `dst` write into `src`? Sees through links, upper/lower case and archives.
fn inside(src: &Loc, dst: &Loc) -> bool {
    if src.contains(dst) {
        return true;
    }
    let Some(s) = src.fs.real_path(&src.path) else { return false };
    let me = src.local_path().and_then(|p| std::fs::metadata(p).ok()).and_then(id);
    let mut l = Some(dst.clone());
    while let Some(x) = l {
        let real = x.same_fs(src).then(|| x.fs.real_path(&x.path).or_else(|| x.parent().and_then(|p| p.fs.real_path(&p.path)))).flatten();
        if let Some(d) = real {
            let same = |a: &Path| std::fs::metadata(a).ok().and_then(id) == me;
            if d == s || d.starts_with(&format!("{s}/")) || (me.is_some() && Path::new(&d).ancestors().any(same)) {
                return true;
            }
        }
        l = x.fs.container();
    }
    false
}

/// Finder's "Locked" is copied along, and would keep the finished copy from getting its name.
#[cfg(target_os = "macos")]
fn unlock(p: &Path) -> Option<u32> {
    use std::os::macos::fs::MetadataExt;
    const LOCKED: u32 = 0x2 | 0x4; // UF_IMMUTABLE | UF_APPEND
    let f = std::fs::symlink_metadata(p).ok()?.st_flags();
    (f & LOCKED != 0).then(|| {
        set_flags(p, f & !LOCKED);
        f
    })
}
#[cfg(target_os = "macos")]
fn set_flags(p: &Path, f: u32) {
    if let Ok(c) = vfs::local::cpath(p) {
        unsafe { libc::chflags(c.as_ptr(), f) };
    }
}

#[cfg(not(target_os = "macos"))]
fn unlock(_: &Path) -> Option<u32> {
    None
}
#[cfg(not(target_os = "macos"))]
fn set_flags(_: &Path, _: u32) {}

fn copy_checked(ctl: &Ctl, src: &Loc, e: &Entry, dst: &Loc, there: Option<&Entry>, append: bool, verify: bool) -> io::Result<()> {
    copy_file(ctl, src, e, dst, there, append)?;
    if verify && digest(ctl, src, Algo::Sha256)? != digest(ctl, dst, Algo::Sha256)? {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Integrity check failed: source and destination don't match"));
    }
    Ok(())
}
fn copy_file(ctl: &Ctl, src: &Loc, e: &Entry, dst: &Loc, there: Option<&Entry>, append: bool) -> io::Result<()> {
    if there.is_some_and(|t| t.dir) {
        return Err(io::Error::new(io::ErrorKind::IsADirectory, format!("{} is a folder", dst.display())));
    }
    if let (Some(d), false) = (dst.local_path(), append) {
        // An existing link is written through, as every other program does.
        let d = if there.is_some_and(|t| t.link) { std::fs::canonicalize(&d).unwrap_or(d) } else { d };
        let tmp = d.with_file_name(vfs::temp_name());
        let r = match src.local_path() {
            Some(s) => native_copy(ctl, &s, &tmp),
            None => (|| {
                let mut r = src.fs.read(&src.path, 0)?;
                let mut w = std::fs::File::create(&tmp)?;
                check_len(e, ctl.pump(&mut r, &mut w)?)?;
                w.sync_all()?;
                #[cfg(unix)]
                if let Some(m) = e.mode.filter(|m| *m != 0) {
                    use std::os::unix::fs::PermissionsExt;
                    // Never import setuid/setgid from an archive or a server.
                    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(m & 0o777 | 0o200))?;
                }
                if let Some(ms) = e.mtime {
                    vfs::local::set_mtime(&tmp, ms)?;
                }
                Ok(())
            })(),
        }
        .and_then(|_| {
            let flags = unlock(&tmp);
            std::fs::rename(&tmp, &d)?;
            if let Some(f) = flags {
                set_flags(&d, f);
            }
            Ok(())
        });
        if r.is_err() {
            unlock(&tmp);
            let _ = std::fs::remove_file(&tmp);
        }
        return r;
    }
    if !append && src.same_fs(dst) {
        // The server's own copy, if it has that. Else, or if it fails, the long way round.
        let stop = || ctl.cancelled() || ctl.skip_file.load(Relaxed);
        if src.fs.copy(&src.path, &dst.path, e.size.unwrap_or(u64::MAX), &stop).is_ok() {
            if let Some(p) = dst.parent() {
                sizes::forget(&p);
            }
            return Ok(());
        }
        ctl.tick(0, &mut (Instant::now(), 0))?;
    }
    if append {
        // Asked anew each time: an attempt that failed may have added something.
        let start = dst.stat()?.size.unwrap_or(0);
        if e.size.is_some_and(|s| start > s) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is longer than the original", dst.display())));
        }
        let mut r = src.fs.read(&src.path, start)?;
        let mut w = dst.fs.write(&dst.path, true)?;
        check_len(e, start + ctl.pump(&mut r, &mut w)?)?;
        w.finish()?;
    } else {
        let mut r = src.fs.read(&src.path, 0)?;
        dst.store(&mut |w| check_len(e, ctl.pump(&mut r, w)?))?;
    }
    if let Some(m) = e.mode.filter(|m| *m != 0) {
        let _ = dst.fs.set_mode(&dst.path, m);
    }
    if let Some(t) = e.mtime {
        let _ = dst.fs.set_mtime(&dst.path, t);
    }
    Ok(())
}

fn check_len(e: &Entry, n: u64) -> io::Result<()> {
    match e.size {
        Some(s) if n < s => Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("{}: only {n} of {s} bytes could be read", e.name))),
        _ => Ok(()),
    }
}

/// `dst` is new. Contents, dates, permissions and extended attributes.
#[cfg(not(target_os = "macos"))]
fn native_copy(ctl: &Ctl, src: &Path, dst: &Path) -> io::Result<()> {
    let m = std::fs::metadata(src)?;
    if !m.is_file() {
        // Reading a pipe or a device could go on for ever.
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} is not a regular file", src.display())));
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    // Private until it has the permissions of the original.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut w = o.open(dst)?;
    let mut r = std::fs::File::open(src)?;
    let n = if cfg!(target_os = "linux") && ctl.limit.load(Relaxed) == 0 {
        // Between files `io::copy` leaves the work to the kernel, which only shares the blocks on btrfs and XFS.
        let (mut total, mut since) = (0, (Instant::now(), 0));
        loop {
            match io::copy(&mut (&mut r).take(8 << 20), &mut w)? {
                0 => break total,
                n => {
                    total += n;
                    ctl.tick(n, &mut since)?;
                }
            }
        }
    } else {
        ctl.pump(&mut r, &mut w)?
    };
    if n < m.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("{}: only {n} of {} bytes could be read", src.display(), m.len())));
    }
    // Close before the dates are set, or closing would change them.
    w.set_modified(m.modified()?)?;
    drop(w);
    vfs::local::copy_metadata(src, dst)?;
    std::fs::set_permissions(dst, m.permissions())
}

/// copyfile(3): APFS clones when possible, and keeps ACLs, extended attributes and tags.
#[cfg(target_os = "macos")]
fn native_copy(ctl: &Ctl, src: &Path, dst: &Path) -> io::Result<()> {
    struct Cx<'a> {
        ctl: &'a Ctl,
        seen: u64,
        since: (Instant, u64),
        stop: Option<io::Error>,
    }
    unsafe extern "C" fn cb(
        what: libc::c_int, stage: libc::c_int, st: libc::copyfile_state_t, _: *const libc::c_char, _: *const libc::c_char, cx: *mut c_void,
    ) -> libc::c_int {
        const DATA: libc::c_int = 4;
        const PROGRESS: libc::c_int = 4;
        const ERR: libc::c_int = 3;
        let why = io::Error::last_os_error();
        let cx = unsafe { &mut *(cx as *mut Cx) };
        if what == DATA && stage == PROGRESS {
            let mut n: libc::off_t = 0;
            unsafe { libc::copyfile_state_get(st, libc::COPYFILE_STATE_COPIED as u32, (&mut n as *mut libc::off_t).cast()) };
            let new = (n as u64).saturating_sub(cx.seen);
            cx.seen = n as u64;
            if let Err(e) = cx.ctl.tick(new, &mut cx.since) {
                cx.stop = Some(e);
                return 2; // COPYFILE_QUIT
            }
        }
        if what == DATA && stage == ERR {
            // To "continue" would mean trying the same write again, for ever on a full disk.
            cx.stop = Some(why);
            return 2;
        }
        0 // COPYFILE_CONTINUE
    }
    let (s, d) = (vfs::local::cpath(src)?, vfs::local::cpath(dst)?);
    let mut cx = Cx { ctl, seen: 0, since: (Instant::now(), 0), stop: None };
    unsafe {
        let st = libc::copyfile_state_alloc();
        libc::copyfile_state_set(st, libc::COPYFILE_STATE_STATUS_CB as u32, cb as *const c_void);
        libc::copyfile_state_set(st, libc::COPYFILE_STATE_STATUS_CTX as u32, (&mut cx as *mut Cx).cast());
        let rc = libc::copyfile(s.as_ptr(), d.as_ptr(), st, libc::COPYFILE_CLONE | libc::COPYFILE_ACL | libc::COPYFILE_STAT | libc::COPYFILE_XATTR | libc::COPYFILE_DATA);
        let e = io::Error::last_os_error();
        libc::copyfile_state_free(st);
        match cx.stop {
            Some(e) => Err(e),
            None if rc != 0 => Err(e),
            None => Ok(()),
        }
    }
}

#[cfg(target_os = "macos")]
pub fn move_to_trash(p: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()));
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None).map_err(|e| io::Error::other(e.localizedDescription().to_string()))
}

/// GLib knows where the trash of each disk is.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn move_to_trash(p: &Path) -> io::Result<()> {
    let o = std::process::Command::new("gio").arg("trash").arg("--").arg(p).stdin(std::process::Stdio::null()).output().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => io::Error::new(e.kind(), "`gio` (part of GLib) is needed for the trash. Without it, files can only be deleted for good."),
        _ => e,
    })?;
    if o.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&o.stderr).trim().to_string())) }
}
#[cfg(windows)]
pub fn move_to_trash(p: &Path) -> io::Result<()> {
    use windows_sys::Win32::UI::Shell::*;
    let mut from = vfs::local::wide(&vfs::local::plain(p));
    // The list ends with an empty name.
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    (op.wFunc, op.pFrom) = (FO_DELETE, from.as_ptr());
    // Windows asks by itself before it deletes something the Recycle Bin cannot take.
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING) as u16;
    match unsafe { SHFileOperationW(&mut op) } {
        0 if op.fAnyOperationsAborted == 0 => Ok(()),
        0 => Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled")),
        e => Err(io::Error::other(format!("The Recycle Bin did not take it (error {e:#x})"))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Algo {
    Adler32,
    Crc32,
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}
impl Algo {
    pub const ALL: [(Algo, &'static str); 8] = [
        (Algo::Adler32, "Adler32"), (Algo::Crc32, "CRC32"), (Algo::Md5, "MD5"), (Algo::Sha1, "SHA-1"), (Algo::Sha224, "SHA-224"),
        (Algo::Sha256, "SHA-256"), (Algo::Sha384, "SHA-384"), (Algo::Sha512, "SHA-512"),
    ];
}

pub fn digest(ctl: &Ctl, l: &Loc, a: Algo) -> io::Result<String> {
    use sha2::Digest;
    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
    struct Feed<F: FnMut(&[u8])>(F);
    impl<F: FnMut(&[u8])> Write for Feed<F> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            (self.0)(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut r = l.fs.read(&l.path, 0)?;
    macro_rules! sum {
        ($h:expr) => {{
            let mut h = $h;
            ctl.pump(&mut r, &mut Feed(|b: &[u8]| h.update(b)))?;
            h
        }};
    }
    Ok(match a {
        Algo::Crc32 => format!("{:08x}", sum!(crc32fast::Hasher::new()).finalize()),
        Algo::Adler32 => {
            let mut h = adler2::Adler32::new();
            ctl.pump(&mut r, &mut Feed(|b: &[u8]| h.write_slice(b)))?;
            format!("{:08x}", h.checksum())
        }
        Algo::Md5 => hex(&sum!(md5::Md5::new()).finalize()),
        Algo::Sha1 => hex(&sum!(sha1::Sha1::new()).finalize()),
        Algo::Sha224 => hex(&sum!(sha2::Sha224::new()).finalize()),
        Algo::Sha256 => hex(&sum!(sha2::Sha256::new()).finalize()),
        Algo::Sha384 => hex(&sum!(sha2::Sha384::new()).finalize()),
        Algo::Sha512 => hex(&sum!(sha2::Sha512::new()).finalize()),
    })
}

/// (files, folders, bytes) below `items`, updated as it goes; used for totals and the Properties dialog.
pub fn measure(items: &[Item], stop: &AtomicBool, tell: &mut dyn FnMut(u64, u64, u64)) -> (u64, u64, u64) {
    fn go(l: &Loc, e: &Entry, stop: &AtomicBool, t: &mut (u64, u64, u64), tell: &mut dyn FnMut(u64, u64, u64)) {
        if stop.load(Relaxed) {
            return;
        }
        if e.dir && !e.link {
            t.1 += 1;
            let was = t.2;
            for k in l.list().unwrap_or_default() {
                go(&l.join(&k.name), &k, stop, t, tell);
            }
            if !stop.load(Relaxed) {
                sizes::put(l, t.2 - was, e.mtime);
            }
        } else {
            t.0 += 1;
            t.2 += e.size.unwrap_or(0);
        }
        tell(t.0, t.1, t.2);
    }
    let mut t = (0, 0, 0);
    for (l, e) in items {
        go(l, e, stop, &mut t, tell);
    }
    t
}

/// What a path typed into a copy/move dialog means: the folder to put things in, and a new name if any.
/// Same rules as Java's `PathUtils.resolveDestination`.
pub fn destination(text: &str, base: &Loc, single: bool) -> io::Result<(Loc, Option<String>)> {
    let t = text.trim();
    if t.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Empty path"));
    }
    let unix = t.replace('\\', "/");
    let t = if cfg!(windows) && !t.contains("://") { &unix } else { t };
    let full = t.starts_with(['/', '~']) || t.contains("://") || vfs::has_drive(t);
    let bad = || io::Error::new(io::ErrorKind::NotFound, format!("This folder doesn't exist: {t}"));
    if !full && !t.contains('/') && t != "." && t != ".." {
        // A bare name: a folder here, or a new name for the file.
        let l = base.join(t);
        return match l.lookup()? {
            Some(e) if e.dir => Ok((l, None)),
            _ if single => Ok((base.clone(), Some(t.into()))),
            _ => Err(bad()),
        };
    }
    let l = if full { vfs::resolve(t)? } else { vfs::resolve(&format!("{}/{t}", base.display()))? };
    if l.path == "/" {
        return Ok((l, None));
    }
    match l.lookup()? {
        Some(e) if e.dir => Ok((l, None)),
        // Existing archives can be copied into.
        Some(e) if e.is_archive() && matches!(vfs::archive::Kind::of(&e.name), Some(vfs::archive::Kind::Rw(_))) && !single => {
            Ok((l.open_archive()?, None))
        }
        _ if single && !t.ends_with('/') => {
            let p = l.parent().ok_or_else(bad)?;
            if p.path != "/" && !p.lookup()?.is_some_and(|e| e.dir) {
                return Err(bad());
            }
            Ok((p, Some(l.name())))
        }
        _ => Err(bad()),
    }
}
