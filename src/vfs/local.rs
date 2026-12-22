use super::*;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::io::Seek;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::{Duration, UNIX_EPOCH};

pub struct Local;

pub fn fs() -> Arc<dyn Fs> {
    static FS: OnceLock<Arc<dyn Fs>> = OnceLock::new();
    FS.get_or_init(|| Arc::new(Local)).clone()
}

fn cached_name(cache: &Mutex<HashMap<u32, Arc<str>>>, id: u32, look: impl Fn() -> Option<String>) -> Arc<str> {
    cache.lock().unwrap().entry(id).or_insert_with(|| look().unwrap_or_else(|| id.to_string()).into()).clone()
}
pub fn user_name(uid: u32) -> Arc<str> {
    static C: OnceLock<Mutex<HashMap<u32, Arc<str>>>> = OnceLock::new();
    cached_name(C.get_or_init(Default::default), uid, || unsafe {
        let (mut p, mut buf, mut r) = (std::mem::zeroed::<libc::passwd>(), [0 as libc::c_char; 4096], std::ptr::null_mut());
        libc::getpwuid_r(uid, &mut p, buf.as_mut_ptr(), buf.len(), &mut r);
        (!r.is_null()).then(|| CStr::from_ptr(p.pw_name).to_string_lossy().into_owned())
    })
}
pub fn group_name(gid: u32) -> Arc<str> {
    static C: OnceLock<Mutex<HashMap<u32, Arc<str>>>> = OnceLock::new();
    cached_name(C.get_or_init(Default::default), gid, || unsafe {
        let (mut p, mut buf, mut r) = (std::mem::zeroed::<libc::group>(), [0 as libc::c_char; 16384], std::ptr::null_mut());
        libc::getgrgid_r(gid, &mut p, buf.as_mut_ptr(), buf.len(), &mut r);
        (!r.is_null()).then(|| CStr::from_ptr(p.gr_name).to_string_lossy().into_owned())
    })
}

const UF_HIDDEN: u32 = 0x8000;

fn entry(path: &std::path::Path, name: String) -> io::Result<Entry> {
    use std::os::macos::fs::MetadataExt as _;
    let l = fs::symlink_metadata(path)?;
    let link = l.file_type().is_symlink();
    let hidden = name.starts_with('.') || l.st_flags() & UF_HIDDEN != 0;
    // A broken link still shows up, with the link's own attributes.
    let m = if link { fs::metadata(path).unwrap_or(l) } else { l };
    Ok(Entry {
        name,
        dir: m.is_dir(),
        link,
        size: (!m.is_dir()).then(|| m.len()),
        mtime: Some(m.mtime() * 1000 + m.mtime_nsec() / 1_000_000),
        mode: Some(m.mode() & 0o7777),
        owner: Some(user_name(m.uid())),
        group: Some(group_name(m.gid())),
        hidden,
    })
}

pub fn cpath(p: &std::path::Path) -> io::Result<CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(CString::new(p.as_os_str().as_bytes())?)
}

/// Tags, other extended attributes and the ACL.
pub fn copy_metadata(from: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
    let (a, b) = (cpath(from)?, cpath(to)?);
    match unsafe { libc::copyfile(a.as_ptr(), b.as_ptr(), std::ptr::null_mut(), libc::COPYFILE_ACL | libc::COPYFILE_XATTR) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

impl Fs for Local {
    fn in_place(&self) -> bool {
        true
    }
    fn real_path(&self, path: &str) -> Option<String> {
        Some(fs::canonicalize(path).ok()?.to_str()?.into())
    }
    fn base(&self) -> String {
        String::new()
    }
    fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        let mut v = vec![];
        for e in fs::read_dir(path)? {
            let e = e?;
            // Files may vanish between readdir and lstat; that is not an error.
            if let Ok(x) = entry(&e.path(), e.file_name().to_string_lossy().into_owned()) {
                v.push(x);
            }
        }
        Ok(v)
    }
    fn stat(&self, path: &str) -> io::Result<Entry> {
        entry(path.as_ref(), path.rsplit('/').next().unwrap_or("").into())
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let mut f = fs::File::open(path)?;
        if offset > 0 {
            f.seek(io::SeekFrom::Start(offset))?;
        }
        Ok(Box::new(f))
    }
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        let mut o = fs::OpenOptions::new();
        if append { o.append(true).create(true) } else { o.write(true).create(true).truncate(true) };
        Ok(Box::new(o.open(path)?))
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        fs::create_dir(path)
    }
    fn remove(&self, path: &str, dir: bool) -> io::Result<()> {
        // `dir` is also set for links to directories, and those are unlinked.
        if dir && !fs::symlink_metadata(path)?.file_type().is_symlink() { fs::remove_dir(path) } else { fs::remove_file(path) }
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        fs::rename(from, to)
    }
    fn set_mtime(&self, path: &str, ms: i64) -> io::Result<()> {
        let t = if ms >= 0 { UNIX_EPOCH + Duration::from_millis(ms as u64) } else { UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs()) };
        // Opening read-only is enough for futimens on files we own, and works on folders.
        fs::File::open(path)?.set_modified(t)
    }
    fn set_mode(&self, path: &str, mode: u32) -> io::Result<()> {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    fn read_link(&self, path: &str) -> io::Result<String> {
        Ok(fs::read_link(path)?.to_string_lossy().into_owned())
    }
    fn symlink(&self, target: &str, path: &str) -> io::Result<()> {
        std::os::unix::fs::symlink(target, path)
    }
    fn local_path(&self, path: &str) -> Option<PathBuf> {
        Some(path.into())
    }
    fn space(&self, path: &str) -> Option<(u64, u64)> {
        let c = CString::new(path).ok()?;
        unsafe {
            let mut s: libc::statfs = std::mem::zeroed();
            (libc::statfs(c.as_ptr(), &mut s) == 0)
                .then(|| (s.f_bavail as u64 * s.f_bsize as u64, s.f_blocks as u64 * s.f_bsize as u64))
        }
    }
}

/// Mounted volumes a user cares about: `/` and everything under `/Volumes`.
pub fn volumes() -> Vec<(String, String)> {
    let mut v = vec![];
    let mut names: Vec<_> = fs::read_dir("/Volumes").into_iter().flatten().flatten().collect();
    names.sort_by_key(|e| e.file_name());
    for e in names {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        // The boot volume appears in /Volumes as a link to "/".
        let target = if fs::read_link(&p).is_ok_and(|t| t == std::path::Path::new("/")) { "/".into() } else { p.to_string_lossy().into_owned() };
        if name.starts_with('.') {
            continue;
        }
        if target == "/" { v.insert(0, (name, target)) } else { v.push((name, target)) }
    }
    if !v.iter().any(|x| x.1 == "/") {
        v.insert(0, ("/".into(), "/".into()));
    }
    v
}
