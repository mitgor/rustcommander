use super::*;
use std::fs;
use std::io::Seek;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};
#[cfg(unix)]
use std::{collections::HashMap, ffi::{CStr, CString}, os::unix::fs::{MetadataExt, PermissionsExt}};

pub struct Local;

pub fn fs() -> Arc<dyn Fs> {
    static FS: OnceLock<Arc<dyn Fs>> = OnceLock::new();
    FS.get_or_init(|| Arc::new(Local)).clone()
}

/// The system's name for a path of ours.
#[cfg(unix)]
fn native(path: &str) -> io::Result<PathBuf> {
    Ok(path.into())
}
/// `/C:/dir` is `\\?\C:\dir`. With that prefix Windows takes names as they are: long ones, `con`, a dot at the end.
/// Names from servers and archives get here as well, so what would lead elsewhere is refused.
#[cfg(windows)]
fn native(path: &str) -> io::Result<PathBuf> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, format!("Windows does not allow this name: {path}"));
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let drive = parts.next().filter(|d| d.len() == 2 && d.as_bytes()[0].is_ascii_alphabetic() && d.ends_with(':')).ok_or_else(bad)?;
    let mut s = format!("\\\\?\\{drive}");
    for p in parts {
        if p == ".." || p.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) || p.chars().any(|c| c < ' ') {
            return Err(bad());
        }
        s = s + "\\" + p;
    }
    if s.ends_with(':') {
        s.push('\\');
    }
    Ok(s.into())
}
/// Without the prefix, for other programs.
#[cfg(windows)]
pub fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").filter(|s| s.as_bytes().get(1) == Some(&b':')).map_or(p.into(), Into::into)
}
#[cfg(unix)]
pub fn plain(p: &Path) -> PathBuf {
    p.into()
}
#[cfg(windows)]
pub fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

#[cfg(unix)]
fn cached_name(cache: &Mutex<HashMap<u32, Arc<str>>>, id: u32, look: impl Fn() -> Option<String>) -> Arc<str> {
    cache.lock().unwrap().entry(id).or_insert_with(|| look().unwrap_or_else(|| id.to_string()).into()).clone()
}
#[cfg(unix)]
pub fn user_name(uid: u32) -> Arc<str> {
    static C: OnceLock<Mutex<HashMap<u32, Arc<str>>>> = OnceLock::new();
    cached_name(C.get_or_init(Default::default), uid, || unsafe {
        let (mut p, mut buf, mut r) = (std::mem::zeroed::<libc::passwd>(), [0 as libc::c_char; 4096], std::ptr::null_mut());
        libc::getpwuid_r(uid, &mut p, buf.as_mut_ptr(), buf.len(), &mut r);
        (!r.is_null()).then(|| CStr::from_ptr(p.pw_name).to_string_lossy().into_owned())
    })
}
#[cfg(unix)]
pub fn group_name(gid: u32) -> Arc<str> {
    static C: OnceLock<Mutex<HashMap<u32, Arc<str>>>> = OnceLock::new();
    cached_name(C.get_or_init(Default::default), gid, || unsafe {
        let (mut p, mut buf, mut r) = (std::mem::zeroed::<libc::group>(), [0 as libc::c_char; 16384], std::ptr::null_mut());
        libc::getgrgid_r(gid, &mut p, buf.as_mut_ptr(), buf.len(), &mut r);
        (!r.is_null()).then(|| CStr::from_ptr(p.gr_name).to_string_lossy().into_owned())
    })
}

fn entry(path: &Path, name: String) -> io::Result<Entry> {
    let l = fs::symlink_metadata(path)?;
    let link = l.file_type().is_symlink();
    #[cfg(target_os = "macos")]
    let hidden = std::os::macos::fs::MetadataExt::st_flags(&l) & 0x8000 != 0; // UF_HIDDEN
    #[cfg(windows)]
    let hidden = std::os::windows::fs::MetadataExt::file_attributes(&l) & 2 != 0; // FILE_ATTRIBUTE_HIDDEN
    #[cfg(not(any(target_os = "macos", windows)))]
    let hidden = false;
    // A broken link still shows up, with the link's own attributes.
    let m = if link { fs::metadata(path).unwrap_or(l) } else { l };
    let ms = |t: std::time::SystemTime| t.duration_since(UNIX_EPOCH).map_or_else(|e| -(e.duration().as_millis() as i64), |d| d.as_millis() as i64);
    Ok(Entry {
        hidden: hidden || name.starts_with('.'),
        dir: m.is_dir(),
        link,
        size: (!m.is_dir()).then(|| m.len()),
        mtime: m.modified().ok().map(ms),
        #[cfg(unix)]
        mode: Some(m.mode() & 0o7777),
        #[cfg(unix)]
        owner: Some(user_name(m.uid())),
        #[cfg(unix)]
        group: Some(group_name(m.gid())),
        ..Entry::new(name, false)
    })
}

#[cfg(unix)]
pub fn cpath(p: &Path) -> io::Result<CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(CString::new(p.as_os_str().as_bytes())?)
}

/// Tags, other extended attributes and the ACL.
#[cfg(target_os = "macos")]
pub fn copy_metadata(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (cpath(from)?, cpath(to)?);
    match unsafe { libc::copyfile(a.as_ptr(), b.as_ptr(), std::ptr::null_mut(), libc::COPYFILE_ACL | libc::COPYFILE_XATTR) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}
/// Extended attributes, which on Linux include the ACL. As far as they go: some file systems have none and
/// some attributes are for root only.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn copy_metadata(from: &Path, to: &Path) -> io::Result<()> {
    for n in xattr::list(from).into_iter().flatten() {
        if let Ok(Some(v)) = xattr::get(from, &n) {
            let _ = xattr::set(to, &n, &v);
        }
    }
    Ok(())
}
// ponytail: a file that is overwritten gets the folder's default ACL; ReplaceFileW would keep its own.
#[cfg(windows)]
pub fn copy_metadata(_: &Path, _: &Path) -> io::Result<()> {
    Ok(())
}

pub fn set_mtime(path: &Path, ms: i64) -> io::Result<()> {
    let t = if ms >= 0 { UNIX_EPOCH + Duration::from_millis(ms as u64) } else { UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs()) };
    let mut o = fs::OpenOptions::new();
    // Read-only is enough for futimens on files we own, and works on folders.
    #[cfg(unix)]
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES; FILE_FLAG_BACKUP_SEMANTICS opens folders.
        o.access_mode(0x100).custom_flags(0x0200_0000);
    }
    o.open(path)?.set_modified(t)
}

impl Fs for Local {
    fn at_once(&self) -> usize {
        WORKERS
    }
    fn in_place(&self) -> bool {
        true
    }
    fn real_path(&self, path: &str) -> Option<String> {
        Some(Loc::local(plain(&fs::canonicalize(native(path).ok()?).ok()?).to_str()?).path)
    }
    fn base(&self) -> String {
        String::new()
    }
    fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        #[cfg(windows)]
        if path == "/" {
            let set = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
            return Ok((0..26u8).filter(|i| set >> i & 1 == 1).map(|i| Entry::new(format!("{}:", (b'A' + i) as char), true)).collect());
        }
        let mut v = vec![];
        for e in fs::read_dir(native(path)?)? {
            let e = e?;
            // Files may vanish between readdir and lstat; that is not an error.
            if let Ok(x) = entry(&e.path(), e.file_name().to_string_lossy().into_owned()) {
                v.push(x);
            }
        }
        Ok(v)
    }
    fn stat(&self, path: &str) -> io::Result<Entry> {
        if cfg!(windows) && path == "/" {
            return Ok(Entry::new("", true));
        }
        entry(&native(path)?, path.rsplit('/').next().unwrap_or("").into())
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let mut f = fs::File::open(native(path)?)?;
        if offset > 0 {
            f.seek(io::SeekFrom::Start(offset))?;
        }
        Ok(Box::new(f))
    }
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        let mut o = fs::OpenOptions::new();
        if append { o.append(true).create(true) } else { o.write(true).create(true).truncate(true) };
        Ok(Box::new(o.open(native(path)?)?))
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        fs::create_dir(native(path)?)
    }
    fn remove(&self, path: &str, dir: bool) -> io::Result<()> {
        let path = native(path)?;
        let t = fs::symlink_metadata(&path)?.file_type();
        // Windows has two kinds of links, and unlinks those to folders like folders.
        #[cfg(windows)]
        if std::os::windows::fs::FileTypeExt::is_symlink_dir(&t) {
            return fs::remove_dir(path);
        }
        // `dir` is also set for links to directories, and those are unlinked.
        if dir && !t.is_symlink() { fs::remove_dir(path) } else { fs::remove_file(path) }
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        fs::rename(native(from)?, native(to)?)
    }
    fn set_mtime(&self, path: &str, ms: i64) -> io::Result<()> {
        set_mtime(&native(path)?, ms)
    }
    #[cfg(unix)]
    fn set_mode(&self, path: &str, mode: u32) -> io::Result<()> {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    fn read_link(&self, path: &str) -> io::Result<String> {
        let t = plain(&fs::read_link(native(path)?)?);
        #[cfg(windows)]
        return Ok(if t.is_absolute() { Loc::local(t.to_string_lossy()).path } else { t.to_string_lossy().replace('\\', "/") });
        #[cfg(unix)]
        Ok(t.to_string_lossy().into_owned())
    }
    fn symlink(&self, target: &str, path: &str) -> io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, path);
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            let at = clean(&if target.starts_with('/') { target.into() } else { join(parent_of(path).unwrap_or("/"), target) });
            let to = if target.starts_with('/') { plain(&native(target)?) } else { target.replace('/', "\\").into() };
            if native(&at)?.is_dir() { symlink_dir(to, native(path)?) } else { symlink_file(to, native(path)?) }
        }
    }
    fn local_path(&self, path: &str) -> Option<PathBuf> {
        native(path).ok()
    }
    fn space(&self, path: &str) -> Option<(u64, u64)> {
        #[cfg(windows)]
        {
            let (mut free, mut total) = (0, 0);
            let p = wide(&native(path).ok()?);
            let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(p.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
            (ok != 0).then_some((free, total))
        }
        #[cfg(unix)]
        {
            let c = CString::new(path).ok()?;
            // macOS counts in 32 bits in statvfs.
            #[cfg(target_os = "macos")]
            use libc::{statfs as call, statfs as Stat};
            #[cfg(not(target_os = "macos"))]
            use libc::{statvfs as call, statvfs as Stat};
            unsafe {
                let mut s: Stat = std::mem::zeroed();
                if call(c.as_ptr(), &mut s) != 0 {
                    return None;
                }
                #[cfg(target_os = "macos")]
                let unit = s.f_bsize as u64;
                #[cfg(not(target_os = "macos"))]
                let unit = s.f_frsize as u64;
                Some((s.f_bavail as u64 * unit, s.f_blocks as u64 * unit))
            }
        }
    }
}

/// Mounted volumes a user cares about: `/` and everything under `/Volumes`.
#[cfg(target_os = "macos")]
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

#[cfg(windows)]
#[test]
fn windows_paths() {
    assert_eq!(native("/C:/a/b").unwrap(), PathBuf::from(r"\\?\C:\a\b"));
    assert_eq!(native("/c:").unwrap(), PathBuf::from(r"\\?\c:\"));
    for bad in ["/", "/a", "/C:/..\\x", "/C:/x:stream", "/C:/a/../b", "/server/share", "/C:/nul\0"] {
        assert!(native(bad).is_err(), "{bad}");
    }
    assert_eq!(Loc::local(r"C:\a\..\b").display(), "C:/b");
    assert_eq!(resolve("C:/").unwrap().path, "/C:");
    assert!(Loc::local("/").list().unwrap().iter().any(|e| e.name == "C:"));
}
