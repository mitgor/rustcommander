use super::url::Url;
use super::*;
use std::net::ToSocketAddrs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant, UNIX_EPOCH};
use suppaftp::list::{File as Listed, ListParser, PosixPexQuery};
use suppaftp::native_tls::TlsConnector;
use suppaftp::types::{FileType, Mode};
use suppaftp::{FtpError, NativeTlsConnector, NativeTlsFtpStream, Status, TlsStream, TransferStream};

pub struct Ftp {
    u: Url,
    pool: Arc<Pool>,
    home: Option<String>,
}

/// Control connections. A running transfer blocks its connection, so there can be several.
struct Pool {
    idle: Mutex<Vec<(NativeTlsFtpStream, Instant)>>,
    open: AtomicUsize,
    /// How many the server allows, as far as known.
    most: AtomicUsize,
    /// Can the server tell about one file without listing its folder?
    mlst: AtomicBool,
}
/// A connection in use. It is closed when dropped, unless it goes back with `keep`.
struct Conn {
    c: Option<NativeTlsFtpStream>,
    pool: Arc<Pool>,
}
impl Conn {
    fn get(&mut self) -> &mut NativeTlsFtpStream {
        self.c.as_mut().unwrap()
    }
    /// Only for one that has nothing half-finished on it.
    fn keep(mut self) {
        if let Some(c) = self.c.take() {
            self.pool.idle.lock().unwrap().push((c, Instant::now()));
        }
    }
}
impl Drop for Conn {
    fn drop(&mut self) {
        if self.c.is_some() {
            self.pool.open.fetch_sub(1, Relaxed);
        }
    }
}

fn err(e: FtpError) -> io::Error {
    match e {
        FtpError::ConnectionError(e) => e,
        FtpError::UnexpectedResponse(r) => {
            let t = r.to_string();
            let l = t.to_lowercase();
            let kind = if r.status == Status::FileUnavailable {
                if l.contains("exist") && !l.contains("no") {
                    io::ErrorKind::AlreadyExists
                } else if l.contains("denied") || l.contains("permi") {
                    io::ErrorKind::PermissionDenied
                } else {
                    io::ErrorKind::NotFound
                }
            } else {
                io::ErrorKind::Other
            };
            io::Error::new(kind, t)
        }
        e => io::Error::other(e.to_string()),
    }
}

/// A CR/LF in a name would let it smuggle a second FTP command.
fn safe(p: &str) -> io::Result<&str> {
    if p.contains(['\r', '\n']) { Err(io::Error::new(io::ErrorKind::InvalidInput, "Line breaks are not allowed in FTP file names")) } else { Ok(p) }
}

impl Ftp {
    pub fn connect(u: &Url) -> io::Result<Ftp> {
        let pool = Pool { idle: Default::default(), open: 0.into(), most: WORKERS.into(), mlst: true.into() };
        let mut f = Ftp { u: u.clone(), pool: Arc::new(pool), home: None };
        let mut c = f.take()?;
        f.home = c.get().pwd().ok();
        c.keep();
        Ok(f)
    }
    pub fn home(&self) -> Option<String> {
        self.home.clone()
    }
    fn dial(&self) -> io::Result<NativeTlsFtpStream> {
        let u = &self.u;
        let mut last = io::Error::new(io::ErrorKind::NotFound, format!("Unknown host {}", u.host));
        let mut conn = None;
        for a in (u.host.as_str(), u.port.unwrap_or(21)).to_socket_addrs()? {
            match NativeTlsFtpStream::connect_timeout(a, Duration::from_secs(20)) {
                Ok(c) => {
                    conn = Some(c);
                    break;
                }
                Err(e) => last = err(e),
            }
        }
        // A dead network must end in an error, not in a read that never returns.
        const QUIET: Option<Duration> = Some(Duration::from_secs(60));
        let mut c = conn.ok_or(last)?.passive_stream_builder(|a| {
            let s = std::net::TcpStream::connect_timeout(&a, Duration::from_secs(20)).map_err(FtpError::ConnectionError)?;
            s.set_read_timeout(QUIET).and_then(|_| s.set_write_timeout(QUIET)).map_err(FtpError::ConnectionError)?;
            Ok(s)
        });
        c.get_ref().set_read_timeout(QUIET)?;
        c.get_ref().set_write_timeout(QUIET)?;
        if u.scheme == "ftps" {
            let tls = NativeTlsConnector::from(TlsConnector::new().map_err(io::Error::other)?);
            c = c.into_secure(tls, &u.host).map_err(err)?;
        }
        let (user, pass) = if u.user.is_empty() { ("anonymous", "anonymous@") } else { (u.user.as_str(), u.password.as_str()) };
        match c.login(safe(user)?, safe(pass)?) {
            Ok(()) => {}
            Err(FtpError::UnexpectedResponse(_)) => return Err(Need::Auth { url: u.to_public() }.err()),
            Err(e) => return Err(err(e)),
        }
        if u.opt("passive") == Some("false") {
            c.set_mode(Mode::Active);
        }
        c.set_passive_nat_workaround(true);
        c.transfer_type(FileType::Binary).map_err(err)?;
        let _ = c.opts("UTF8", Some("ON"));
        Ok(c)
    }
    fn take(&self) -> io::Result<Conn> {
        loop {
            let Some((c, since)) = self.pool.idle.lock().unwrap().pop() else { break };
            let mut c = Conn { c: Some(c), pool: self.pool.clone() };
            // Servers drop idle connections; notice before the real command fails.
            if since.elapsed() < Duration::from_secs(5) || c.get().noop().is_ok() {
                return Ok(c);
            }
        }
        // Counted from the start: others may be logging in at the same time.
        self.pool.open.fetch_add(1, Relaxed);
        self.dial().map(|c| Conn { c: Some(c), pool: self.pool.clone() }).inspect_err(|_| {
            // Many servers allow only a few. Make do with those that are open.
            let others = self.pool.open.fetch_sub(1, Relaxed) - 1;
            if others > 0 {
                self.pool.most.fetch_min(others, Relaxed);
            }
        })
    }
    fn with<T>(&self, f: impl FnOnce(&mut NativeTlsFtpStream) -> Result<T, FtpError>) -> io::Result<T> {
        let mut c = self.take()?;
        let r = f(c.get());
        if !matches!(r, Err(FtpError::ConnectionError(_))) {
            c.keep();
        }
        r.map_err(err)
    }
    /// One file without its whole folder. `None` when the server can't do that.
    fn single(&self, path: &str) -> io::Result<Option<Entry>> {
        if !self.pool.mlst.load(Relaxed) {
            return Ok(None);
        }
        let mut other = false;
        let r = self.with(|c| {
            let r = c.mlst(Some(path));
            other = matches!(&r, Err(e) if !matches!(e, FtpError::ConnectionError(_)) && !matches!(e, FtpError::UnexpectedResponse(r) if r.status == Status::FileUnavailable));
            r
        });
        match r.map(|l| ListParser::parse_mlst(&l)) {
            Ok(Ok(f)) => {
                // Named with its path here.
                let mut e = entry(&f);
                e.name = path.rsplit('/').next().unwrap().into();
                e.hidden = e.name.starts_with('.');
                Ok(Some(e))
            }
            Err(e) if !other => Err(e),
            _ => {
                self.pool.mlst.store(false, Relaxed);
                Ok(None)
            }
        }
    }
}

fn entry(f: &Listed) -> Entry {
    let mut e = Entry::new(f.name(), f.is_directory());
    e.link = f.is_symlink();
    e.size = (!e.dir).then(|| f.size() as u64);
    e.mtime = f.modified().duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as i64).filter(|t| *t > 0);
    let mut m = 0;
    for (i, who) in [PosixPexQuery::Others, PosixPexQuery::Group, PosixPexQuery::Owner].into_iter().enumerate() {
        let bits = (f.can_read(who) as u32) << 2 | (f.can_write(who) as u32) << 1 | f.can_execute(who) as u32;
        m |= bits << (3 * i);
    }
    e.mode = (m != 0).then_some(m);
    e.owner = f.uid().map(|u| u.to_string().into());
    e.group = f.gid().map(|u| u.to_string().into());
    e
}

struct Transfer<T: TlsStream> {
    s: Option<TransferStream<T>>,
}
impl<T: TlsStream> Read for Transfer<T> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.s.as_mut().unwrap().read(b)
    }
}
impl<T: TlsStream> Write for Transfer<T> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.s.as_mut().unwrap().write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.s.as_mut().unwrap().flush()
    }
}

impl Fs for Ftp {
    fn in_place(&self) -> bool {
        true
    }
    fn at_once(&self) -> usize {
        self.pool.most.load(Relaxed)
    }
    fn base(&self) -> String {
        self.u.base()
    }
    fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        let path = safe(path)?;
        let files: Vec<Listed> = self.with(|c| {
            if let Ok(l) = c.mlsd(Some(path)) {
                return Ok(l.iter().filter_map(|l| ListParser::parse_mlsd(l).ok()).collect());
            }
            // LIST arguments are parsed as options by some servers, so change into the folder instead.
            c.cwd(path)?;
            let l = c.list(None)?;
            Ok(l.iter().filter_map(|l| ListParser::parse_posix(l).or_else(|_| ListParser::parse_dos(l)).ok()).collect())
        })?;
        Ok(files.iter().filter(|f| !matches!(f.name(), "." | ".." | "") && !f.name().contains('/')).map(entry).collect())
    }
    fn stat(&self, path: &str) -> io::Result<Entry> {
        let Some(dir) = parent_of(path) else { return Ok(Entry::new("/", true)) };
        if let Some(e) = self.single(safe(path)?)? {
            return Ok(e);
        }
        let name = path.rsplit('/').next().unwrap();
        self.list(dir)?.into_iter().find(|e| e.name == name).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{path} does not exist")))
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let path = safe(path)?;
        let mut c = self.take()?;
        if offset > 0 {
            c.get().resume_transfer(offset as usize).map_err(err)?;
        }
        let s = c.get().retr_as_stream(path).map_err(err)?;
        Ok(Box::new(FtpRead(Transfer { s: Some(s) }, Some(c))))
    }
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        let p = safe(path)?;
        let mut c = self.take()?;
        let s = if append { c.get().append_with_stream(p) } else { c.get().put_with_stream(p) }.map_err(err)?;
        Ok(Box::new(FtpWrite(Transfer { s: Some(s) }, c)))
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        let p = safe(path)?;
        self.with(|c| c.mkdir(p))
    }
    fn remove(&self, path: &str, dir: bool) -> io::Result<()> {
        let p = safe(path)?;
        self.with(|c| if dir { c.rmdir(p) } else { c.rm(p) })
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let (a, b) = (safe(from)?, safe(to)?);
        self.with(|c| c.rename(a, b))
    }
    fn set_mode(&self, path: &str, mode: u32) -> io::Result<()> {
        let cmd = format!("CHMOD {mode:o} {}", safe(path)?);
        self.with(|c| c.site(cmd)).map(drop)
    }
    fn set_mtime(&self, path: &str, ms: i64) -> io::Result<()> {
        let cmd = format!("MFMT {} {}", crate::util::utc_compact(ms), safe(path)?);
        self.with(|c| c.custom_command(cmd, &[Status::File])).map(drop)
    }
}

// Only a transfer that went well gives its connection back.
/// Keeps the control connection open while its data is being read.
struct FtpRead<T: TlsStream>(Transfer<T>, Option<Conn>);
impl<T: TlsStream> Read for FtpRead<T> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.0.s.is_none() {
            return Ok(0);
        }
        let n = self.0.read(b)?;
        if n == 0
            && !b.is_empty()
            && let Some(s) = self.0.s.take()
        {
            // The final reply is the only sign of a transfer the server cut short.
            s.finish().map_err(err)?;
            self.1.take().into_iter().for_each(Conn::keep);
        }
        Ok(n)
    }
}
struct FtpWrite<T: TlsStream>(Transfer<T>, Conn);
impl<T: TlsStream> Write for FtpWrite<T> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl<T: TlsStream + Send> Sink for FtpWrite<T> {
    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.0.s.take().unwrap().finish().map_err(err)?;
        self.1.keep();
        Ok(())
    }
}
