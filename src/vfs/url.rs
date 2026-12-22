//! `scheme://user:password@host:port/path?key=value` – just what server locations need.
use std::io;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub user: String,
    pub password: String,
    pub host: String,
    pub port: Option<u16>,
    /// Empty when the URL has no path, which means "the server's initial folder".
    pub path: String,
    /// Back-end options, e.g. `key` (private key file) or `region`.
    pub opts: Vec<(String, String)>,
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
pub fn encode(s: &str, keep: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || keep.as_bytes().contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Url {
    pub fn parse(s: &str) -> io::Result<Url> {
        let bad = || io::Error::new(io::ErrorKind::InvalidInput, format!("Malformed URL: {s}"));
        let (scheme, rest) = s.split_once("://").ok_or_else(bad)?;
        let (auth, tail) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
        let (cred, hostport) = auth.rsplit_once('@').unwrap_or(("", auth));
        let (user, password) = cred.split_once(':').unwrap_or((cred, ""));
        let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
            let (h, p) = v6.split_once(']').ok_or_else(bad)?;
            (h, p.strip_prefix(':'))
        } else {
            match hostport.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (hostport, None),
            }
        };
        let port = match port {
            Some(p) if !p.is_empty() => Some(p.parse().map_err(|_| bad())?),
            _ => None,
        };
        if scheme.is_empty() {
            return Err(bad());
        }
        Ok(Url {
            scheme: scheme.to_lowercase(),
            user: decode(user),
            password: decode(password),
            host: decode(host),
            port,
            // Browsers and the Java app show paths unescaped, so only escapes that are valid are undone.
            path: decode(path),
            opts: query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (decode(k), decode(v)))
                .collect(),
        })
    }
    pub fn opt(&self, k: &str) -> Option<&str> {
        self.opts.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }
    /// Identity of the server: no password, no path.
    pub fn base(&self) -> String {
        let mut s = format!("{}://", self.scheme);
        if !self.user.is_empty() {
            s += &encode(&self.user, "");
            s.push('@');
        }
        if self.host.contains(':') {
            s += &format!("[{}]", self.host);
        } else {
            s += &encode(&self.host, "");
        }
        if let Some(p) = self.port {
            s += &format!(":{p}");
        }
        s
    }
    /// Complete, for handing to `resolve` right away. Never shown, logged or stored.
    pub fn with_secrets(&self) -> String {
        let mut s = self.to_public();
        if !self.password.is_empty() {
            let (head, rest) = (format!("{}://{}", self.scheme, encode(&self.user, "")), self.base().len());
            let host = &s[head.len()..rest];
            s = format!("{head}:{}{}{}", encode(&self.password, ""), if self.user.is_empty() { format!("@{host}") } else { host.into() }, &s[rest..]);
        }
        for (k, v) in self.opts.iter().filter(|(k, _)| SECRET_OPTS.contains(&k.as_str())) {
            if self.path.is_empty() && !s.contains('?') {
                s.push('/');
            }
            s += &format!("{}{k}={}", if s.contains('?') { '&' } else { '?' }, encode(v, ""));
        }
        s
    }
    /// Re-parsable form without the password.
    pub fn to_public(&self) -> String {
        let mut s = self.base() + &encode(&self.path, "/ ()[]+,;=@&$!'");
        for (i, (k, v)) in self.opts.iter().filter(|(k, _)| !SECRET_OPTS.contains(&k.as_str())).enumerate() {
            if self.path.is_empty() && i == 0 {
                s.push('/');
            }
            s += &format!("{}{}={}", if i == 0 { '?' } else { '&' }, encode(k, ""), encode(v, "/"));
        }
        s
    }
}
/// Options that must never be shown or stored outside the Keychain.
pub const SECRET_OPTS: [&str; 5] = ["passphrase", "refresh_token", "client_secret", "access_token", "credential"];

#[test]
fn url_roundtrip() {
    let u = Url::parse("sftp://jo%40x:p%3Aw@[::1]:2222/a b/c%20d?key=/k&passphrase=s").unwrap();
    assert_eq!((u.user.as_str(), u.password.as_str(), u.host.as_str(), u.port), ("jo@x", "p:w", "::1", Some(2222)));
    assert_eq!(u.path, "/a b/c d");
    assert_eq!(u.opt("key"), Some("/k"));
    assert!(!u.to_public().contains("p%3Aw") && !u.to_public().contains("passphrase"));
    let v = Url::parse(&u.to_public()).unwrap();
    assert_eq!((v.path.clone(), v.base()), (u.path.clone(), u.base()));
    let w = Url::parse(&u.with_secrets()).unwrap();
    assert_eq!((w.user, w.password, w.host, w.path, w.port), (u.user, u.password, u.host, u.path, u.port));
    assert_eq!(w.opts.len(), 2);
    let k = Url::parse("s3://:p@b/").unwrap();
    assert_eq!(Url::parse(&k.with_secrets()).unwrap().password, "p");
    assert!(Url::parse("nope").is_err());
}
