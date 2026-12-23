use rustcommander::jobs::*;
use rustcommander::vfs::archive::PACK_FORMATS;
use rustcommander::vfs::{Entry, Loc, resolve};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;

/// Scripted user: fixed collision answer, errors are recorded and skipped.
struct User {
    on: OnExists,
    rename: Option<&'static str>,
    password: Option<&'static str>,
    log: Mutex<Vec<String>>,
}
fn user(on: OnExists) -> User {
    User { on, rename: None, password: None, log: Default::default() }
}
impl JobUi for User {
    fn collision(&self, k: Conflict, _: (&Loc, &Entry), d: (&Loc, Option<&Entry>)) -> Answer {
        self.log.lock().unwrap().push(format!("{k:?}"));
        match self.rename {
            Some(n) if d.0.name() != n => Answer::RenameTo(n.into()),
            _ => Answer::Do { how: self.on, all: false },
        }
    }
    fn error(&self, m: &str, e: &io::Error) -> OnError {
        self.log.lock().unwrap().push(format!("{m}: {e}"));
        OnError::Skip
    }
    fn password(&self, _: &str) -> Option<String> {
        self.password.map(Into::into)
    }
}
fn log(u: &User) -> Vec<String> {
    u.log.lock().unwrap().clone()
}
fn loc(p: impl AsRef<Path>) -> Loc {
    Loc::local(p.as_ref().to_str().unwrap())
}
fn item(l: Loc) -> Item {
    let e = l.stat().unwrap();
    (l, e)
}
/// path → contents, for a whole tree.
fn tree(p: &Path) -> BTreeMap<String, String> {
    fn go(b: &Path, p: &Path, m: &mut BTreeMap<String, String>) {
        for e in fs::read_dir(p).unwrap().flatten() {
            let (p, k) = (e.path(), e.path().strip_prefix(b).unwrap().to_str().unwrap().replace('\\', "/"));
            let t = e.file_type().unwrap();
            if t.is_symlink() {
                m.insert(k, format!("-> {}", fs::read_link(&p).unwrap().display()));
            } else if t.is_dir() {
                m.insert(k + "/", String::new());
                go(b, &p, m);
            } else {
                m.insert(k, String::from_utf8_lossy(&fs::read(&p).unwrap()).into());
            }
        }
    }
    let mut m = BTreeMap::new();
    go(p, p, &mut m);
    m
}
fn link(to: impl AsRef<Path>, at: impl AsRef<Path>) {
    let (to, l) = (to.as_ref(), loc(at));
    let to = if to.is_absolute() { loc(to).path } else { to.to_str().unwrap().into() };
    l.fs.symlink(&to, &l.path).unwrap();
}
fn sample(p: &Path) {
    fs::create_dir_all(p.join("d/sub")).unwrap();
    fs::write(p.join("d/one.txt"), "one").unwrap();
    fs::write(p.join("d/sub/zwei ü.txt"), "zwei").unwrap();
    fs::write(p.join("d/empty"), "").unwrap();
    link("one.txt", p.join("d/link"));
}

#[test]
fn copy_move_delete_local() {
    let t = tempfile::tempdir().unwrap();
    let (a, b, c) = (t.path().join("a"), t.path().join("b"), t.path().join("c"));
    for d in [&a, &b, &c] {
        fs::create_dir(d).unwrap();
    }
    sample(&a);
    let (ctl, u) = (Ctl::default(), user(OnExists::Skip));
    let mut j = Job::new(&ctl, &u);
    j.verify = true;
    j.transfer(&[item(loc(a.join("d")))], &loc(&b), None, false);
    assert_eq!(tree(&a), tree(&b));
    // What is counted for the progress display is what gets done: d, one.txt, sub, zwei, empty, link.
    let (files, dirs, bytes) = measure(&[item(loc(a.join("d")))], &false.into(), &mut |_, _, _| {});
    assert_eq!((files + dirs, bytes), (ctl.files_done.load(Relaxed), ctl.bytes_done.load(Relaxed)));
    // A copy as small as this can be over before the counting is.
    assert!([0, 6].contains(&ctl.files_total.load(Relaxed)));
    let date = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(date(&a.join("d/one.txt")), date(&b.join("d/one.txt")));
    // Move merges folders; skipped files stay behind together with their folder.
    fs::write(b.join("d/one.txt"), "other").unwrap();
    let before = tree(&b);
    j.transfer(&[item(loc(a.join("d")))], &loc(&b), None, true);
    assert_eq!(tree(&b), before);
    assert_eq!(tree(&a).len(), 6);
    let u = user(OnExists::Overwrite);
    let mut j = Job::new(&ctl, &u);
    j.transfer(&[item(loc(a.join("d")))], &loc(&b), None, true);
    assert_eq!(fs::read_to_string(b.join("d/one.txt")).unwrap(), "one");
    assert!(tree(&a).is_empty(), "{:?}", tree(&a));
    j.transfer(&[item(loc(b.join("d")))], &loc(&c), Some("renamed"), true);
    assert!(tree(&b).is_empty() && c.join("renamed/sub/zwei ü.txt").exists());
    // Deleting a folder removes links, never what they point to.
    fs::write(t.path().join("keep"), "k").unwrap();
    link(t.path(), c.join("renamed/up"));
    j.delete(&[item(loc(c.join("renamed")))], false);
    assert!(tree(&c).is_empty() && t.path().join("keep").exists());
    assert!(log(&u).iter().all(|l| l == "Exists"), "{:?}", log(&u));
}

/// Small files are copied several at a time; none of that may show in the result.
#[test]
fn many_small_files() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    for d in 0..30 {
        let f = p.join(format!("a/{}/{d}", d % 3));
        fs::create_dir_all(&f).unwrap();
        (0..50).for_each(|n| fs::write(f.join(format!("{n}")), format!("{d} {n}")).unwrap());
    }
    fs::write(p.join("a/large"), vec![7; 3 << 20]).unwrap();
    let old = |d: &str| {
        let l = loc(p.join(d));
        l.fs.set_mtime(&l.path, 1_000_000_000_000).unwrap()
    };
    ["a/0/3", "a/0", "a"].into_iter().for_each(old);
    for d in ["b", "c", "x", "y", "z"] {
        fs::create_dir(p.join(d)).unwrap();
    }
    let run = |on, items: &[&str], to: &str, mv| {
        let (ctl, u) = (Ctl::default(), user(on));
        let items: Vec<Item> = items.iter().map(|i| item(loc(p.join(i)))).collect();
        Job::new(&ctl, &u).transfer(&items, &loc(p.join(to)), None, mv);
        (log(&u), ctl.files_done.load(Relaxed), ctl.bytes_done.load(Relaxed))
    };
    let (files, dirs, bytes) = measure(&[item(loc(p.join("a")))], &false.into(), &mut |_, _, _| {});
    assert_eq!(run(OnExists::Ask, &["a"], "b", false), (vec![], files + dirs, bytes));
    assert_eq!(tree(&p.join("a")), tree(&p.join("b/a")));
    // Folders keep their dates, although files went into them.
    for d in ["b/a/0/3", "b/a/0", "b/a"] {
        assert_eq!(loc(p.join(d)).stat().unwrap().mtime, Some(1_000_000_000_000), "{d}");
    }
    // Moving into what is there: the file that is skipped keeps its folders, the others go.
    fs::create_dir_all(p.join("c/a/1/4")).unwrap();
    fs::write(p.join("c/a/1/4/7"), "mine").unwrap();
    assert_eq!(run(OnExists::Skip, &["a"], "c", true).0, ["Exists"]);
    assert_eq!(tree(&p.join("a")).into_keys().collect::<Vec<_>>(), ["1/", "1/4/", "1/4/7"]);
    let mut now = tree(&p.join("c/a"));
    assert_eq!(now.insert("1/4/7".into(), "4 7".into()).unwrap(), "mine");
    assert_eq!(now, tree(&p.join("b/a")));
    // Two files that are one at the destination: the second has to ask.
    fs::write(p.join("x/same"), "first").unwrap();
    fs::write(p.join("y/same"), "second").unwrap();
    assert_eq!(run(OnExists::Skip, &["x/same", "y/same"], "z", false).0, ["Exists"]);
    assert_eq!(fs::read_to_string(p.join("z/same")).unwrap(), "first");
    // A new name given to one file may be that of another: whichever comes second has to ask.
    for d in ["m/s", "n/s"] {
        fs::create_dir_all(p.join(d)).unwrap();
    }
    for f in ["m/s/1", "m/s/2", "n/s/1"] {
        fs::write(p.join(f), f).unwrap();
    }
    let (ctl, u) = (Ctl::default(), User { rename: Some("2"), ..user(OnExists::Skip) });
    Job::new(&ctl, &u).transfer(&[item(loc(p.join("m/s")))], &loc(p.join("n")), None, false);
    assert_eq!(log(&u), ["Exists", "Exists"]);
    // One that cannot be read is reported once and does not keep the others from arriving.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let no = p.join("b/a/2/5/9");
        fs::set_permissions(&no, fs::Permissions::from_mode(0)).unwrap();
        if fs::read(&no).is_err() {
            let (l, ..) = run(OnExists::Ask, &["b/a"], "z", false);
            assert!(l.len() == 1 && l[0].contains("transferring 9"), "{l:?}");
            assert_eq!(tree(&p.join("z/a")).len() as u64, files + dirs - 2);
        }
    }
}

#[test]
fn folder_sizes() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    fs::create_dir_all(p.join("a/b/c")).unwrap();
    fs::create_dir(p.join("a/d")).unwrap();
    fs::write(p.join("a/b/c/f"), "12345").unwrap();
    fs::write(p.join("a/b/g"), "123").unwrap();
    fs::write(p.join("new"), "1").unwrap();
    let size = |d: &str| {
        let l = loc(p.join(d));
        let mut e = [l.stat().unwrap()];
        rustcommander::sizes::fill(&l.parent().unwrap(), &mut e);
        e[0].size
    };
    let count = || rustcommander::sizes::count(&loc(p.join("a")), &loc(p.join("a")).stat().unwrap());
    assert_eq!(size("a"), None);
    count();
    // One count is enough for everything inside.
    assert_eq!(["a", "a/b", "a/b/c", "a/d"].map(size), [Some(8), Some(8), Some(5), Some(0)]);
    // Whatever changes a folder makes those around it unknown, and only those.
    let (ctl, u) = (Ctl::default(), user(OnExists::Ask));
    Job::new(&ctl, &u).transfer(&[item(loc(p.join("new")))], &loc(p.join("a/b/c")), None, false);
    assert_eq!(["a", "a/b", "a/b/c", "a/d"].map(size), [None, None, None, Some(0)]);
    count();
    assert_eq!(size("a"), Some(9));
    Job::new(&ctl, &u).delete(&[item(loc(p.join("a/b/c")))], false);
    assert_eq!(["a", "a/b", "a/d"].map(size), [None, None, Some(0)]);
}

#[test]
fn collisions() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    fs::create_dir_all(p.join("x/y")).unwrap();
    fs::write(p.join("f"), "0123456789").unwrap();
    fs::write(p.join("x/f"), "0123").unwrap();
    let ctl = Ctl::default();
    let run = |u: &User, src: &str, dst: &str, name: Option<&str>, mv: bool| {
        Job::new(&ctl, u).transfer(&[item(loc(p.join(src)))], &loc(p.join(dst)), name, mv);
        log(u)
    };
    assert_eq!(run(&user(OnExists::Resume), "f", "x", None, false), ["Exists"]);
    assert_eq!(fs::read_to_string(p.join("x/f")).unwrap(), "0123456789");
    // Onto itself and into itself: nothing may be harmed even when the answer is "overwrite".
    assert_eq!(run(&user(OnExists::Overwrite), "f", ".", None, false), ["SameFile"]);
    assert_eq!(run(&user(OnExists::Overwrite), "f", ".", None, true), ["SameFile"]);
    assert_eq!(run(&user(OnExists::Overwrite), "x", "x/y", None, true), ["IntoItself"]);
    assert_eq!(fs::read_to_string(p.join("f")).unwrap(), "0123456789");
    let u = User { rename: Some("g"), ..user(OnExists::Skip) };
    run(&u, "f", "x", None, false);
    assert!(p.join("x/g").exists());
    // Case-only rename on a case-insensitive volume.
    assert!(run(&user(OnExists::Skip), "f", ".", Some("F"), true).is_empty());
    assert!(fs::read_dir(p).unwrap().flatten().any(|e| e.file_name() == "F"));
    fs::create_dir(p.join("x/F2")).unwrap();
    let l = run(&user(OnExists::Overwrite), "F", "x", Some("F2"), false);
    assert!(l[0].contains("is a folder"), "{l:?}");
    assert_eq!(tree(p).keys().filter(|k| k.contains(".tmp")).count(), 0);
}

#[test]
fn archives_every_format() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    sample(p);
    fs::write(p.join("extra"), "E".repeat(300_000)).unwrap();
    let want = tree(&p.join("d"));
    for (name, ext, f) in PACK_FORMATS {
        let (ctl, u) = (Ctl::default(), user(OnExists::Overwrite));
        let mut j = Job::new(&ctl, &u);
        let file = p.join(format!("out.{ext}"));
        assert!(j.pack(&[item(loc(p.join("d")))], &loc(&file), f), "{name} {:?}", log(&u));
        let root = resolve(&format!("{}/", file.display())).unwrap().open_archive().unwrap();
        // Unpack.
        let out = p.join(format!("un-{ext}"));
        fs::create_dir(&out).unwrap();
        let items: Vec<Item> = root.list().unwrap().into_iter().map(|e| (root.join(&e.name), e)).collect();
        j.transfer(&items, &loc(&out), None, false);
        assert_eq!(tree(&out.join("d")), want, "{name} {:?}", log(&u));
        // Add, overwrite, rename, delete, all in place.
        j.transfer(&[item(loc(p.join("extra")))], &root.join("d"), None, false);
        fs::write(p.join("one.txt"), "ONE").unwrap();
        j.transfer(&[item(loc(p.join("one.txt")))], &root.join("d"), None, true);
        assert!(!p.join("one.txt").exists(), "{name} {:?}", log(&u));
        j.transfer(&[item(root.join("d/sub"))], &root, Some("moved"), true);
        j.delete(&[item(root.join("d/empty"))], false);
        let again = p.join(format!("again-{ext}"));
        fs::create_dir(&again).unwrap();
        let items: Vec<Item> = root.list().unwrap().into_iter().map(|e| (root.join(&e.name), e)).collect();
        j.transfer(&items, &loc(&again), None, false);
        let got = tree(&again);
        assert_eq!(got["d/one.txt"], "ONE", "{name}");
        assert_eq!(got["d/extra"].len(), 300_000);
        assert_eq!(got["moved/zwei ü.txt"], "zwei");
        assert_eq!(got["d/link"], "-> one.txt");
        assert!(!got.contains_key("d/empty") && !got.contains_key("d/sub/"), "{name} {:?}", got.keys());
        assert_eq!(log(&u), ["Exists"], "{name}");
    }
}

#[test]
fn nested_and_foreign_archives() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    sample(p);
    let (ctl, u) = (Ctl::default(), user(OnExists::Overwrite));
    let mut j = Job::new(&ctl, &u);
    j.pack(&[item(loc(p.join("d")))], &loc(p.join("in.tar.gz")), PACK_FORMATS[2].2);
    j.pack(&[item(loc(p.join("in.tar.gz")))], &loc(p.join("out.zip")), PACK_FORMATS[0].2);
    let l = resolve(&format!("{}/out.zip/in.tar.gz/d/one.txt", p.display())).unwrap();
    assert_eq!(l.read_all().unwrap(), b"one");
    assert_eq!(l.display(), format!("{}/out.zip/in.tar.gz/d/one.txt", loc(p).display()));
    // Changing the inner archive updates the outer one on disk.
    fs::write(p.join("new"), "N").unwrap();
    j.transfer(&[item(loc(p.join("new")))], &l.parent().unwrap(), None, false);
    assert_eq!(l.parent().unwrap().join("new").read_all().unwrap(), b"N");
    if cfg!(windows) {
        // The rest needs zip and gzip.
        return;
    }
    assert!(std::process::Command::new("unzip").args(["-qo", "out.zip", "in.tar.gz", "-d", "x"]).current_dir(p).status().unwrap().success());
    let o = std::process::Command::new("tar").args(["-xOf", "x/in.tar.gz", "d/new"]).current_dir(p).output().unwrap();
    assert_eq!(o.stdout, b"N");
    // A single compressed file, and a password-protected zip made by another program.
    assert!(std::process::Command::new("gzip").args(["-k", "new"]).current_dir(p).status().unwrap().success());
    assert_eq!(resolve(&format!("{}/new.gz/new", p.display())).unwrap().read_all().unwrap(), b"N");
    assert!(std::process::Command::new("zip").args(["-qP", "secret", "enc.zip", "new"]).current_dir(p).status().unwrap().success());
    let u = User { password: Some("secret"), ..user(OnExists::Overwrite) };
    let enc = loc(p.join("enc.zip")).open_archive().unwrap();
    let mut j = Job::new(&ctl, &u);
    j.transfer(&[item(enc.join("new"))], &loc(p), Some("decrypted"), false);
    assert_eq!(fs::read(p.join("decrypted")).unwrap(), b"N", "{:?}", log(&u));
    j.transfer(&[item(loc(p.join("new")))], &enc, Some("z"), true);
    assert!(p.join("new").exists() && log(&u)[0].contains("Encrypted"), "{:?}", log(&u));
}

#[test]
fn failures_keep_data() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    sample(p);
    let (ctl, u) = (Ctl::default(), user(OnExists::Overwrite));
    let mut j = Job::new(&ctl, &u);
    j.pack(&[item(loc(p.join("d")))], &loc(p.join("a.zip")), PACK_FORMATS[0].2);
    fs::write(p.join("src"), "precious").unwrap();
    #[cfg(unix)]
    {
    let good = fs::read(p.join("a.zip")).unwrap();
    let root = loc(p.join("a.zip")).open_archive().unwrap();
    // The folder is read-only, so the new archive cannot be written: the move must not delete its source.
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(0o555)).unwrap();
    j.transfer(&[item(loc(p.join("src")))], &root, None, true);
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(log(&u)[0].starts_with("Cannot update archive"), "{:?}", log(&u));
    assert_eq!(fs::read(p.join("src")).unwrap(), b"precious");
    assert_eq!(fs::read(p.join("a.zip")).unwrap(), good);
    assert!(root.join("src").lookup().unwrap().is_none());
    }
    // A truncated archive reports an error and leaves no partial file.
    fs::write(p.join("cut.tar"), "").unwrap();
    fs::write(p.join("big"), vec![7u8; 100_000]).unwrap();
    j.pack(&[item(loc(p.join("big")))], &loc(p.join("big.tar")), PACK_FORMATS[1].2);
    let b = fs::read(p.join("big.tar")).unwrap();
    fs::write(p.join("cut.tar"), &b[..50_000]).unwrap();
    if let Ok(c) = loc(p.join("cut.tar")).open_archive() {
        let e = Entry { size: Some(100_000), ..Entry::new("big", false) };
        j.transfer(&[(c.join("big"), e)], &loc(p), Some("partial"), false);
    }
    assert!(!p.join("partial").exists());
    // Cancelling leaves the old destination alone.
    fs::write(p.join("dst"), "old").unwrap();
    ctl.cancel.store(true, Relaxed);
    j.transfer(&[item(loc(p.join("big")))], &loc(p), Some("dst"), false);
    assert_eq!(fs::read(p.join("dst")).unwrap(), b"old");
}

#[test]
fn split_combine_digest_attributes() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let data: Vec<u8> = (0..250_000u32).map(|i| (i * 7 % 251) as u8).collect();
    fs::write(p.join("f.bin"), &data).unwrap();
    let (ctl, u) = (Ctl::default(), user(OnExists::Overwrite));
    let mut j = Job::new(&ctl, &u);
    let f = item(loc(p.join("f.bin")));
    j.split(&f.0, &f.1, &loc(p), 100_000, true);
    let parts: Vec<Item> = (1..=3).map(|i| item(loc(p.join(format!("f.bin.00{i}"))))).collect();
    assert_eq!(parts[2].1.size, Some(50_000));
    assert_eq!(j.combine(&parts, &loc(p.join("joined"))), Some(Some(true)));
    assert_eq!(fs::read(p.join("joined")).unwrap(), data);
    assert_eq!(j.combine(&parts[..2], &loc(p.join("bad"))), Some(Some(false)));
    // More data than announced (a link, a growing file) must not go missing unnoticed.
    let small = Entry { name: "s".into(), size: Some(10), ..f.1.clone() };
    let v = user(OnExists::Skip);
    Job::new(&ctl, &v).split(&f.0, &small, &loc(p), 4, false);
    assert!(log(&v)[0].contains("larger than expected"), "{:?}", log(&v));
    fs::write(p.join("abc"), "abc").unwrap();
    let d = |a| digest(&ctl, &loc(p.join("abc")), a).unwrap();
    assert_eq!(d(Algo::Md5), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(d(Algo::Crc32), "352441c2");
    assert_eq!(d(Algo::Adler32), "024d0127");
    assert!(d(Algo::Sha256).starts_with("ba7816bf"));
    fs::create_dir(p.join("dir")).unwrap();
    fs::write(p.join("dir/x"), "").unwrap();
    j.attributes(&[item(loc(p.join("dir")))], Some((0o700, 0o777)).filter(|_| cfg!(unix)), Some(1_000_000_000_000), true);
    let e = loc(p.join("dir/x")).stat().unwrap();
    assert_eq!((e.mode, e.mtime), (Some(0o700).filter(|_| cfg!(unix)), Some(1_000_000_000_000)));
    j.batch_rename(&loc(p), vec![("abc".into(), "joined".into()), ("joined".into(), "abc".into())]);
    assert_eq!(fs::read(p.join("joined")).unwrap(), b"abc");
    assert!(log(&u).is_empty(), "{:?}", log(&u));
}

#[test]
fn destinations() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir(t.path().join("sub")).unwrap();
    let b = loc(t.path());
    let d = |s: &str, single| destination(s, &b, single).map(|(l, n)| (l.display().replace(&b.display(), ""), n)).ok();
    assert_eq!(d("sub", true), Some(("/sub".into(), None)));
    assert_eq!(d("new", true), Some(("".into(), Some("new".into()))));
    assert_eq!(d("new", false), None);
    assert_eq!(d("sub/new", true), Some(("/sub".into(), Some("new".into()))));
    assert_eq!(d(&format!("{}/sub/", b.path), false), Some(("/sub".into(), None)));
    assert_eq!(d("../nope/x", true), None);
    assert_eq!(d("sub/new/", true), None);
}

#[cfg(unix)]
fn sh(dir: &Path, cmd: &str) {
    assert!(std::process::Command::new("sh").arg("-c").arg(cmd).current_dir(dir).output().unwrap().status.success(), "{cmd}");
}

/// Each of these once lost or damaged files.
#[cfg(unix)]
#[test]
fn review_findings() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let ctl = Ctl::default();

    // An archive moved into itself, directly and through a link to its folder.
    fs::create_dir(p.join("a")).unwrap();
    fs::write(p.join("a/x.txt"), "x").unwrap();
    sh(p, "(cd a && zip -q x.zip x.txt); ln -s a la");
    let zip = fs::read(p.join("a/x.zip")).unwrap();
    for way in ["a/x.zip", "la/x.zip"] {
        let u = user(OnExists::Overwrite);
        Job::new(&ctl, &u).transfer(&[item(loc(p.join("a/x.zip")))], &loc(p.join(way)).open_archive().unwrap(), None, true);
        assert_eq!(log(&u), ["IntoItself"], "{way}");
        assert_eq!(fs::read(p.join("a/x.zip")).unwrap(), zip);
    }
    // A folder into itself through a link and in other case.
    fs::create_dir_all(p.join("data/x")).unwrap();
    fs::write(p.join("data/x/f"), "f").unwrap();
    link(p.join("data/x"), p.join("link"));
    // The second only where upper and lower case are the same.
    for way in ["link", "DATA/X"].into_iter().filter(|w| p.join(w).exists()) {
        for mv in [false, true] {
            let u = user(OnExists::Overwrite);
            Job::new(&ctl, &u).transfer(&[item(loc(p.join("data/x")))], &loc(p.join(way)), None, mv);
            assert_eq!(log(&u), ["IntoItself"], "{way}");
        }
    }
    assert_eq!(tree(&p.join("data")).len(), 2);
    // A file onto a link to itself.
    fs::create_dir(p.join("o")).unwrap();
    link(p.join("data/x/f"), p.join("o/f"));
    let u = user(OnExists::Overwrite);
    Job::new(&ctl, &u).transfer(&[item(loc(p.join("data/x/f")))], &loc(p.join("o")), None, true);
    assert_eq!((log(&u), fs::read_to_string(p.join("data/x/f")).unwrap()), (vec!["SameFile".into()], "f".into()));

    // A failed save leaves the old file, a good one keeps its mode and writes through links.
    let f = p.join("data/x/f");
    let mode = |n: &str| loc(p.join(n)).stat().unwrap().mode.unwrap();
    sh(p, "chmod 640 data/x/f");
    #[cfg(target_os = "macos")]
    sh(p, "xattr -w user.t v data/x/f");
    #[cfg(not(target_os = "macos"))]
    let has_attributes = xattr::set(&f, "user.t", b"v").is_ok();
    assert!(loc(&f).store(&mut |w| w.write_all(b"half").and(Err(io::Error::other("no")))).is_err());
    assert_eq!((fs::read_to_string(&f).unwrap(), fs::read_dir(p.join("data/x")).unwrap().count()), ("f".into(), 1));
    loc(p.join("o/f")).write_all(b"new").unwrap();
    assert!(p.join("o/f").is_symlink());
    assert_eq!((mode("data/x/f"), fs::read_to_string(&f).unwrap().as_str()), (0o640, "new"));
    #[cfg(target_os = "macos")]
    sh(p, "test $(xattr -p user.t data/x/f) = v");
    #[cfg(not(target_os = "macos"))]
    assert!(!has_attributes || xattr::get(&f, "user.t").unwrap().as_deref() == Some(b"v"));

    // Links are not followed by a recursive change of permissions.
    fs::create_dir(p.join("m")).unwrap();
    link(p.join("data"), p.join("m/out"));
    Job::new(&ctl, &user(OnExists::Skip)).attributes(&[item(loc(p.join("m")))], Some((0o700, 0o777)), None, true);
    assert_eq!((mode("m"), mode("data")), (0o700, 0o755));

    // Files locked in the Finder.
    #[cfg(target_os = "macos")]
    {
    sh(p, "echo l > locked; chflags uchg locked");
    let u = user(OnExists::Overwrite);
    Job::new(&ctl, &u).transfer(&[item(loc(p.join("locked")))], &loc(p.join("m")), None, false);
    sh(p, "test $(cat m/locked) = l && ls -lO m/locked | grep -q uchg && test $(ls -A m | wc -l) = 2; r=$?; chflags nouchg locked m/locked; exit $r");
    assert!(log(&u).is_empty());
    }

    // Links overwrite files, but never folders.
    sh(p, "mkdir s d2; ln -s nowhere s/k; mkdir d2/k; echo keep > d2/k/file");
    Job::new(&ctl, &user(OnExists::Overwrite)).transfer(&[item(loc(p.join("s/k")))], &loc(p.join("d2")), None, false);
    assert!(p.join("d2/k/file").exists());
    sh(p, "mkdir d3; echo old > d3/k");
    Job::new(&ctl, &user(OnExists::Overwrite)).transfer(&[item(loc(p.join("s/k")))], &loc(p.join("d3")), None, false);
    assert_eq!(tree(&p.join("d3")), BTreeMap::from([("k".to_string(), "-> nowhere".to_string())]));
}

#[cfg(unix)]
#[test]
fn archive_review_findings() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    let ctl = Ctl::default();

    // Names that are not UTF-8 stay apart, also after a change.
    sh(p, "echo one > X.txt; echo two > Y.txt; zip -q old.zip X.txt Y.txt");
    let mut z = fs::read(p.join("old.zip")).unwrap();
    for i in 0..z.len() - 5 {
        if &z[i + 1..i + 5] == b".txt" {
            z[i] = if z[i] == b'X' { 0x81 } else { 0x94 };
        }
    }
    fs::write(p.join("old.zip"), z).unwrap();
    let a = loc(p.join("old.zip")).open_archive().unwrap();
    a.join("new").write_all(b"n").unwrap();
    let a = loc(p.join("old.zip")).open_archive().unwrap();
    let got: BTreeMap<_, _> = a.list().unwrap().iter().map(|e| (e.name.clone(), a.join(&e.name).read_all().unwrap())).collect();
    assert_eq!(got, BTreeMap::from([("ü.txt".into(), b"one\n".to_vec()), ("ö.txt".into(), b"two\n".to_vec()), ("new".into(), b"n".to_vec())]));

    // A reader from before a change must not serve the archive after it.
    sh(p, "for i in 1 2 3 4; do echo $i > n$i; done; tar cf r.tar n1 n2 n3 n4");
    let a = loc(p.join("r.tar")).open_archive().unwrap();
    let early = a.fs.read("/n1", 0).unwrap();
    a.fs.remove("/n2", false).unwrap();
    a.fs.commit().unwrap();
    a.list().unwrap();
    drop(early);
    for n in ["n3", "n4"] {
        assert_eq!(a.join(n).read_all().unwrap(), fs::read(p.join(n)).unwrap());
    }

    // Packing out of an encrypted archive asks once.
    sh(p, "zip -q -P pw enc.zip n1 n2");
    let e = loc(p.join("enc.zip")).open_archive().unwrap();
    let u = User { password: Some("pw"), ..user(OnExists::Skip) };
    let items: Vec<Item> = e.list().unwrap().into_iter().map(|x| (e.join(&x.name), x)).collect();
    assert!(Job::new(&ctl, &u).pack(&items, &loc(p.join("out.tar")), PACK_FORMATS[1].2));
    assert_eq!(loc(p.join("out.tar")).open_archive().unwrap().join("n2").read_all().unwrap(), b"2\n");
}

/// Needs a small volume: MUC_SMALL=/Volumes/x cargo test full_disk
#[test]
fn full_disk() {
    let Ok(v) = std::env::var("MUC_SMALL") else { return };
    let t = tempfile::tempdir().unwrap();
    fs::write(t.path().join("big"), vec![7u8; 30 << 20]).unwrap();
    fs::write(Path::new(&v).join("big"), "old").unwrap();
    let u = user(OnExists::Overwrite);
    Job::new(&Ctl::default(), &u).transfer(&[item(loc(t.path().join("big")))], &loc(&v), None, true);
    assert_eq!(fs::read_to_string(Path::new(&v).join("big")).unwrap(), "old");
    assert!(t.path().join("big").exists());
    assert!(log(&u).iter().any(|l| l.contains("No space left")), "{:?}", log(&u));
}
