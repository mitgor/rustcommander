//! Object stores and cloud drives through OpenDAL.
use super::url::Url;
use super::*;
use opendal::blocking::{Operator, Writer};
use opendal::layers::RetryLayer;
use opendal::options::WriteOptions;
use opendal::{ErrorKind, Metadata};

pub const SCHEMES: [&str; 11] = ["s3", "gcs", "azblob", "gdrive", "dropbox", "onedrive", "webdav", "webdavs", "webhdfs", "http", "https"];

pub struct Dal {
    u: Url,
    op: Operator,
    asy: opendal::Operator,
}

fn err(e: opendal::Error) -> io::Error {
    let k = match e.kind() {
        ErrorKind::NotFound => io::ErrorKind::NotFound,
        ErrorKind::PermissionDenied => io::ErrorKind::PermissionDenied,
        ErrorKind::AlreadyExists => io::ErrorKind::AlreadyExists,
        ErrorKind::Unsupported => io::ErrorKind::Unsupported,
        ErrorKind::IsADirectory => io::ErrorKind::IsADirectory,
        ErrorKind::NotADirectory => io::ErrorKind::NotADirectory,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(k, e.to_string())
}

/// OpenDAL paths are relative to the root, folders end with `/`.
fn file(p: &str) -> &str {
    p.trim_start_matches('/')
}
fn folder(p: &str) -> String {
    if p == "/" { "/".into() } else { format!("{}/", file(p)) }
}

fn entry(name: &str, m: &Metadata) -> Entry {
    let mut e = Entry::new(name, m.is_dir());
    e.size = m.is_file().then(|| m.content_length());
    e.mtime = m.last_modified().map(|t| t.into_inner().as_millisecond());
    e
}

impl Dal {
    pub fn connect(u: &Url) -> io::Result<Dal> {
        let hostport = match u.port {
            Some(p) => format!("{}:{p}", u.host),
            None => u.host.clone(),
        };
        let mut kv: Vec<(String, String)> = vec![];
        let mut set = |k: &str, v: &str| {
            if !v.is_empty() {
                kv.push((k.into(), v.into()))
            }
        };
        let scheme = match u.scheme.as_str() {
            "s3" => {
                set("bucket", &u.host);
                set("access_key_id", &u.user);
                set("secret_access_key", &u.password);
                set("region", u.opt("region").unwrap_or("us-east-1"));
                "s3"
            }
            "gcs" => {
                set("bucket", &u.host);
                "gcs"
            }
            "azblob" => {
                set("container", &u.host);
                set("account_name", &u.user);
                set("account_key", &u.password);
                "azblob"
            }
            "webdav" | "webdavs" | "http" | "https" => {
                let tls = matches!(u.scheme.as_str(), "webdavs" | "https");
                set("endpoint", &format!("{}://{hostport}", if tls { "https" } else { "http" }));
                set("username", &u.user);
                set("password", &u.password);
                if u.scheme.starts_with("webdav") {
                    // Would look for the parent folder before every upload; copying makes folders itself.
                    set("disable_create_dir", "true");
                }
                if u.scheme.starts_with("webdav") { "webdav" } else { "http" }
            }
            "webhdfs" => {
                set("endpoint", &format!("http://{hostport}"));
                set("user_name", &u.user);
                "webhdfs"
            }
            s => s,
        };
        for (k, v) in &u.opts {
            set(k, v);
        }
        let _g = rt().enter();
        let asy = opendal::Operator::via_iter(scheme, kv).map_err(err)?.layer(RetryLayer::new().with_max_times(3));
        let d = Dal { u: u.clone(), op: Operator::new(asy.clone()).map_err(err)?, asy };
        // Find out about bad credentials now, not in the middle of a copy.
        if !matches!(scheme, "http") {
            match d.op.check() {
                Err(e) if e.kind() == ErrorKind::PermissionDenied => return Err(Need::Auth { url: u.to_public() }.err()),
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(err(e)),
                _ => {}
            }
        }
        Ok(d)
    }
    fn is_http(&self) -> bool {
        self.u.scheme.starts_with("http")
    }
    /// The services this was tried with. Others may limit requests, or make the same folder twice.
    fn fast(&self) -> bool {
        self.u.scheme == "s3" || self.is_webdav()
    }
    fn is_webdav(&self) -> bool {
        self.u.scheme.starts_with("webdav")
    }
}

/// Entries of a web server's index page: links that stay directly below the current folder.
fn links(html: &str) -> Vec<Entry> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)<a\s[^>]*href\s*=\s*["']?([^"'\s>]+)"#).unwrap());
    let mut v: Vec<Entry> = vec![];
    for c in re.captures_iter(html) {
        let h = c[1].split(['?', '#']).next().unwrap().trim_start_matches("./").replace("&amp;", "&");
        let name = url::decode(h.trim_end_matches('/'));
        if name.is_empty() || name.contains(['/', ':']) || name == ".." || v.iter().any(|e| e.name == name) {
            continue;
        }
        v.push(Entry::new(name, h.ends_with('/')));
    }
    v
}

/// Not OpenDAL's own `StdWriter`: that one stores the half-written file when it is dropped.
// ponytail: S3's limit of 10,000 parts means 80 GB per file with parts of this size.
const PART: usize = 8 << 20;
struct DalSink(Option<Writer>);
impl Write for DalSink {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.as_mut().unwrap().write(b.to_vec()).map_err(err)?;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Sink for DalSink {
    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.0.as_mut().unwrap().close().map_err(err)?;
        self.0 = None;
        Ok(())
    }
}
impl Drop for DalSink {
    fn drop(&mut self) {
        if let Some(w) = &mut self.0 {
            let _ = w.abort();
        }
    }
}

/// For services that take a file only in one piece (WebDAV, Google Drive, ...): spool, then send.
struct SpoolSink {
    f: std::fs::File,
    tmp: PathBuf,
    path: String,
    op: Operator,
}
impl Write for SpoolSink {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.f.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Sink for SpoolSink {
    fn finish(self: Box<Self>) -> io::Result<()> {
        // Mapped, not read: uploads can be larger than memory.
        // SAFETY: nobody else knows about this file, so nobody changes it meanwhile.
        let map = unsafe { memmap2::Mmap::map(&self.f)? };
        self.op.write(&self.path, bytes::Bytes::from_owner(map)).map(drop).map_err(err)
    }
}
impl Drop for SpoolSink {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.tmp);
    }
}
impl Fs for Dal {
    fn base(&self) -> String {
        self.u.base()
    }
    fn writable(&self) -> bool {
        !self.is_http()
    }
    fn at_once(&self) -> usize {
        if self.fast() { WORKERS } else { 1 }
    }
    fn copy(&self, from: &str, to: &str, size: u64, stop: &dyn Fn() -> bool) -> io::Result<()> {
        // S3 copies larger ones in parts, which would stay behind when it is stopped.
        if !self.fast() || size > 5 << 30 {
            return unsupported();
        }
        if self.is_webdav() {
            // WebDAV would replace a folder of that name, with all that is in it.
            match self.op.stat(file(to)) {
                Ok(m) if m.is_file() => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Ok(_) => return Err(io::ErrorKind::IsADirectory.into()),
                Err(e) => return Err(err(e)),
            }
        }
        rt().block_on(async {
            let work = self.asy.copy(file(from), file(to));
            tokio::pin!(work);
            loop {
                match tokio::time::timeout(std::time::Duration::from_millis(100), &mut work).await {
                    Ok(r) => return r.map(drop).map_err(err),
                    Err(_) if stop() => return Err(io::ErrorKind::Interrupted.into()),
                    Err(_) => {}
                }
            }
        })
    }
    fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        let dir = folder(path);
        if self.is_http() {
            let page = self.op.read(&url::encode(&dir, "/")).map_err(err)?.to_vec();
            return Ok(links(&String::from_utf8_lossy(&page)));
        }
        let mut v = vec![];
        for e in self.op.list(&dir).map_err(err)? {
            // Object stores report the folder itself as its first entry.
            if file(e.path()).trim_end_matches('/') == file(path) || e.name().trim_end_matches('/').is_empty() {
                continue;
            }
            v.push(entry(e.name().trim_end_matches('/'), e.metadata()));
        }
        Ok(v)
    }
    fn stat(&self, path: &str) -> io::Result<Entry> {
        let name = path.rsplit('/').next().unwrap_or("");
        if path == "/" {
            return Ok(Entry::new("/", true));
        }
        if self.is_http() {
            let m = self.op.stat(&url::encode(file(path), "/")).map_err(err)?;
            return Ok(entry(name, &m));
        }
        match self.op.stat(file(path)) {
            Ok(m) => Ok(entry(name, &m)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::IsADirectory) => {
                self.op.stat(&folder(path)).map(|m| entry(name, &m)).map_err(err)
            }
            Err(e) => Err(err(e)),
        }
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let p = if self.is_http() { url::encode(file(path), "/") } else { file(path).into() };
        Ok(Box::new(self.op.reader(&p).map_err(err)?.into_std_read(offset..).map_err(err)?))
    }
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        if append {
            return unsupported();
        }
        if !self.op.info().capability().write_can_multi() {
            let tmp = temp_file("upload");
            let f = std::fs::File::options().read(true).write(true).create_new(true).open(&tmp)?;
            return Ok(Box::new(SpoolSink { f, tmp, path: file(path).into(), op: self.op.clone() }));
        }
        let how = if self.fast() { WriteOptions { chunk: Some(PART), concurrent: 8, ..Default::default() } } else { Default::default() };
        Ok(Box::new(DalSink(Some(self.op.writer_options(file(path), how).map_err(err)?))))
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        self.op.create_dir(&folder(path)).map_err(err)
    }
    fn remove(&self, path: &str, dir: bool) -> io::Result<()> {
        if dir { self.op.delete(&folder(path)) } else { self.op.delete(file(path)) }.map_err(err)
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.op.rename(file(from), file(to)).map_err(err)
    }
}

#[test]
fn index_page_links() {
    let v = links(r#"<a href="../">Up</a><a href="?C=M">s</a><a class=x href="a%20b.zip">a</a><A HREF='sub/'>s</A><a href="http://x/y">z</a><a href="/abs">q</a>"#);
    let n: Vec<_> = v.iter().map(|e| (e.name.as_str(), e.dir)).collect();
    assert_eq!(n, [("a b.zip", false), ("sub", true)]);
}
