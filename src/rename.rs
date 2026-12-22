//! Batch rename masks, a port of `BatchRenameDialog`'s tokens:
//! `[N]`, `[N2-5]`, `[N2,3]`, `[N-3-]`, `[E]`, `[P]`, `[C start,step,digits]`, `[YMDhms]`, `[[]`.
use crate::util::local_parts;
use crate::vfs::Entry;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Case {
    Unchanged,
    Lower,
    Upper,
    FirstUpper,
    WordUpper,
}
#[derive(Clone, Debug)]
pub struct Options {
    pub mask: String,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case: Case,
    pub start: i64,
    pub step: i64,
    pub digits: usize,
}
impl Default for Options {
    fn default() -> Self {
        Options { mask: "[N].[E]".into(), search: "".into(), replace: "".into(), regex: false, case: Case::Unchanged, start: 1, step: 1, digits: 1 }
    }
}

struct Scan<'a> {
    s: &'a str,
}
impl Scan<'_> {
    fn int(&mut self, def: i64) -> i64 {
        let n = self.s.char_indices().take_while(|(i, c)| c.is_ascii_digit() || (*c == '-' && *i == 0)).count();
        let (a, b) = self.s.split_at(n);
        self.s = b;
        a.parse().unwrap_or(def)
    }
    fn ch(&mut self) -> Option<char> {
        let c = self.s.chars().next()?;
        self.s = &self.s[c.len_utf8()..];
        Some(c)
    }
}

fn part(s: &str, spec: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len() as i64;
    let mut sc = Scan { s: spec };
    let mut start = sc.int(0);
    let (mut end, mut count) = (0, 0);
    match sc.ch() {
        Some('-') => end = sc.int(999),
        Some(',') => count = sc.int(0),
        _ => {}
    }
    if start < 0 {
        start = (len + start + 1).max(1);
    }
    if end < 0 {
        end += len + 1;
    }
    if start == 0 {
        return s.into();
    }
    if count > 0 {
        end = start + count - 1;
    } else if end == 0 {
        end = start;
    }
    if start > end || start > len {
        return String::new();
    }
    chars[start as usize - 1..end.min(len) as usize].iter().collect()
}

fn mask(o: &Options, e: &Entry, parent: &str, index: usize) -> String {
    let (stem, ext) = e.name.rsplit_once('.').unwrap_or((&e.name, ""));
    let mut out = String::new();
    let mut rest = o.mask.as_str();
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(j) = rest.find(']') else { break };
        let t = &rest[1..j];
        rest = &rest[j + 1..];
        let arg = t.get(1..).unwrap_or("");
        match t.chars().next() {
            None => {}
            Some('N') => out += &part(stem, arg),
            Some('E') => out += &part(ext, arg),
            Some('P') => out += &part(parent, arg),
            Some('C') => {
                let mut sc = Scan { s: arg };
                let (mut step, mut digits) = (o.step, o.digits as i64);
                let start = sc.int(o.start);
                if sc.ch() == Some(',') {
                    step = sc.int(step);
                    if sc.ch() == Some(',') {
                        digits = sc.int(digits);
                    }
                }
                let n = start + step * index as i64;
                let sign = if n < 0 { "-" } else { "" };
                out += &format!("{sign}{:0w$}", n.abs(), w = digits.clamp(1, 32) as usize);
            }
            Some('Y' | 'M' | 'D' | 'h' | 'm' | 's') => {
                let p = local_parts(e.mtime.unwrap_or(0));
                for c in t.chars() {
                    if let Some(k) = "YMDhms".find(c) {
                        out += &if k == 0 { format!("{:04}", p[0]) } else { format!("{:02}", p[k]) };
                    }
                }
            }
            Some('[') => out.push('['),
            Some(_) => out += &format!("[{t}]"),
        }
    }
    out + rest
}

fn recase(s: &str, c: Case) -> String {
    match c {
        Case::Unchanged => s.into(),
        Case::Lower => s.to_lowercase(),
        Case::Upper => s.to_uppercase(),
        Case::FirstUpper => {
            let mut it = s.chars();
            it.next().map(|f| f.to_uppercase().collect::<String>() + &it.as_str().to_lowercase()).unwrap_or_default()
        }
        Case::WordUpper => {
            let mut after = true;
            s.chars().flat_map(|c| {
                let up = after && c != ' ';
                after = c == ' ';
                if up { c.to_uppercase().collect::<Vec<_>>() } else { vec![c] }
            }).collect()
        }
    }
}

/// New name for every file, in order. Fails only on an invalid regular expression.
pub fn preview(files: &[Entry], parent: &str, o: &Options) -> Result<Vec<String>, String> {
    let re = (o.regex && !o.search.is_empty()).then(|| regex::Regex::new(&o.search)).transpose().map_err(|e| e.to_string())?;
    Ok(files.iter().enumerate().map(|(i, e)| {
        let mut n = mask(o, e, parent, i);
        // "[N].[E]" on a file without extension must not leave a trailing dot.
        if !e.name.contains('.') && o.mask.ends_with(".[E]") {
            n.pop();
        }
        if let Some(re) = &re {
            n = re.replace_all(&n, o.replace.as_str()).into_owned();
        } else if !o.search.is_empty() {
            n = n.replace(&o.search, &o.replace);
        }
        recase(&n, o.case)
    }).collect())
}

/// Why this set of names cannot be applied, given everything else in the folder.
pub fn problems(files: &[Entry], new: &[String], others: &[String]) -> Vec<Option<&'static str>> {
    use std::collections::HashMap;
    // APFS is case-insensitive by default.
    let mut n: HashMap<String, usize> = HashMap::new();
    for x in new {
        *n.entry(x.to_lowercase()).or_default() += 1;
    }
    let moving: std::collections::HashSet<&str> = files.iter().map(|e| e.name.as_str()).collect();
    new.iter().map(|x| {
        if x.is_empty() || x == "." || x == ".." || x.contains('/') {
            Some("invalid")
        } else if n[&x.to_lowercase()] > 1 || others.iter().any(|o| o.eq_ignore_ascii_case(x) && !moving.contains(o.as_str())) {
            Some("duplicate")
        } else {
            None
        }
    }).collect()
}

/// Orders renames so none lands on a name still in use; cycles (a→b, b→a) go through a temporary name.
pub fn plan(pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut todo: Vec<_> = pairs.into_iter().filter(|(a, b)| a != b).collect();
    let mut out = vec![];
    while !todo.is_empty() {
        let free = todo.iter().position(|(a, b)| !todo.iter().any(|(x, _)| x != a && x.to_lowercase() == b.to_lowercase()));
        match free {
            Some(i) => out.push(todo.remove(i)),
            None => {
                let tmp = format!(".rustcommander-rename-{}", out.len());
                out.push((todo[0].0.clone(), tmp.clone()));
                todo[0].0 = tmp;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn one(m: &str, name: &str) -> String {
        let o = Options { mask: m.into(), ..Default::default() };
        preview(&[Entry::new(name, false)], "Parent", &o).unwrap().remove(0)
    }
    #[test]
    fn tokens() {
        assert_eq!(one("[N].[E]", "abc.tar.gz"), "abc.tar.gz");
        assert_eq!(one("[N].[E]", "README"), "README");
        assert_eq!(one("[N2-3]", "abcdef.x"), "bc");
        assert_eq!(one("[N2,3]", "abcdef.x"), "bcd");
        assert_eq!(one("[N3-]", "abcdef.x"), "cdef");
        assert_eq!(one("[N-2-]", "abcdef.x"), "ef");
        assert_eq!(one("[N2]", "abcdef.x"), "b");
        assert_eq!(one("[N9-12]", "abc.x"), "");
        assert_eq!(one("[P]_[C5,2,3]", "a"), "Parent_005");
        assert_eq!(one("[[]x[Q]", "a"), "[x[Q]");
        assert_eq!(one("a[N", "b"), "a[N");
        assert_eq!(one("[N1-1]", "é.x"), "é");
    }
    #[test]
    fn counter_case_search() {
        let f = [Entry::new("one two.TXT", false), Entry::new("x.TXT", false)];
        let o = Options { mask: "[C]-[N].[E]".into(), start: 9, digits: 2, case: Case::WordUpper, ..Default::default() };
        assert_eq!(preview(&f, "", &o).unwrap(), ["09-one Two.TXT", "10-x.TXT"]);
        let o = Options { search: "(\\w+) (\\w+)".into(), replace: "$2 $1".into(), regex: true, ..Default::default() };
        assert_eq!(preview(&f, "", &o).unwrap()[0], "two one.TXT");
        assert!(preview(&f, "", &Options { search: "(".into(), regex: true, ..Default::default() }).is_err());
    }
    #[test]
    fn plans_never_collide() {
        let p = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        for case in [p(&[("a", "b"), ("b", "c")]), p(&[("a", "b"), ("b", "a")]), p(&[("a", "b"), ("b", "c"), ("c", "a")]), p(&[("a", "A")])] {
            let mut names: std::collections::BTreeMap<String, String> = case.iter().map(|(a, _)| (a.clone(), a.clone())).collect();
            for (a, b) in plan(case.clone()) {
                let v = names.remove(&a).unwrap();
                assert!(names.insert(b, v).is_none());
            }
            for (a, b) in case {
                assert_eq!(names[&b], a);
            }
        }
    }
    #[test]
    fn finds_problems() {
        let f = [Entry::new("a", false), Entry::new("b", false)];
        let s = |v: [&str; 2]| v.map(String::from);
        assert_eq!(problems(&f, &s(["x", "X"]), &[]), [Some("duplicate"); 2]);
        assert_eq!(problems(&f, &s(["b", "c/d"]), &s(["a", "b"])), [None, Some("invalid")]);
        assert_eq!(problems(&f, &s(["z", "b"]), &s(["z", "b"])), [Some("duplicate"), None]);
    }
}
