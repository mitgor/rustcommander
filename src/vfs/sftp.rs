use super::url::Url;
use super::*;
use russh::client::{self, KeyboardInteractiveAuthResponse as Kbd};
use russh::keys::{self, PrivateKeyWithHashAlg};
use russh_sftp::client::{Config, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub struct Sftp {
    u: Url,
    home: Option<String>,
    live: Mutex<Arc<Live>>,
}
struct Live {
    s: SftpSession,
    // Dropping the handle closes the SSH connection.
    ssh: client::Handle<Check>,
}

#[derive(Clone)]
struct Check {
    host: String,
    port: u16,
    problem: Arc<Mutex<Option<io::Error>>>,
}

fn known_hosts() -> PathBuf {
    crate::conf::dir().join("known_hosts")
}

/// Remembers a host key the user accepted. `key` is the OpenSSH text from `Need::HostKey`.
pub fn trust(host: &str, port: u16, key: &str) -> io::Result<()> {
    let k = keys::PublicKey::from_openssh(key).map_err(io::Error::other)?;
    keys::known_hosts::learn_known_hosts_path(host, port, &k, known_hosts()).map_err(io::Error::other)
}

impl client::Handler for Check {
    type Error = russh::Error;
    async fn check_server_key(&mut self, k: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let keys::PublicKeyOrCertificate::PublicKey { key, .. } = k else { return Ok(false) };
        let user_file = keys::known_hosts::check_known_hosts(&self.host, self.port, key);
        let own_file = keys::known_hosts::check_known_hosts_path(&self.host, self.port, key, known_hosts());
        if matches!(user_file, Ok(true)) || matches!(own_file, Ok(true)) {
            return Ok(true);
        }
        let changed = [&user_file, &own_file].iter().any(|r| matches!(r, Err(keys::Error::KeyChanged { .. })));
        *self.problem.lock().unwrap() = Some(if changed {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("The host key of {} has CHANGED. Someone may be intercepting the connection; not connecting.", self.host),
            )
        } else {
            Need::HostKey {
                host: self.host.clone(),
                port: self.port,
                fingerprint: key.fingerprint(keys::HashAlg::Sha256).to_string(),
                key: key.to_openssh().unwrap_or_default(),
            }
            .err()
        });
        Ok(false)
    }
}

fn err(e: russh_sftp::client::error::Error) -> io::Error {
    use russh_sftp::client::error::Error as E;
    use russh_sftp::protocol::StatusCode as S;
    let kind = match &e {
        E::Status(s) => match s.status_code {
            S::NoSuchFile => io::ErrorKind::NotFound,
            S::PermissionDenied => io::ErrorKind::PermissionDenied,
            S::OpUnsupported => io::ErrorKind::Unsupported,
            _ => io::ErrorKind::Other,
        },
        E::Timeout => io::ErrorKind::TimedOut,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, e.to_string())
}

fn entry(name: String, m: &FileAttributes, link: bool) -> Entry {
    let mut e = Entry::new(name, m.is_dir());
    e.link = link;
    e.size = if e.dir { None } else { m.size };
    e.mtime = m.mtime.map(|t| t as i64 * 1000);
    e.mode = m.permissions.map(|p| p & 0o7777);
    e.owner = m.user.clone().or_else(|| m.uid.map(|u| u.to_string())).map(Into::into);
    e.group = m.group.clone().or_else(|| m.gid.map(|u| u.to_string())).map(Into::into);
    e
}

impl Sftp {
    pub fn connect(u: &Url) -> io::Result<Sftp> {
        let (live, home) = Self::dial(u)?;
        Ok(Sftp { u: u.clone(), home, live: Mutex::new(Arc::new(live)) })
    }
    /// The session, a new one if the server or the network ended the last.
    fn live(&self) -> io::Result<Arc<Live>> {
        let mut l = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if l.ssh.is_closed() {
            *l = Arc::new(Self::dial(&self.u)?.0);
        }
        Ok(l.clone())
    }
    fn dial(u: &Url) -> io::Result<(Live, Option<String>)> {
        let port = u.port.unwrap_or(22);
        let user = if u.user.is_empty() { std::env::var("USER").unwrap_or_default() } else { u.user.clone() };
        let check = Check { host: u.host.clone(), port, problem: Default::default() };
        let problem = check.problem.clone();
        let cfg = client::Config { keepalive_interval: Some(Duration::from_secs(30)), nodelay: true, window_size: 8 << 20, ..Default::default() };
        // How much is on its way at once limits the speed over a long distance. More of it also waits longer
        // for its answer on a slow line, hence the time.
        let sftp = Config { max_concurrent_reads: 32, max_concurrent_writes: 64, request_timeout_secs: 60, ..Default::default() };
        rt().block_on(async {
            let conn = tokio::time::timeout(Duration::from_secs(20), client::connect(Arc::new(cfg), (u.host.as_str(), port), check)).await;
            let mut ssh = match conn {
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{} does not answer", u.host))),
                Ok(Err(e)) => return Err(problem.lock().unwrap().take().unwrap_or_else(|| io::Error::other(e.to_string()))),
                Ok(Ok(s)) => s,
            };
            if !login(&mut ssh, &user, u).await? {
                return Err(Need::Auth { url: u.to_public() }.err());
            }
            let ch = ssh.channel_open_session().await.map_err(io::Error::other)?;
            ch.request_subsystem(true, "sftp").await.map_err(io::Error::other)?;
            let s = SftpSession::new_with_config(ch.into_stream(), sftp).await.map_err(err)?;
            let home = s.canonicalize(".").await.ok().map(|h| h.to_string());
            Ok((Live { s, ssh }, home))
        })
    }
    pub fn home(&self) -> Option<String> {
        self.home.clone()
    }
}

/// Same order as ssh: explicit key, agent, default keys, then the password.
async fn login(ssh: &mut client::Handle<Check>, user: &str, u: &Url) -> io::Result<bool> {
    let e = |e: russh::Error| io::Error::other(e.to_string());
    let hash = ssh.best_supported_rsa_hash().await.map_err(e)?.flatten();
    if let Some(k) = u.opt("key") {
        let path = k.strip_prefix('~').map(|r| home_dir().display().to_string() + r).unwrap_or(k.into());
        let key = keys::load_secret_key(&path, u.opt("passphrase"))
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("Cannot use private key {path}: {e}")))?;
        if ssh.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await.map_err(e)?.success() {
            return Ok(true);
        }
    }
    // A typed password means "use this", so don't burn the server's attempt limit on keys first.
    if u.password.is_empty() {
        #[cfg(unix)]
        let agent = keys::agent::client::AgentClient::connect_env().await;
        #[cfg(windows)]
        let agent = keys::agent::client::AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await;
        if let Ok(mut agent) = agent {
            for id in agent.request_identities().await.unwrap_or_default() {
                let pk = id.public_key().into_owned();
                if ssh.authenticate_publickey_with(user, pk, hash, &mut agent).await.is_ok_and(|r| r.success()) {
                    return Ok(true);
                }
            }
        }
        for f in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            let Ok(key) = keys::load_secret_key(home_dir().join(".ssh").join(f), None) else { continue };
            if ssh.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await.map_err(e)?.success() {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    if ssh.authenticate_password(user, &u.password).await.map_err(e)?.success() {
        return Ok(true);
    }
    let mut r = ssh.authenticate_keyboard_interactive_start(user, None::<String>).await.map_err(e)?;
    for _ in 0..4 {
        match r {
            Kbd::Success => return Ok(true),
            Kbd::Failure { .. } => return Ok(false),
            Kbd::InfoRequest { ref prompts, .. } => {
                let a = prompts.iter().map(|_| u.password.clone()).collect();
                r = ssh.authenticate_keyboard_interactive_respond(a).await.map_err(e)?;
            }
        }
    }
    Ok(false)
}

struct RemoteFile(Option<russh_sftp::client::fs::File>);
impl Read for RemoteFile {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        rt().block_on(self.0.as_mut().unwrap().read(b))
    }
}
impl Write for RemoteFile {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        rt().block_on(self.0.as_mut().unwrap().write(b))
    }
    fn flush(&mut self) -> io::Result<()> {
        rt().block_on(self.0.as_mut().unwrap().flush())
    }
}
impl Sink for RemoteFile {
    fn finish(mut self: Box<Self>) -> io::Result<()> {
        let mut f = self.0.take().unwrap();
        rt().block_on(async {
            f.flush().await?;
            f.close().await
        })
    }
}
impl Drop for RemoteFile {
    fn drop(&mut self) {
        // The file closes itself through the runtime, so one has to be entered here.
        let _g = rt().enter();
        self.0.take();
    }
}

impl Fs for Sftp {
    fn at_once(&self) -> usize {
        WORKERS
    }
    fn in_place(&self) -> bool {
        true
    }
    fn real_path(&self, path: &str) -> Option<String> {
        rt().block_on(self.live().ok()?.s.canonicalize(path)).ok().map(|s| s.to_string())
    }
    fn base(&self) -> String {
        self.u.base()
    }
    fn list(&self, path: &str) -> io::Result<Vec<Entry>> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(async {
            let mut v = vec![];
            for f in s.read_dir(path).await.map_err(err)? {
                let name = f.file_name().to_string();
                if name == "." || name == ".." {
                    continue;
                }
                let m = f.metadata();
                if m.is_symlink() {
                    let t = s.metadata(join(path, &name)).await.unwrap_or(m);
                    v.push(entry(name, &t, true));
                } else {
                    v.push(entry(name, &m, false));
                }
            }
            Ok(v)
        })
    }
    fn stat(&self, path: &str) -> io::Result<Entry> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(async {
            let l = s.symlink_metadata(path).await.map_err(err)?;
            let link = l.is_symlink();
            let m = if link { s.metadata(path).await.unwrap_or(l) } else { l };
            Ok(entry(path.rsplit('/').next().unwrap_or("").into(), &m, link))
        })
    }
    fn read(&self, path: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(async {
            let mut f = s.open(path).await.map_err(err)?;
            if offset > 0 {
                f.seek(io::SeekFrom::Start(offset)).await?;
            }
            Ok(Box::new(RemoteFile(Some(f))) as Box<dyn Read + Send>)
        })
    }
    fn write(&self, path: &str, append: bool) -> io::Result<Box<dyn Sink>> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(async {
            let mut flags = OpenFlags::WRITE | OpenFlags::CREATE;
            if !append {
                flags |= OpenFlags::TRUNCATE;
            }
            let mut f = s.open_with_flags(path, flags).await.map_err(err)?;
            if append {
                f.seek(io::SeekFrom::End(0)).await?;
            }
            Ok(Box::new(RemoteFile(Some(f))) as Box<dyn Sink>)
        })
    }
    fn mkdir(&self, path: &str) -> io::Result<()> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(s.create_dir(path)).map_err(err)
    }
    fn remove(&self, path: &str, dir: bool) -> io::Result<()> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(async {
            let real_dir = dir && !s.symlink_metadata(path).await.is_ok_and(|m| m.is_symlink());
            if real_dir { s.remove_dir(path).await } else { s.remove_file(path).await }
        })
        .map_err(err)
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(async {
            // Plain SFTP rename refuses to overwrite; OpenSSH's extension behaves like rename(2).
            if s.posix_rename(from, to).await.map_err(err)? { Ok(()) } else { s.rename(from, to).await.map_err(err) }
        })
    }
    fn set_mtime(&self, path: &str, ms: i64) -> io::Result<()> {
        let s = self.live()?;
        let s = &s.s;
        let t = (ms / 1000).clamp(0, u32::MAX as i64) as u32;
        let a = FileAttributes { atime: Some(t), mtime: Some(t), ..FileAttributes::empty() };
        rt().block_on(s.set_metadata(path, a)).map_err(err)
    }
    fn set_mode(&self, path: &str, mode: u32) -> io::Result<()> {
        let s = self.live()?;
        let s = &s.s;
        let a = FileAttributes { permissions: Some(mode), ..FileAttributes::empty() };
        rt().block_on(s.set_metadata(path, a)).map_err(err)
    }
    fn read_link(&self, path: &str) -> io::Result<String> {
        let s = self.live()?;
        let s = &s.s;
        rt().block_on(s.read_link(path)).map(|s| s.to_string()).map_err(err)
    }
    fn symlink(&self, target: &str, path: &str) -> io::Result<()> {
        let s = self.live()?;
        let s = &s.s;
        // OpenSSH takes the arguments in the reverse of the RFC order.
        rt().block_on(s.symlink(target, path)).map_err(err)
    }
    fn space(&self, path: &str) -> Option<(u64, u64)> {
        let s = self.live().ok()?;
        let s = &s.s;
        let i = rt().block_on(s.fs_info(path)).ok()??;
        Some((i.blocks_avail * i.fragment_size, i.blocks * i.fragment_size))
    }
}
