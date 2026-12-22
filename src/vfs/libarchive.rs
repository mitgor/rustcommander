//! Minimal bindings to libarchive: part of macOS and FreeBSD, a package elsewhere.
//! The API used here has been stable since libarchive 3.0.
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};
#[cfg(unix)]
use libc::mode_t;
use std::io;
use std::path::Path;

/// `__LA_MODE_T`
#[cfg(windows)]
#[allow(non_camel_case_types)]
type mode_t = u16;
#[cfg(unix)]
type Char = c_char;
#[cfg(windows)]
type Char = u16;

#[repr(C)]
pub struct Archive([u8; 0]);
#[repr(C)]
pub struct AEntry([u8; 0]);

#[link(name = "archive")]
unsafe extern "C" {
    fn archive_error_string(a: *mut Archive) -> *const c_char;
    fn archive_read_new() -> *mut Archive;
    fn archive_read_support_filter_all(a: *mut Archive) -> c_int;
    fn archive_read_support_format_all(a: *mut Archive) -> c_int;
    fn archive_read_support_format_raw(a: *mut Archive) -> c_int;
    fn archive_read_add_passphrase(a: *mut Archive, p: *const c_char) -> c_int;
    #[cfg_attr(windows, link_name = "archive_read_open_filename_w")]
    fn archive_read_open_filename(a: *mut Archive, f: *const Char, block: usize) -> c_int;
    fn archive_read_next_header(a: *mut Archive, e: *mut *mut AEntry) -> c_int;
    fn archive_read_data(a: *mut Archive, buf: *mut c_void, n: usize) -> isize;
    fn archive_read_free(a: *mut Archive) -> c_int;

    fn archive_write_new() -> *mut Archive;
    fn archive_write_set_format_zip(a: *mut Archive) -> c_int;
    fn archive_write_set_format_7zip(a: *mut Archive) -> c_int;
    fn archive_write_set_format_pax_restricted(a: *mut Archive) -> c_int;
    fn archive_write_add_filter_gzip(a: *mut Archive) -> c_int;
    fn archive_write_add_filter_bzip2(a: *mut Archive) -> c_int;
    fn archive_write_add_filter_xz(a: *mut Archive) -> c_int;
    fn archive_write_set_options(a: *mut Archive, o: *const c_char) -> c_int;
    #[cfg_attr(windows, link_name = "archive_write_open_filename_w")]
    fn archive_write_open_filename(a: *mut Archive, f: *const Char) -> c_int;
    fn archive_write_header(a: *mut Archive, e: *mut AEntry) -> c_int;
    fn archive_write_data(a: *mut Archive, b: *const c_void, n: usize) -> isize;
    fn archive_write_finish_entry(a: *mut Archive) -> c_int;
    fn archive_write_close(a: *mut Archive) -> c_int;
    fn archive_write_free(a: *mut Archive) -> c_int;

    fn archive_entry_new() -> *mut AEntry;
    fn archive_entry_free(e: *mut AEntry);
    fn archive_entry_pathname(e: *mut AEntry) -> *const c_char;
    fn archive_entry_pathname_utf8(e: *mut AEntry) -> *const c_char;
    fn archive_entry_symlink_utf8(e: *mut AEntry) -> *const c_char;
    fn archive_entry_symlink(e: *mut AEntry) -> *const c_char;
    fn archive_entry_hardlink(e: *mut AEntry) -> *const c_char;
    fn archive_entry_uname(e: *mut AEntry) -> *const c_char;
    fn archive_entry_gname(e: *mut AEntry) -> *const c_char;
    fn archive_entry_filetype(e: *mut AEntry) -> mode_t;
    fn archive_entry_perm(e: *mut AEntry) -> mode_t;
    fn archive_entry_size(e: *mut AEntry) -> i64;
    fn archive_entry_size_is_set(e: *mut AEntry) -> c_int;
    fn archive_entry_mtime(e: *mut AEntry) -> i64;
    fn archive_entry_mtime_nsec(e: *mut AEntry) -> c_long;
    fn archive_entry_mtime_is_set(e: *mut AEntry) -> c_int;
    fn archive_entry_is_encrypted(e: *mut AEntry) -> c_int;
    fn archive_entry_set_pathname_utf8(e: *mut AEntry, p: *const c_char);
    fn archive_entry_set_symlink_utf8(e: *mut AEntry, p: *const c_char);
    fn archive_entry_set_filetype(e: *mut AEntry, t: c_uint);
    fn archive_entry_set_perm(e: *mut AEntry, p: mode_t);
    fn archive_entry_set_size(e: *mut AEntry, s: i64);
    fn archive_entry_set_mtime(e: *mut AEntry, t: i64, ns: c_long);
}

const OK: c_int = 0;
const EOF: c_int = 1;
const WARN: c_int = -20;

pub const IFREG: u16 = 0o100000;
pub const IFDIR: u16 = 0o040000;
pub const IFLNK: u16 = 0o120000;

/// libarchive converts names through the C locale, which is "C" unless told otherwise.
fn init_locale() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        // Windows knows the last one; not every Linux has the first.
        for l in [c"en_US.UTF-8", c"C.UTF-8", c".UTF-8"] {
            if !libc::setlocale(libc::LC_CTYPE, l.as_ptr()).is_null() {
                break;
            }
        }
    });
}

unsafe fn text(p: *const c_char) -> Option<String> {
    (!p.is_null()).then(|| decode(unsafe { CStr::from_ptr(p) }.to_bytes()))
}
/// Names that aren't UTF-8 are read as CP437, zip's original character set. It may be the wrong guess,
/// but it gives every byte a character of its own, so different names stay different.
fn decode(b: &[u8]) -> String {
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    std::str::from_utf8(b).map(String::from).unwrap_or_else(|_| {
        let high: Vec<char> = HIGH.chars().collect();
        b.iter().map(|&c| if c < 128 { c as char } else { high[c as usize - 128] }).collect()
    })
}
unsafe fn error(a: *mut Archive) -> io::Error {
    let m = unsafe { text(archive_error_string(a)) }.unwrap_or_else(|| "Archive error".into());
    io::Error::new(io::ErrorKind::InvalidData, m)
}
#[cfg(unix)]
fn cstr(p: &Path) -> io::Result<CString> {
    super::local::cpath(p)
}
#[cfg(windows)]
fn cstr(p: &Path) -> io::Result<Vec<u16>> {
    Ok(super::local::wide(p))
}

/// What the header of one archive member says.
#[derive(Debug, Clone)]
pub struct Header {
    pub path: String,
    pub filetype: u16,
    pub size: Option<u64>,
    pub mtime: Option<i64>,
    pub mode: u32,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub symlink: Option<String>,
    pub hardlink: Option<String>,
    pub encrypted: bool,
}

pub struct Reader {
    a: *mut Archive,
    e: *mut AEntry,
}
// The handle is only ever used by the thread that currently owns the Reader.
unsafe impl Send for Reader {}

impl Reader {
    pub fn open(file: &Path, raw: bool, password: Option<&str>) -> io::Result<Reader> {
        init_locale();
        let f = cstr(file)?;
        unsafe {
            let a = archive_read_new();
            let r = Reader { a, e: std::ptr::null_mut() };
            archive_read_support_filter_all(a);
            if raw { archive_read_support_format_raw(a) } else { archive_read_support_format_all(a) };
            if let Some(p) = password {
                archive_read_add_passphrase(a, CString::new(p)?.as_ptr());
            }
            if archive_read_open_filename(a, f.as_ptr(), 1 << 16) != OK {
                return Err(error(a));
            }
            Ok(r)
        }
    }
    pub fn next(&mut self) -> io::Result<Option<Header>> {
        unsafe {
            match archive_read_next_header(self.a, &mut self.e) {
                EOF => Ok(None),
                OK | WARN => {
                    let e = self.e;
                    Ok(Some(Header {
                        path: text(archive_entry_pathname_utf8(e)).or_else(|| text(archive_entry_pathname(e))).unwrap_or_default(),
                        filetype: archive_entry_filetype(e) as u16,
                        size: (archive_entry_size_is_set(e) != 0).then(|| archive_entry_size(e).max(0) as u64),
                        mtime: (archive_entry_mtime_is_set(e) != 0)
                            .then(|| archive_entry_mtime(e) * 1000 + archive_entry_mtime_nsec(e) as i64 / 1_000_000),
                        mode: archive_entry_perm(e) as u32 & 0o7777,
                        owner: text(archive_entry_uname(e)).filter(|s| !s.is_empty()),
                        group: text(archive_entry_gname(e)).filter(|s| !s.is_empty()),
                        symlink: text(archive_entry_symlink_utf8(e)).or_else(|| text(archive_entry_symlink(e))),
                        hardlink: text(archive_entry_hardlink(e)),
                        encrypted: archive_entry_is_encrypted(e) != 0,
                    }))
                }
                _ => Err(error(self.a)),
            }
        }
    }
}
impl io::Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { archive_read_data(self.a, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 { Err(unsafe { error(self.a) }) } else { Ok(n as usize) }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { archive_read_free(self.a) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    SevenZip,
}

pub struct Writer {
    a: *mut Archive,
}
unsafe impl Send for Writer {}

pub struct NewEntry<'a> {
    pub path: &'a str,
    pub filetype: u16,
    pub size: u64,
    pub mtime: Option<i64>,
    pub mode: u32,
    pub symlink: Option<&'a str>,
}

impl Writer {
    pub fn create(file: &Path, format: Format) -> io::Result<Writer> {
        init_locale();
        let f = cstr(file)?;
        unsafe {
            let a = archive_write_new();
            let w = Writer { a };
            match format {
                Format::Zip => {
                    archive_write_set_format_zip(a);
                    // Marks names as UTF-8 so that other unzippers show accents correctly.
                    archive_write_set_options(a, c"zip:hdrcharset=UTF-8".as_ptr());
                }
                Format::SevenZip => {
                    archive_write_set_format_7zip(a);
                }
                f => {
                    archive_write_set_format_pax_restricted(a);
                    match f {
                        Format::TarGz => archive_write_add_filter_gzip(a),
                        Format::TarBz2 => archive_write_add_filter_bzip2(a),
                        Format::TarXz => archive_write_add_filter_xz(a),
                        _ => OK,
                    };
                }
            }
            if archive_write_open_filename(a, f.as_ptr()) != OK {
                return Err(error(a));
            }
            Ok(w)
        }
    }
    /// Starts a member; its `size` bytes follow through `io::Write`.
    pub fn start(&mut self, n: &NewEntry) -> io::Result<()> {
        let path = CString::new(n.path)?;
        let link = n.symlink.map(CString::new).transpose()?;
        unsafe {
            let e = archive_entry_new();
            archive_entry_set_pathname_utf8(e, path.as_ptr());
            archive_entry_set_filetype(e, n.filetype as c_uint);
            archive_entry_set_perm(e, n.mode as mode_t);
            archive_entry_set_size(e, if n.filetype == IFREG { n.size as i64 } else { 0 });
            if let Some(ms) = n.mtime {
                archive_entry_set_mtime(e, ms.div_euclid(1000), (ms.rem_euclid(1000) * 1_000_000) as c_long);
            }
            if let Some(l) = &link {
                archive_entry_set_symlink_utf8(e, l.as_ptr());
            }
            let r = archive_write_header(self.a, e);
            archive_entry_free(e);
            if r != OK && r != WARN { Err(error(self.a)) } else { Ok(()) }
        }
    }
    pub fn end(&mut self) -> io::Result<()> {
        unsafe { if archive_write_finish_entry(self.a) < WARN { Err(error(self.a)) } else { Ok(()) } }
    }
    pub fn close(self) -> io::Result<()> {
        unsafe { if archive_write_close(self.a) != OK { Err(error(self.a)) } else { Ok(()) } }
    }
}
impl io::Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = unsafe { archive_write_data(self.a, buf.as_ptr().cast(), buf.len()) };
        match n {
            n if n < 0 => Err(unsafe { error(self.a) }),
            0 => Err(io::Error::new(io::ErrorKind::WriteZero, "File grew while it was being archived")),
            n => Ok(n as usize),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        unsafe { archive_write_free(self.a) };
    }
}
