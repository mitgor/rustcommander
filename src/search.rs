//! Recursive search with the Java dialog's options.
use crate::vfs::{Entry, Loc};
use regex::{Regex, RegexBuilder, bytes};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub struct Query {
    pub name: String,
    pub case: bool,
    pub regex: bool,
    pub text: String,
    pub text_case: bool,
    pub text_regex: bool,
    pub in_subfolders: bool,
    pub in_archives: bool,
    pub in_hidden: bool,
    pub in_symlinks: bool,
    pub for_folders: bool,
    pub for_archives: bool,
    pub for_hidden: bool,
    pub for_symlinks: bool,
    /// 0 = unlimited.
    pub depth: usize,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
}
impl Default for Query {
    fn default() -> Self {
        Query {
            name: "*".into(), case: false, regex: false, text: "".into(), text_case: false, text_regex: false,
            in_subfolders: true, in_archives: false, in_hidden: false, in_symlinks: false,
            for_folders: true, for_archives: true, for_hidden: false, for_symlinks: true,
            depth: 0, min_size: None, max_size: None,
        }
    }
}

/// `*`, `?` and `\` escapes; everything else is literal.
pub fn wildcard(p: &str) -> String {
    let mut o = String::new();
    let mut it = p.chars();
    while let Some(c) = it.next() {
        match c {
            '*' => o += ".*",
            '?' => o.push('.'),
            '\\' => o += &regex::escape(&it.next().unwrap_or('\\').to_string()),
            c => o += &regex::escape(&c.to_string()),
        }
    }
    o
}
pub fn name_regex(p: &str, case: bool, is_regex: bool) -> Result<Regex, String> {
    let p = if is_regex { p.into() } else { wildcard(p) };
    RegexBuilder::new(&format!("^(?:{p})$")).case_insensitive(!case).dot_matches_new_line(true).build().map_err(|e| e.to_string())
}

struct Matcher {
    q: Query,
    name: Regex,
    text: Option<bytes::Regex>,
}
impl Matcher {
    fn hit(&self, loc: &Loc, e: &Entry) -> bool {
        let q = &self.q;
        if (e.dir && !q.for_folders) || (e.is_archive() && !q.for_archives) || (e.hidden && !q.for_hidden) || (e.link && !q.for_symlinks) {
            return false;
        }
        if !self.name.is_match(&e.name) {
            return false;
        }
        if q.min_size.is_some() || q.max_size.is_some() {
            let Some(s) = e.size.filter(|_| !e.dir) else { return false };
            if q.min_size.is_some_and(|m| s < m) || q.max_size.is_some_and(|m| s > m) {
                return false;
            }
        }
        match &self.text {
            Some(re) => !e.dir && contains(loc, re).unwrap_or(false),
            None => true,
        }
    }
}
/// Scans in overlapping blocks, so that huge files are not loaded whole.
/// ponytail: a match longer than the 64 KB overlap can be missed at a block edge.
fn contains(loc: &Loc, re: &bytes::Regex) -> std::io::Result<bool> {
    const BLOCK: usize = 1 << 20;
    const KEEP: usize = 1 << 16;
    let mut r = loc.fs.read(&loc.path, 0)?;
    let mut buf = Vec::with_capacity(BLOCK + KEEP);
    loop {
        let n = (&mut r).take(BLOCK as u64).read_to_end(&mut buf)?;
        if re.is_match(&buf) {
            return Ok(true);
        }
        if n < BLOCK {
            return Ok(false);
        }
        buf.drain(..buf.len() - KEEP);
    }
}

/// Breadth-first, reporting matches folder by folder. Unreadable folders are skipped, as in the Java app.
pub fn run(root: &Loc, q: Query, stop: &AtomicBool, mut found: impl FnMut(Vec<(Loc, Entry)>)) -> Result<(), String> {
    let name = name_regex(&q.name, q.case, q.regex)?;
    let text = (!q.text.is_empty())
        .then(|| {
            let p = if q.text_regex { q.text.clone() } else { regex::escape(&q.text) };
            bytes::RegexBuilder::new(&p).case_insensitive(!q.text_case).multi_line(true).build().map_err(|e| e.to_string())
        })
        .transpose()?;
    let m = Matcher { name, text, q };
    let mut seen = std::collections::HashSet::new();
    let mut level = vec![root.clone()];
    let mut depth = 0;
    while !level.is_empty() && (m.q.depth == 0 || depth < m.q.depth) {
        let mut next = vec![];
        for dir in &level {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let Ok(entries) = dir.list() else { continue };
            let mut hits = vec![];
            for e in entries {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let loc = dir.join(&e.name);
                if m.hit(&loc, &e) {
                    hits.push((loc.clone(), e.clone()));
                }
                if (e.hidden && !m.q.in_hidden) || (e.link && !m.q.in_symlinks) {
                    continue;
                }
                if e.dir && m.q.in_subfolders {
                    // A link loop would otherwise never end.
                    if m.q.in_symlinks
                        && let Some(p) = loc.local_path().and_then(|p| std::fs::canonicalize(p).ok())
                        && !seen.insert(p)
                    {
                        continue;
                    }
                    next.push(loc);
                } else if e.is_archive()
                    && m.q.in_archives
                    && let Ok(a) = loc.open_archive()
                {
                    next.push(a);
                }
            }
            if !hits.is_empty() {
                found(hits);
            }
        }
        level = next;
        depth += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wildcards() {
        let m = |p: &str, s: &str| name_regex(p, false, false).unwrap().is_match(s);
        assert!(m("*.TXT", "a.txt") && m("a?c", "abc") && m("a\\*", "a*") && !m("a\\*", "ab") && !m("a", "ab") && m("(x)+", "(x)+"));
        assert!(name_regex("(", false, true).is_err());
    }
    fn root_link(p: &std::path::Path) {
        let p = p.to_str().unwrap();
        let l = Loc::local(format!("{p}/a/loop"));
        l.fs.symlink(&Loc::local(p).path, &l.path).unwrap();
    }
    #[test]
    fn finds() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("a/b/.h")).unwrap();
        for (f, c) in [("a/x.txt", "hello"), ("a/b/y.txt", "World"), ("a/b/.h/z.txt", "world"), ("q.bin", "zz")] {
            std::fs::write(p.join(f), c).unwrap();
        }
        root_link(p);
        let root = Loc::local(p.to_str().unwrap());
        let go = |q: Query| {
            let mut v = vec![];
            run(&root, q, &AtomicBool::new(false), |h| v.extend(h.into_iter().map(|x| x.1.name))).unwrap();
            v.sort();
            v.dedup();
            v.join(" ")
        };
        let q = |n: &str| Query { name: n.into(), ..Default::default() };
        assert_eq!(go(q("*.txt")), "x.txt y.txt");
        assert_eq!(go(Query { depth: 2, ..q("*.txt") }), "x.txt");
        assert_eq!(go(Query { in_hidden: true, text: "world".into(), ..q("*") }), "y.txt z.txt");
        assert_eq!(go(Query { text: "world".into(), text_case: true, ..q("*") }), "");
        assert_eq!(go(Query { in_symlinks: true, ..q("q*") }), "q.bin");
        assert_eq!(go(Query { min_size: Some(5), ..q("*") }), "x.txt y.txt");
    }
}
