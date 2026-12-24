//! Needs live servers, so it only runs through `scripts/test-remote.sh`, which sets MUC_REMOTE.
use rustcommander::jobs::*;
use rustcommander::vfs::{self, Entry, Loc, Need, resolve};
use std::io;

struct Strict;
impl JobUi for Strict {
    fn collision(&self, _: Conflict, _: (&Loc, &Entry), _: (&Loc, Option<&Entry>)) -> Answer {
        Answer::Do { how: OnExists::Overwrite, all: true }
    }
    fn error(&self, m: &str, e: &io::Error) -> OnError {
        panic!("{m}: {e}");
    }
    fn password(&self, _: &str) -> Option<String> {
        None
    }
}

/// Leaves everything alone that is in the way, and remembers what it was asked about.
#[derive(Default)]
struct Skips(std::sync::Mutex<Vec<String>>);
impl JobUi for Skips {
    fn collision(&self, _: Conflict, s: (&Loc, &Entry), _: (&Loc, Option<&Entry>)) -> Answer {
        self.0.lock().unwrap().push(s.1.name.clone());
        Answer::Do { how: OnExists::Skip, all: false }
    }
    fn error(&self, m: &str, e: &io::Error) -> OnError {
        panic!("{m}: {e}");
    }
    fn password(&self, _: &str) -> Option<String> {
        None
    }
}

fn exercise(url: &str) {
    let root = match resolve(url) {
        Err(e) => match Need::of(&e) {
            Some(Need::HostKey { host, port, key, .. }) => {
                vfs::sftp::trust(host, *port, key).unwrap();
                resolve(url).unwrap()
            }
            _ => panic!("{url}: {e}"),
        },
        Ok(r) => r,
    };
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    std::fs::create_dir_all(p.join("dir/sub")).unwrap();
    std::fs::write(p.join("dir/a b+ü%20.txt"), "hello").unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(p.join("dir/sub/big.bin"), &big).unwrap();
    let ctl = Ctl::default();
    let mut j = Job::new(&ctl, &Strict);
    j.verify = true;
    let item = |l: Loc| {
        let e = l.stat().unwrap_or_else(|e| panic!("stat {}: {e}", l.display()));
        (l, e)
    };
    let local = Loc::local(p.to_str().unwrap());
    if let Some(e) = root.join("dir").lookup().unwrap() {
        j.delete(&[(root.join("dir"), e)], false);
    }
    j.transfer(&[item(local.join("dir"))], &root, None, false);
    let mut names: Vec<_> = root.join("dir").list().unwrap().into_iter().map(|e| (e.name, e.dir, e.size)).collect();
    names.sort();
    assert_eq!(names, [("a b+ü%20.txt".to_string(), false, Some(5)), ("sub".to_string(), true, None)], "{url}");
    // Within the server: copy, rename, overwrite, archive in place.
    j.transfer(&[item(root.join("dir/sub/big.bin"))], &root.join("dir"), Some("copy.bin"), false);
    j.transfer(&[item(root.join("dir/copy.bin"))], &root.join("dir"), Some("moved.bin"), true);
    assert!(root.join("dir/copy.bin").lookup().unwrap().is_none());
    assert_eq!(root.join("dir/moved.bin").read_all().unwrap(), big);
    let mut tail = vec![];
    io::Read::read_to_end(&mut root.fs.read(&root.join("dir/moved.bin").path, 2_999_990).unwrap(), &mut tail).unwrap();
    assert_eq!(tail, &big[2_999_990..]);
    j.pack(&[item(local.join("dir"))], &root.join("dir/z.zip"), vfs::libarchive::Format::Zip);
    let z = root.join("dir/z.zip").open_archive().unwrap();
    j.transfer(&[item(root.join("dir/a b+ü%20.txt"))], &z, Some("added"), false);
    assert_eq!(resolve(&format!("{}/added", z.display())).unwrap().read_all().unwrap(), b"hello");
    // An overwrite that breaks off leaves the old file and nothing else; the next one works.
    let (f, before) = (root.join("dir/moved.bin"), root.join("dir").list().unwrap().len());
    let r = f.store(&mut |w| w.write_all(&vec![1; 20 << 20]).and(Err(io::Error::other("cut off"))));
    assert!(r.unwrap_err().to_string().contains("cut off"), "{url}");
    assert!(f.read_all().unwrap() == big, "{url}");
    f.store(&mut |w| w.write_all(b"short")).unwrap();
    assert_eq!(f.read_all().unwrap(), b"short", "{url}");
    assert_eq!(root.join("dir").list().unwrap().len(), before, "{url}");
    // And back again.
    j.transfer(&[item(root.join("dir"))], &local, Some("back"), true);
    assert_eq!(std::fs::read(p.join("back/sub/big.bin")).unwrap(), big);
    assert!(root.join("dir").lookup().unwrap().is_none(), "{url}");
    // Many small files, which some servers take several at a time: moved there, copied over themselves, moved back.
    let text = |i: usize| vec![i as u8; i * 700];
    std::fs::create_dir_all(p.join("many/in")).unwrap();
    for i in 0..60 {
        std::fs::write(p.join(if i % 2 == 0 { "many" } else { "many/in" }).join(i.to_string()), text(i)).unwrap();
    }
    if let Some(e) = root.join("many").lookup().unwrap() {
        j.delete(&[(root.join("many"), e)], false);
    }
    let before = ctl.bytes_done.load(std::sync::atomic::Ordering::Relaxed);
    j.transfer(&[item(local.join("many"))], &root, None, true);
    let sent = ctl.bytes_done.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert_eq!(sent, (0..60).map(|i| i * 700).sum::<u64>(), "{url}");
    assert!(!p.join("many").exists(), "{url}");
    j.transfer(&[item(root.join("many"))], &local, None, false);
    j.transfer(&[item(local.join("many"))], &root, None, false);
    std::fs::remove_dir_all(p.join("many")).unwrap();
    j.transfer(&[item(root.join("many"))], &local, None, true);
    assert!(root.join("many").lookup().unwrap().is_none(), "{url}");
    for i in 0..60 {
        let f = p.join(if i % 2 == 0 { "many" } else { "many/in" }).join(i.to_string());
        assert!(std::fs::read(f).unwrap() == text(i), "{url} {i}");
    }
    assert_eq!(std::fs::read_dir(p.join("many")).unwrap().count(), 31, "{url}");
    // Marked files going into a folder that has things in it: the one in the way is asked about, and only that.
    let into = root.join("many");
    into.fs.mkdir(&into.path).unwrap();
    into.join("7").write_all(b"old").unwrap();
    into.fs.mkdir(&into.join("sub").path).unwrap();
    into.join("sub/kept").write_all(b"kept").unwrap();
    let mut marked: Vec<_> = local.join("many").list().unwrap().into_iter().filter(|e| !e.dir).map(|e| (local.join("many").join(&e.name), e)).collect();
    std::fs::write(p.join("many/7"), "new").unwrap();
    marked.push(item(local.join("many/7")));
    let ask = Skips::default();
    Job::new(&ctl, &ask).transfer(&marked, &into, None, false);
    assert_eq!(*ask.0.lock().unwrap(), ["7"], "{url}");
    assert_eq!(into.join("7").read_all().unwrap(), b"old", "{url}");
    assert_eq!(into.list().unwrap().len(), 32, "{url}");
    // The server's own copy never takes the place of a folder.
    if !url.starts_with("s3") {
        assert!(into.fs.copy(&into.join("7").path, &into.join("sub").path, 3, &|| false).is_err(), "{url}");
    }
    assert_eq!(into.join("sub/kept").read_all().unwrap(), b"kept", "{url}");
    j.delete(&[item(into)], false);
    println!("ok {}", root.fs.base());
}

#[test]
fn servers() {
    let Ok(urls) = std::env::var("MUC_REMOTE") else { return };
    for u in urls.split_whitespace() {
        exercise(u);
    }
}

#[test]
fn wrong_password_asks_again() {
    let Ok(urls) = std::env::var("MUC_REMOTE_BAD") else { return };
    for u in urls.split_whitespace() {
        // An open connection would be reused without looking at the password.
        vfs::connections().iter().for_each(|c| vfs::disconnect(c));
        let mut r = resolve(u);
        if let Err(e) = &r
            && let Some(Need::HostKey { host, port, key, .. }) = Need::of(e)
        {
            vfs::sftp::trust(host, *port, key).unwrap();
            r = resolve(u);
        }
        let e = r.err().unwrap_or_else(|| panic!("{u} accepted"));
        assert!(matches!(Need::of(&e), Some(Need::Auth { .. })), "{u}: {e}");
    }
}
