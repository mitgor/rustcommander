//! Port of `FileComparator`: folders first, then the criterion, then natural or lexicographic names.
use crate::vfs::Entry;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Hash)]
pub enum Column {
    Extension,
    Name,
    Size,
    Date,
    Permissions,
    Owner,
    Group,
}
impl Column {
    /// Display order of the Java table.
    pub const ALL: [Column; 7] = [Column::Extension, Column::Name, Column::Size, Column::Date, Column::Permissions, Column::Owner, Column::Group];
    pub fn key(self) -> &'static str {
        match self {
            Column::Extension => "extension",
            Column::Name => "name",
            Column::Size => "size",
            Column::Date => "date",
            Column::Permissions => "permissions",
            Column::Owner => "owner",
            Column::Group => "group",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Sort {
    pub by: Column,
    pub asc: bool,
}

/// Rough equivalent of a tertiary-strength collator: base letters first, then accents/case.
fn fold(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(char::to_lowercase)
}
fn collate(a: &str, b: &str) -> Ordering {
    fold(a).cmp(fold(b)).then_with(|| b.cmp(a))
}
/// Splits at the first run of digits.
fn number(s: &str) -> Option<(&str, &str)> {
    let i = s.find(|c: char| c.is_ascii_digit())?;
    let n = s[i..].find(|c: char| !c.is_ascii_digit()).map_or(s.len(), |n| i + n);
    Some((&s[..i], s[i..n].trim_start_matches('0')))
}
pub fn names(a: &str, b: &str, natural: bool) -> Ordering {
    if natural
        && let (Some((p, x)), Some((q, y))) = (number(a), number(b))
        && fold(p).eq(fold(q))
    {
        let o = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
        if o != Ordering::Equal {
            return o;
        }
    }
    collate(a, b)
}

pub fn compare(a: &Entry, b: &Entry, s: Sort, folders_first: bool, natural: bool) -> Ordering {
    if folders_first && a.dir != b.dir {
        return b.dir.cmp(&a.dir);
    }
    let text = |x: &Option<std::sync::Arc<str>>| x.as_deref().unwrap_or("").to_lowercase();
    let size = |e: &Entry| e.size.unwrap_or(if e.dir { 0 } else { u64::MAX });
    let o = match s.by {
        Column::Name => Ordering::Equal,
        Column::Size => size(a).cmp(&size(b)),
        Column::Date => a.mtime.cmp(&b.mtime),
        Column::Permissions => a.mode.cmp(&b.mode),
        Column::Extension => a.ext().to_lowercase().cmp(&b.ext().to_lowercase()),
        Column::Owner => text(&a.owner).cmp(&text(&b.owner)),
        Column::Group => text(&a.group).cmp(&text(&b.group)),
    }
    .then_with(|| names(&a.name, &b.name, natural));
    if s.asc { o } else { o.reverse() }
}

#[test]
fn order() {
    let mk = |n: &str, d: bool, s: u64| Entry { size: Some(s), ..Entry::new(n, d) };
    let mut v = vec![mk("file10", false, 1), mk("File2", false, 3), mk("b", true, 0), mk("a.txt", false, 2), mk("Z", true, 0), mk("file002", false, 9)];
    let mut run = |by, asc, ff, nat| {
        v.sort_by(|a, b| compare(a, b, Sort { by, asc }, ff, nat));
        v.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(run(Column::Name, true, true, true), "b Z a.txt file002 File2 file10");
    assert_eq!(run(Column::Name, false, true, true), "Z b file10 File2 file002 a.txt");
    assert_eq!(run(Column::Name, true, false, false), "a.txt b file002 file10 File2 Z");
    assert_eq!(run(Column::Size, true, true, true), "b Z file10 a.txt File2 file002");
}
