//! Folder sizes found so far, by F3 or in passing by anything else that counts a tree.
use crate::jobs::measure;
use crate::vfs::{Entry, Loc};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};

/// Size, and the folder's date at that time: with another date its contents are no longer the same.
// ponytail: a change by another program deeper down goes unnoticed until F3 is pressed again; FSEvents would tell.
static KNOWN: LazyLock<Mutex<HashMap<String, (u64, Option<i64>)>>> = LazyLock::new(Default::default);
type Count = Arc<(AtomicU64, AtomicBool)>;
/// What is being counted: bytes so far, and whether to stop.
static COUNTING: LazyLock<Mutex<HashMap<String, Count>>> = LazyLock::new(Default::default);

pub fn put(l: &Loc, size: u64, mtime: Option<i64>) {
    KNOWN.lock().unwrap().insert(l.display(), (size, mtime));
}
/// Something in `l` changes: its size and those of all folders around it are unknown again.
pub fn forget(l: &Loc) {
    let mut l = Some(l.clone());
    while let Some(x) = l {
        KNOWN.lock().unwrap().remove(&x.display());
        l = x.parent();
    }
}
/// `l` was moved or deleted, or part of what is in it.
pub fn forget_tree(l: &Loc) {
    let (me, below) = (l.display(), l.display() + "/");
    KNOWN.lock().unwrap().retain(|k, _| *k != me && !k.starts_with(&below));
    forget(l);
}
/// Gives the folders among `rows`, the contents of `dir`, their sizes if known.
pub fn fill(dir: &Loc, rows: &mut [Entry]) {
    let known = KNOWN.lock().unwrap();
    for e in rows.iter_mut().filter(|e| e.dir) {
        e.size = if known.is_empty() { None } else { known.get(&dir.join(&e.name).display()).filter(|k| k.1 == e.mtime).map(|k| k.0) };
    }
}
/// Bytes found so far if `l` is being counted.
pub fn counting(l: &Loc) -> Option<u64> {
    let c = COUNTING.lock().unwrap();
    if c.is_empty() { None } else { c.get(&l.display()).map(|c| c.0.load(Relaxed)) }
}
pub fn stop() {
    COUNTING.lock().unwrap().values().for_each(|c| c.1.store(true, Relaxed));
}
/// Counts a folder anew, and with it every folder inside. Takes as long as it takes.
pub fn count(l: &Loc, e: &Entry) {
    let (key, c) = (l.display(), Count::default());
    {
        let mut all = COUNTING.lock().unwrap();
        if all.contains_key(&key) {
            return;
        }
        all.insert(key.clone(), c.clone());
    }
    let old = KNOWN.lock().unwrap().get(&key).map(|k| k.0);
    // A link to a folder was asked for by name, so what it leads to is meant.
    let e = Entry { link: false, ..e.clone() };
    let size = measure(&[(l.clone(), e)], &c.1, &mut |_, _, b| c.0.store(b, Relaxed)).2;
    if !c.1.load(Relaxed) && old.is_some_and(|o| o != size)
        && let Some(p) = l.parent()
    {
        forget(&p);
    }
    COUNTING.lock().unwrap().remove(&key);
}
