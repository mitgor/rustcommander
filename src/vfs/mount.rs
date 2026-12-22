//! SMB, NFS and AFP are mounted by macOS itself, exactly like Finder's "Connect to Server".
use super::url::Url;
use super::*;

#[cfg(target_os = "macos")]
pub use netfs::mount;

#[cfg(not(target_os = "macos"))]
pub fn mount(u: &Url) -> io::Result<Loc> {
    let how = if cfg!(windows) { "Connect it to a drive letter" } else { "Mount it" };
    Err(io::Error::new(io::ErrorKind::Unsupported, format!("{how} with your system's tools and open the folder it appears in: {}", u.to_public())))
}

#[cfg(target_os = "macos")]
mod netfs {
use super::*;
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFURL};
use std::ffi::c_void;
use std::ptr::null;

#[link(name = "NetFS", kind = "framework")]
unsafe extern "C" {
    fn NetFSMountURLSync(
        url: *const CFURL, mountpath: *const CFURL, user: *const CFString, passwd: *const CFString,
        open_options: *const c_void, mount_options: *const c_void, mountpoints: *mut *const CFArray,
    ) -> i32;
}

pub fn mount(u: &Url) -> io::Result<Loc> {
    let mut clean_url = u.clone();
    (clean_url.password, clean_url.opts) = (String::new(), vec![]);
    let text = clean_url.to_public().replace(' ', "%20");
    let cf_url = CFURL::from_string(None, &CFString::from_str(&text), None)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("Malformed URL: {text}")))?;
    let user = (!u.user.is_empty()).then(|| CFString::from_str(&u.user));
    let pass = (!u.password.is_empty()).then(|| CFString::from_str(&u.password));
    let mut points: *const CFArray = null();
    let rc = unsafe {
        NetFSMountURLSync(
            &*cf_url, null(), user.as_deref().map_or(null(), |s| s as *const _), pass.as_deref().map_or(null(), |s| s as *const _),
            null(), null(), &mut points,
        )
    };
    if rc != 0 {
        return Err(match rc {
            // EAUTH / EACCES / EPERM and the user-cancelled code.
            80 | 13 | 1 => Need::Auth { url: u.to_public() }.err(),
            -128 => io::Error::new(io::ErrorKind::Interrupted, "Cancelled"),
            e if e > 0 => io::Error::from_raw_os_error(e),
            e => io::Error::other(format!("Cannot mount {text} (error {e})")),
        });
    }
    let arr = std::ptr::NonNull::new(points.cast_mut()).ok_or_else(|| io::Error::other("No mount point returned"))?;
    let arr: CFRetained<CFArray> = unsafe { CFRetained::from_raw(arr) };
    if arr.count() == 0 {
        return Err(io::Error::other("No mount point returned"));
    }
    let s = unsafe { &*(arr.value_at_index(0) as *const CFString) };
    Ok(Loc::local(s.to_string()))
}
}
