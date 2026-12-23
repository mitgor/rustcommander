//! Two panels in a terminal: the front end on Linux, Windows and the BSDs, and `--tui` on macOS. Shortcuts,
//! dictionaries and settings are those of the Mac app; everything that touches files is in `jobs` and `vfs`.
use crate::actions::{Action, Keymap, normalize};
use crate::conf::Prefs;
use crate::i18n::{self, fmt, tr};
use crate::jobs::{self, Answer, Conflict, Ctl, Item, Job, JobUi, OnError, OnExists};
use crate::sort::{self, Column, Sort};
use crate::vfs::{self, Entry, Loc, Need, archive::Kind, url::Url};
use crate::util;
use ratatui::backend::Backend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(100);
/// How much of a file the viewer reads.
const VIEW: u64 = 4 << 20;
const HELP: &str = "\
Tab  other panel          Enter  open folder or archive
Backspace  parent folder  Space, Insert  mark
Type a name to jump to it

F2  rename                F3  view, size of a folder
F4  edit ($VISUAL, $EDITOR)
F5  copy                  F6  move
F7  new folder            F8  to the trash
Shift+F8  delete for good Alt+F5  pack
F9  refresh               F10  quit

Ctrl+G  go to a path or server, such as sftp://user@host/
Ctrl+A / Ctrl+D  mark all / none
Ctrl+E  same folder on both sides   Ctrl+U  swap
Alt+Shift+H  hidden files
Ctrl+F4 F5 F6  sort by name, size, date

Alt+1 to Alt+0 stand in for F1 to F10.";

struct Panel {
    loc: Loc,
    rows: Vec<Entry>,
    marks: HashSet<String>,
    at: usize,
    top: usize,
    sort: Sort,
}
impl Panel {
    /// Row 0 is "..", except where there is nothing above.
    fn up(&self) -> usize {
        self.loc.parent().is_some() as usize
    }
    fn len(&self) -> usize {
        self.rows.len() + self.up()
    }
    fn entry(&self, row: usize) -> Option<&Entry> {
        self.rows.get(row.checked_sub(self.up())?)
    }
    fn select(&mut self, name: &str) {
        self.at = self.rows.iter().position(|e| e.name == name).map_or(self.at.min(self.len().saturating_sub(1)), |i| i + self.up());
    }
    fn step(&mut self, by: isize) {
        self.at = self.at.saturating_add_signed(by).min(self.len().saturating_sub(1));
    }
    fn arrange(&mut self, p: &Prefs) {
        self.rows.retain(|e| p.show_hidden || !e.hidden);
        crate::sizes::fill(&self.loc, &mut self.rows);
        self.rows.sort_by(|a, b| sort::compare(a, b, self.sort, p.folders_first, p.natural_sort));
        let there: HashSet<&str> = self.rows.iter().map(|e| e.name.as_str()).collect();
        self.marks.retain(|m| there.contains(m.as_str()));
    }
    /// The marked files, or the one under the cursor.
    fn selected(&self) -> Vec<Item> {
        let item = |e: &Entry| (self.loc.join(&e.name), e.clone());
        if self.marks.is_empty() { self.entry(self.at).map(item).into_iter().collect() } else { self.rows.iter().filter(|e| self.marks.contains(&e.name)).map(item).collect() }
    }
}

/// What is drawn over the panels.
#[derive(Default)]
struct Popup {
    title: String,
    text: String,
    /// Text field: what it shows, and the cursor's column in it.
    input: Option<(String, usize)>,
    choices: Vec<String>,
    pick: usize,
}

/// Questions a job has, answered by the thread that owns the terminal.
enum Ask {
    Collision(Conflict, (Loc, Entry), (Loc, Option<Entry>), mpsc::Sender<Answer>),
    Error(String, mpsc::Sender<OnError>),
    Password(String, mpsc::Sender<Option<String>>),
}
struct Ui(mpsc::Sender<Ask>);
impl Ui {
    fn ask<T>(&self, f: impl FnOnce(mpsc::Sender<T>) -> Ask) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        self.0.send(f(tx)).ok()?;
        rx.recv().ok()
    }
}
impl JobUi for Ui {
    fn collision(&self, kind: Conflict, src: (&Loc, &Entry), dst: (&Loc, Option<&Entry>)) -> Answer {
        self.ask(|tx| Ask::Collision(kind, (src.0.clone(), src.1.clone()), (dst.0.clone(), dst.1.cloned()), tx)).unwrap_or(Answer::Cancel)
    }
    fn error(&self, message: &str, e: &io::Error) -> OnError {
        self.ask(|tx| Ask::Error(format!("{message}\n\n{e}"), tx)).unwrap_or(OnError::Cancel)
    }
    fn password(&self, archive: &str) -> Option<String> {
        self.ask(|tx| Ask::Password(archive.into(), tx)).flatten()
    }
}

type Keys = Box<dyn FnMut(Duration) -> io::Result<Option<KeyEvent>>>;
struct Tui<B: Backend> {
    term: Terminal<B>,
    keys: Keys,
    panels: [Panel; 2],
    active: usize,
    prefs: Prefs,
    keymap: Keymap,
    note: String,
    quick: (String, Instant),
    quit: bool,
}

/// Starts in the folders named on the command line, else here and at home.
pub fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--tui").collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("rustcommander [left folder] [right folder]\n\n{HELP}");
        return Ok(());
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("rustcommander {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let prefs = Prefs::load();
    let env = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    i18n::init(if prefs.language.is_empty() { &env } else { &prefs.language });
    let here = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| vfs::home());
    // Relative ones as well.
    let full = |a: &String| if a.contains("://") { a.clone() } else { Path::new(&here).join(a).to_string_lossy().into_owned() };
    let start = [args.first().map(full).unwrap_or_else(|| here.clone()), args.get(1).map(full).unwrap_or_else(vfs::home)];
    let term = ratatui::try_init()?;
    let keys: Keys = Box::new(|wait| {
        if !event::poll(wait)? {
            return Ok(None);
        }
        // Windows reports the release of a key as well.
        Ok(match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => Some(k),
            _ => None,
        })
    });
    let r = Tui::new(term, keys, prefs).main(start);
    ratatui::restore();
    vfs::cleanup_temp();
    r
}

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}
/// A key as the keymap spells it.
fn key_name(k: &KeyEvent) -> String {
    let (mut m, mut name) = (k.modifiers, String::new());
    match k.code {
        // For keyboards and terminals without function keys.
        KeyCode::Char(c @ '0'..='9') if m == KeyModifiers::ALT => {
            m = KeyModifiers::NONE;
            name = format!("F{}", if c == '0' { 10 } else { c as u8 - b'0' });
        }
        KeyCode::Char(' ') => name.push_str("SPACE"),
        KeyCode::Char(c) => {
            if c.is_uppercase() {
                m |= KeyModifiers::SHIFT;
            }
            name.extend(c.to_uppercase());
        }
        KeyCode::F(n) => name = format!("F{n}"),
        KeyCode::Esc => name.push_str("ESCAPE"),
        KeyCode::BackTab => name.push_str("TAB"),
        c => name = format!("{c:?}").to_uppercase(),
    }
    let mods = [(KeyModifiers::CONTROL, "CTRL+"), (KeyModifiers::ALT, "ALT+"), (KeyModifiers::SHIFT, "SHIFT+")];
    normalize(&(mods.iter().filter(|x| m.contains(x.0)).map(|x| x.1).collect::<String>() + &name))
}
fn as_folder(l: &Loc) -> String {
    let d = l.display();
    if d.ends_with('/') { d } else { d + "/" }
}
fn bad_name(n: &str) -> bool {
    n.is_empty() || n == "." || n == ".." || n.contains('/')
}
fn hex(b: &[u8]) -> Vec<String> {
    b.chunks(16).enumerate().map(|(i, c)| {
        let h: String = c.iter().map(|b| format!("{b:02x} ")).collect();
        let t: String = c.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
        format!("{:08x}  {h:48}  {t}", i * 16)
    }).collect()
}
/// Cut in the middle, where names differ least.
fn shorten(s: &str, width: usize) -> String {
    let w = |s: &str| Line::from(s).width();
    if w(s) <= width {
        return s.into();
    }
    let (mut head, mut tail) = (String::new(), String::new());
    let (mut a, mut b) = (s.chars(), s.chars().rev());
    loop {
        for front in [true, false] {
            let Some(c) = (if front { a.next() } else { b.next() }) else { return s.into() };
            if w(&head) + w(&tail) + w(&c.to_string()) + 1 > width {
                return head + "…" + &tail;
            }
            if front { head.push(c) } else { tail.insert(0, c) }
        }
    }
}

impl<B: Backend> Tui<B> {
    fn new(term: Terminal<B>, keys: Keys, prefs: Prefs) -> Self {
        let panel = |s: Sort| Panel { loc: Loc::local("/"), rows: vec![], marks: Default::default(), at: 0, top: 0, sort: s };
        Tui {
            panels: [panel(prefs.left.sort), panel(prefs.right.sort)], active: 0, keymap: Keymap::new(&prefs.keys), prefs, term, keys,
            note: String::new(), quick: (String::new(), Instant::now()), quit: false,
        }
    }
    fn main(&mut self, start: [String; 2]) -> io::Result<()> {
        for (i, s) in start.into_iter().enumerate() {
            if !self.go(i, None, s)? {
                self.go(i, None, vfs::home())?;
            }
        }
        while !self.quit {
            self.draw(None)?;
            // Now and then, for a terminal that changes its size.
            if let Some(k) = (self.keys)(Duration::from_secs(1))? {
                self.note.clear();
                self.press(k)?;
            }
        }
        Ok(())
    }

    // ---- drawing
    fn draw(&mut self, popup: Option<&Popup>) -> io::Result<()> {
        let (panels, active, prefs, note, quick) = (&mut self.panels, self.active, &self.prefs, &self.note, &self.quick.0);
        self.term.draw(|f| {
            let [main, status, bar] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1), Constraint::Length(1)]).areas(f.area());
            let halves: [Rect; 2] = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(main);
            for (i, p) in panels.iter_mut().enumerate() {
                draw_panel(f, halves[i], p, i == active, prefs);
            }
            let p = &panels[active];
            let text = if !note.is_empty() {
                note.clone()
            } else if !quick.is_empty() {
                format!("> {quick}")
            } else {
                let free = p.loc.fs.space(&p.loc.path).map(|s| "  ".to_string() + &fmt("status_bar.volume_free", &[&util::size_short(s.0)])).unwrap_or_default();
                fmt("status_bar.selected_files", &[&p.marks.len().to_string(), &p.rows.len().to_string()]) + &free
            };
            f.render_widget(Paragraph::new(text), status);
            use Action::*;
            let mut spans = vec![];
            for (k, a) in [("1", None), ("2", Some(Rename)), ("3", Some(View)), ("4", Some(Edit)), ("5", Some(Copy)), ("6", Some(Move)), ("7", Some(Mkdir)), ("8", Some(Delete)), ("9", Some(Refresh)), ("10", Some(Quit))] {
                let t = a.map_or("Help".into(), |a| a.label());
                spans.extend([Span::styled(format!("F{k}"), Style::new().add_modifier(Modifier::BOLD)), Span::raw(format!(" {}  ", t.trim_end_matches("...")))]);
            }
            f.render_widget(Line::from(spans), bar);
            if let Some(p) = popup {
                draw_popup(f, p);
            }
        }).map(drop).map_err(err)
    }

    // ---- questions
    fn choose(&mut self, title: &str, text: &str, choices: &[&str]) -> io::Result<Option<usize>> {
        let mut p = Popup { title: title.into(), text: text.into(), choices: choices.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        loop {
            self.draw(Some(&p))?;
            let Some(k) = (self.keys)(TICK * 10)? else { continue };
            match k.code {
                KeyCode::Esc => return Ok(None),
                KeyCode::Enter => return Ok(Some(p.pick)),
                KeyCode::Up | KeyCode::Left | KeyCode::BackTab => p.pick = p.pick.checked_sub(1).unwrap_or(choices.len() - 1),
                KeyCode::Down | KeyCode::Right | KeyCode::Tab => p.pick = (p.pick + 1) % choices.len(),
                KeyCode::Char(c) => {
                    if let Some(i) = c.to_digit(10).and_then(|d| (d as usize).checked_sub(1)).filter(|i| *i < choices.len()) {
                        return Ok(Some(i));
                    }
                }
                _ => {}
            }
        }
    }
    fn tell(&mut self, title: &str, text: &str) -> io::Result<()> {
        self.choose(title, text, &[&tr("ok")]).map(drop)
    }
    fn input(&mut self, title: &str, text: &str, start: &str, secret: bool) -> io::Result<Option<String>> {
        let mut s: Vec<char> = start.chars().collect();
        let mut at = s.len();
        loop {
            let shown = |c: &[char]| if secret { "*".repeat(c.len()) } else { c.iter().collect::<String>() };
            let input = Some((shown(&s), Line::from(shown(&s[..at])).width()));
            self.draw(Some(&Popup { title: title.into(), text: text.into(), input, ..Default::default() }))?;
            let Some(k) = (self.keys)(TICK * 10)? else { continue };
            // AltGr arrives as both together.
            let command = k.modifiers.contains(KeyModifiers::CONTROL) != k.modifiers.contains(KeyModifiers::ALT);
            match k.code {
                KeyCode::Esc => return Ok(None),
                KeyCode::Enter => return Ok(Some(s.into_iter().collect())),
                KeyCode::Left => at = at.saturating_sub(1),
                KeyCode::Right => at = (at + 1).min(s.len()),
                KeyCode::Home => at = 0,
                KeyCode::End => at = s.len(),
                KeyCode::Backspace if at > 0 => {
                    at -= 1;
                    s.remove(at);
                }
                KeyCode::Delete if at < s.len() => drop(s.remove(at)),
                KeyCode::Char('u') if command => {
                    s.clear();
                    at = 0;
                }
                KeyCode::Char(c) if !command => {
                    s.insert(at, c);
                    at += 1;
                }
                _ => {}
            }
        }
    }
    /// Supplies what an operation was missing. `Some(url)`: try again, with this URL if it is not empty.
    fn satisfy(&mut self, n: &Need) -> io::Result<Option<String>> {
        match n {
            Need::HostKey { host, port, fingerprint, key } => {
                let text = format!("The authenticity of this server can't be established.\n\n{host}:{port}\n{fingerprint}\n\nIf you did not expect this, check the fingerprint with the server's administrator.");
                if self.choose(host, &text, &[&tr("cancel"), &tr("server_connect_dialog.connect")])? != Some(1) {
                    return Ok(None);
                }
                vfs::sftp::trust(host, *port, key)?;
                Ok(Some(String::new()))
            }
            Need::Auth { url } => {
                let mut u = Url::parse(url)?;
                let Some(user) = self.input(&u.base(), &tr("login"), &u.user, false)? else { return Ok(None) };
                let Some(password) = self.input(&u.base(), &tr("password"), "", true)? else { return Ok(None) };
                (u.user, u.password) = (user, password);
                Ok(Some(u.with_secrets()))
            }
            Need::Password { archive } => {
                let Some(p) = self.input(&tr("password"), archive, "", true)? else { return Ok(None) };
                vfs::archive::set_password(archive, &p);
                Ok(Some(String::new()))
            }
        }
    }
    /// Runs `f` on another thread, so that a slow server can be given up with Escape. It gets the URL to use
    /// from now on, if the user had to sign in. Errors are shown; `None` = it did not work.
    fn fetch<T: Send + 'static>(&mut self, what: &str, start: String, f: impl Fn(&str) -> io::Result<T> + Send + Sync + 'static) -> io::Result<Option<T>> {
        let (f, mut text) = (Arc::new(f), start);
        loop {
            let (tx, rx) = mpsc::channel();
            let (g, t) = (f.clone(), text.clone());
            std::thread::spawn(move || tx.send(g(&t)));
            let r = match rx.recv_timeout(TICK) {
                Ok(r) => r,
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(err("Internal error")),
                Err(_) => loop {
                    self.draw(Some(&Popup { title: what.into(), text: "…  (Esc)".into(), ..Default::default() }))?;
                    if (self.keys)(TICK)?.is_some_and(|k| k.code == KeyCode::Esc) {
                        return Ok(None);
                    }
                    match rx.try_recv() {
                        Ok(r) => break r,
                        Err(mpsc::TryRecvError::Disconnected) => break Err(err("Internal error")),
                        Err(_) => {}
                    }
                },
            };
            let e = match r {
                Ok(v) => return Ok(Some(v)),
                Err(e) => e,
            };
            let Some(n) = Need::of(&e) else {
                self.tell(&tr("error"), &e.to_string())?;
                return Ok(None);
            };
            match self.satisfy(n) {
                Ok(Some(u)) if u.is_empty() => {}
                Ok(Some(u)) => text = u,
                Ok(None) => return Ok(None),
                Err(e) => {
                    self.tell(&tr("error"), &e.to_string())?;
                    return Ok(None);
                }
            }
        }
    }

    // ---- folders
    /// Shows `loc`, or what `text` means if it is not empty. A file is shown in its folder. True if it worked.
    fn go(&mut self, i: usize, loc: Option<Loc>, text: String) -> io::Result<bool> {
        let title = loc.as_ref().map_or(text.split('?').next().unwrap_or("").into(), |l| l.display());
        let r = self.fetch(&title, text, move |t| {
            let mut l = match &loc {
                Some(l) if t.is_empty() => l.clone(),
                _ => vfs::resolve(t)?,
            };
            let mut select = None;
            if l.path != "/" {
                let e = l.stat()?;
                if e.is_archive() {
                    l = l.open_archive()?;
                } else if !e.dir {
                    select = Some(l.name());
                    l = l.parent().ok_or(io::ErrorKind::NotFound)?;
                }
            }
            let rows = l.list()?;
            Ok((l, rows, select))
        })?;
        let Some((l, rows, select)) = r else { return Ok(false) };
        let p = &mut self.panels[i];
        // Coming out of a folder or an archive, stay on it.
        let from = select.or_else(|| (p.loc.parent().as_ref() == Some(&l)).then(|| p.loc.name()));
        if p.loc != l {
            (p.at, p.top) = (0, 0);
            p.marks.clear();
        }
        let same = p.loc == l && from.is_none();
        let old = p.entry(p.at).map(|e| e.name.clone()).filter(|_| same);
        (p.loc, p.rows) = (l, rows);
        p.arrange(&self.prefs);
        if let Some(n) = from.or(old) {
            p.select(&n);
        }
        p.step(0);
        self.quick.0.clear();
        Ok(true)
    }
    /// Reads both folders again. One that is gone gives way to the nearest that is left.
    fn refresh(&mut self) -> io::Result<()> {
        for i in [0, 1] {
            let mut l = self.panels[i].loc.clone();
            while !l.fs.base().contains("://") && matches!(l.lookup(), Ok(None)) {
                let Some(p) = l.parent() else { break };
                l = p;
            }
            self.go(i, Some(l), String::new())?;
        }
        Ok(())
    }
    fn cursor(&self) -> &Panel {
        &self.panels[self.active]
    }
    fn open(&mut self) -> io::Result<()> {
        let p = self.cursor();
        match p.entry(p.at) {
            None => match p.loc.parent() {
                Some(l) => self.go(self.active, Some(l), String::new()).map(drop),
                None => Ok(()),
            },
            Some(e) if e.dir || e.is_archive() => {
                let l = p.loc.join(&e.name);
                self.go(self.active, Some(l), String::new()).map(drop)
            }
            Some(_) => self.view(),
        }
    }

    // ---- jobs
    /// Runs `work` with its progress and questions on screen, then shows what changed.
    fn job(&mut self, title: &str, work: impl FnOnce(&mut Job) -> io::Result<()> + Send + 'static) -> io::Result<()> {
        let ctl = Arc::new(Ctl::default());
        let ((ask, asked), (tx, done)) = (mpsc::channel(), mpsc::channel());
        let c = ctl.clone();
        std::thread::spawn(move || tx.send(work(&mut Job::new(&c, &Ui(ask)))));
        let r = loop {
            match done.recv_timeout(TICK) {
                Ok(r) => break r,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(err("Internal error")),
                Err(_) => {}
            }
            while let Ok(q) = asked.try_recv() {
                self.answer(title, q)?;
            }
            let g = |a: &std::sync::atomic::AtomicU64| a.load(Relaxed);
            let (done, total) = (g(&ctl.bytes_done), g(&ctl.bytes_total));
            let share = if total > 0 { format!("   {} %", done.min(total) * 100 / total) } else { String::new() };
            let count = if g(&ctl.files_total) > 0 { format!("{} / {}", g(&ctl.files_done), g(&ctl.files_total)) } else { g(&ctl.files_done).to_string() };
            let paused = if ctl.paused.load(Relaxed) { format!("   {}", tr("pause")) } else { String::new() };
            let text = format!("{}\n\n{count}   {}{share}{paused}\n\nEsc {}   P {}   S {}", ctl.current.lock().unwrap(), util::size_short(done), tr("stop"), tr("pause"), tr("skip"));
            self.draw(Some(&Popup { title: title.into(), text, ..Default::default() }))?;
            match (self.keys)(Duration::ZERO)?.map(|k| k.code) {
                Some(KeyCode::Esc) => ctl.cancel.store(true, Relaxed),
                Some(KeyCode::Char('p' | 'P')) => drop(ctl.paused.fetch_xor(true, Relaxed)),
                Some(KeyCode::Char('s' | 'S')) => ctl.skip_file.store(true, Relaxed),
                _ => {}
            }
        };
        if r.is_ok() && !ctl.cancelled() {
            self.panels[self.active].marks.clear();
        }
        if let Err(e) = r {
            self.tell(title, &e.to_string())?;
        }
        self.refresh()
    }
    fn answer(&mut self, title: &str, q: Ask) -> io::Result<()> {
        match q {
            Ask::Error(text, tx) => {
                let r = self.choose(title, &text, &[&tr("retry"), &tr("skip"), &tr("skip_all"), &tr("cancel")])?;
                let _ = tx.send(match r {
                    Some(0) => OnError::Retry,
                    Some(1) => OnError::Skip,
                    Some(2) => OnError::SkipAll,
                    _ => OnError::Cancel,
                });
            }
            Ask::Password(archive, tx) => {
                let p = self.input(&tr("password"), &archive, "", true)?;
                let _ = tx.send(p);
            }
            Ask::Collision(kind, src, dst, tx) => {
                let title = tr(match kind {
                    Conflict::SameFile => "same_source_destination",
                    Conflict::IntoItself => "source_parent_of_destination",
                    Conflict::Exists => "file_exists_in_destination",
                });
                // First, and so what Enter does: the answer that destroys nothing.
                let mut how = vec![("skip", OnExists::Skip, false)];
                if kind != Conflict::IntoItself {
                    how.push(("rename", OnExists::Rename, false));
                }
                if kind == Conflict::Exists {
                    how.extend([("overwrite", OnExists::Overwrite, false), ("overwrite_if_older", OnExists::OverwriteIfOlder, false)]);
                    if dst.1.as_ref().and_then(|d| d.size).zip(src.1.size).is_some_and(|(d, s)| d < s) {
                        how.push(("resume", OnExists::Resume, false));
                    }
                    how.extend([("skip_all", OnExists::Skip, true), ("overwrite_all", OnExists::Overwrite, true)]);
                }
                let about = |l: &Loc, e: &Entry| {
                    let date = e.mtime.map(|m| util::format_date(m, "%Y-%m-%d %H:%M:%S")).unwrap_or_default();
                    format!("{}\n  {}  {date}", l.display(), e.size.map(util::thousands).unwrap_or_default())
                };
                let text = format!("{}\n{}", about(&src.0, &src.1), dst.1.as_ref().map(|d| about(&dst.0, d)).unwrap_or_default());
                let names: Vec<String> = how.iter().map(|h| i18n::try_tr(h.0).unwrap_or_else(|| format!("{} (*)", tr("overwrite")))).collect();
                let names: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                let a = loop {
                    match self.choose(&title, &text, &names)?.map(|i| how[i]) {
                        None => break Answer::Cancel,
                        Some((_, OnExists::Rename, _)) => match self.input(&tr("rename"), &tr("rename_dialog.new_name"), &dst.0.name(), false)? {
                            Some(n) if !bad_name(&n) => break Answer::RenameTo(n),
                            _ => continue,
                        },
                        Some((_, how, all)) => break Answer::Do { how, all },
                    }
                };
                let _ = tx.send(a);
            }
        }
        Ok(())
    }
    fn transfer(&mut self, mv: bool) -> io::Result<()> {
        let (items, base) = (self.cursor().selected(), self.cursor().loc.clone());
        if items.is_empty() {
            return Ok(());
        }
        let (label, prompt) = if mv { (Action::Move, "move_dialog.move_description") } else { (Action::Copy, "copy_dialog.destination") };
        let names = if let [i] = &items[..] { i.1.name.clone() } else { fmt("nb_files", &[&items.len().to_string()]) };
        let to = as_folder(&self.panels[1 - self.active].loc);
        let Some(to) = self.input(&label.label(), &format!("{names}\n{}", tr(prompt)), &to, false)? else { return Ok(()) };
        let (one, b) = (items.len() == 1, base);
        // On its own, because a server typed in may still want a password.
        let Some((dir, name)) = self.fetch(&to.clone(), to, move |t| jobs::destination(t, &b, one))? else { return Ok(()) };
        self.job(&tr(if mv { "move_dialog.moving" } else { "copy_dialog.copying" }), move |j| {
            j.transfer(&items, &dir, name.as_deref(), mv);
            Ok(())
        })
    }
    fn delete(&mut self, trash: bool) -> io::Result<()> {
        let items = self.cursor().selected();
        if items.is_empty() {
            return Ok(());
        }
        let trash = trash && items.iter().all(|i| i.0.local_path().is_some());
        let names: Vec<&str> = items.iter().map(|i| i.1.name.as_str()).take(8).collect();
        let more = if items.len() > 8 { format!("\n… ({})", items.len()) } else { String::new() };
        let what = if trash {
            tr("delete_dialog.move_to_trash.confirmation_details")
        } else {
            format!("{}\n{}", tr("delete_dialog.permanently_delete.confirmation"), tr("this_operation_cannot_be_undone"))
        };
        if self.choose(&tr("delete"), &format!("{}{more}\n\n{what}", names.join("\n")), &[&tr("cancel"), &tr("delete")])? != Some(1) {
            return Ok(());
        }
        self.job(&tr("delete_dialog.deleting"), move |j| {
            j.delete(&items, trash);
            Ok(())
        })
    }
    fn rename(&mut self) -> io::Result<()> {
        let p = self.cursor();
        let (l, Some(e)) = (p.loc.clone(), p.entry(p.at).cloned()) else { return Ok(()) };
        let Some(n) = self.input(&tr("rename"), &tr("rename_dialog.new_name"), &e.name, false)?.filter(|n| *n != e.name) else { return Ok(()) };
        if bad_name(&n) {
            return self.tell(&tr("rename"), &fmt("invalid_path", &[&n]));
        }
        let to = n.clone();
        self.job(&tr("rename"), move |j| {
            j.transfer(&[(l.join(&e.name), e)], &l, Some(&to), true);
            Ok(())
        })?;
        self.panels[self.active].select(&n);
        Ok(())
    }
    fn mkdir(&mut self) -> io::Result<()> {
        let Some(n) = self.input(&tr("mkdir_dialog.title"), &tr("mkdir_dialog.description"), "", false)?.filter(|n| !n.is_empty()) else { return Ok(()) };
        let (l, name) = (self.cursor().loc.clone(), n.clone());
        self.job(&tr("mkdir_dialog.title"), move |_| jobs::create(&l, &name, true))?;
        self.panels[self.active].select(n.trim_matches('/').split('/').next().unwrap_or(""));
        Ok(())
    }
    fn pack(&mut self) -> io::Result<()> {
        let (items, base) = (self.cursor().selected(), self.cursor().loc.clone());
        let Some(first) = items.first() else { return Ok(()) };
        let name = if items.len() == 1 { first.1.name.clone() } else { base.name().replace(['/', ':'], "") };
        let to = format!("{}{name}.zip", as_folder(&self.panels[1 - self.active].loc));
        let (title, text) = (tr("pack"), format!("{}\n.zip .7z .tar .tar.gz .tar.bz2 .tar.xz", tr("pack_dialog_description")));
        let Some(to) = self.input(&title, &text, &to, false)? else { return Ok(()) };
        let Some(Kind::Rw(format)) = Kind::of(&to) else { return self.tell(&title, &format!("{}: ?", tr("pack_dialog.archive_format"))) };
        let there = self.fetch(&to.clone(), to, move |t| {
            let (dir, name) = jobs::destination(t, &base, true)?;
            let l = dir.join(&name.ok_or(io::ErrorKind::IsADirectory)?);
            Ok((l.lookup()?.is_some(), l))
        })?;
        let Some((exists, dst)) = there else { return Ok(()) };
        if exists && self.choose(&tr("file_exists_in_destination"), &dst.display(), &[&tr("cancel"), &tr("overwrite")])? != Some(1) {
            return Ok(());
        }
        self.job(&tr("pack_dialog.packing"), move |j| {
            j.pack(&items, &dst, format);
            Ok(())
        })
    }

    // ---- one file
    fn view(&mut self) -> io::Result<()> {
        let p = self.cursor();
        let Some(e) = p.entry(p.at) else { return Ok(()) };
        let (name, l) = (e.name.clone(), p.loc.join(&e.name));
        if e.dir {
            let e = e.clone();
            if self.fetch(&name, String::new(), move |_| Ok(crate::sizes::count(&l, &e)))?.is_none() {
                crate::sizes::stop();
            }
            for p in &mut self.panels {
                let at = p.entry(p.at).map(|e| e.name.clone());
                p.arrange(&self.prefs);
                if let Some(n) = at {
                    p.select(&n);
                }
            }
            return Ok(());
        }
        let Some(b) = self.fetch(&name, String::new(), move |_| {
            let mut b = vec![];
            l.fs.read(&l.path, 0)?.take(VIEW + 1).read_to_end(&mut b)?;
            Ok(b)
        })? else { return Ok(()) };
        let cut = b.len() as u64 > VIEW;
        let b = &b[..b.len().min(VIEW as usize)];
        let mut lines: Vec<String> = if util::looks_binary(b) { hex(b) } else { util::decode_text(b).0.lines().map(|l| l.replace('\t', "    ")).collect() };
        if cut {
            lines.push(format!("… ({})", util::size_short(VIEW)));
        }
        let (mut top, mut left) = (0usize, 0u16);
        loop {
            let mut page = 1;
            self.term.draw(|f| {
                let block = Block::bordered().title(format!(" {name} ")).title_bottom(format!(" {} / {} ", (top + 1).min(lines.len()), lines.len()));
                let area = block.inner(f.area());
                page = area.height.max(1) as usize;
                let text: Vec<Line> = lines.iter().skip(top).take(page).map(|l| Line::raw(l.as_str())).collect();
                f.render_widget(Paragraph::new(text).scroll((0, left)).block(block), f.area());
            }).map_err(err)?;
            let last = lines.len().saturating_sub(page);
            match (self.keys)(TICK * 10)?.map(|k| k.code) {
                Some(KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(3 | 10)) => return Ok(()),
                Some(KeyCode::Up) => top = top.saturating_sub(1),
                Some(KeyCode::Down | KeyCode::Enter) => top = (top + 1).min(last),
                Some(KeyCode::PageUp) => top = top.saturating_sub(page),
                Some(KeyCode::PageDown | KeyCode::Char(' ')) => top = (top + page).min(last),
                Some(KeyCode::Home) => (top, left) = (0, 0),
                Some(KeyCode::End) => top = last,
                Some(KeyCode::Left) => left = left.saturating_sub(8),
                Some(KeyCode::Right) => left = left.saturating_add(8),
                _ => {}
            }
        }
    }
    /// In the user's own editor. Files elsewhere are fetched, and written back if they were changed.
    fn edit(&mut self) -> io::Result<()> {
        let p = self.cursor();
        let Some(e) = p.entry(p.at).filter(|e| !e.dir) else { return Ok(()) };
        let l = p.loc.join(&e.name);
        let m = l.clone();
        let Some(file) = self.fetch(&e.name.clone(), String::new(), move |_| vfs::local_copy(&m))? else { return Ok(()) };
        let before = if l.local_path().is_none() { Some(std::fs::read(&file)?) } else { None };
        let editor = ["VISUAL", "EDITOR"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty())).unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "vi" }.into());
        let mut words = editor.split_whitespace();
        let mut c = std::process::Command::new(words.next().unwrap_or("vi"));
        c.args(words).arg(vfs::local::plain(&file));
        ratatui::restore();
        let r = c.status();
        use ratatui::crossterm::{execute, terminal::{Clear as Wipe, ClearType, EnterAlternateScreen, enable_raw_mode}};
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, Wipe(ClearType::All))?;
        // Forget what was on screen. Not `clear`: that fails on terminals that do not tell their cursor position.
        self.term.swap_buffers();
        if let Err(e) = r {
            return self.tell(&tr("edit"), &format!("{editor}: {e}"));
        }
        if let Some(before) = before {
            let now = std::fs::read(&file)?;
            // Until it is saved or the user gives up: this is the only copy of the changes.
            while now != before {
                let (l, data) = (l.clone(), now.clone());
                let saved = self.fetch(&l.display(), String::new(), move |_| {
                    let _one = jobs::hold(&l);
                    l.write_all(&data).inspect_err(|_| l.fs.discard())
                })?;
                if saved.is_some() || self.choose(&tr("edit"), &file.display().to_string(), &[&tr("retry"), &tr("cancel")])? != Some(0) {
                    break;
                }
            }
        }
        self.refresh()
    }

    // ---- keys
    fn press(&mut self, k: KeyEvent) -> io::Result<()> {
        // Typed letters look for a name, for as long as they keep coming.
        if self.quick.1.elapsed().as_secs() >= self.prefs.quick_search_timeout.max(1) as u64 {
            self.quick.0.clear();
        }
        if let KeyCode::Char(c) = k.code
            && (k.modifiers - KeyModifiers::SHIFT).is_empty()
            && (c != ' ' || !self.quick.0.is_empty())
        {
            let want = self.quick.0.clone() + &c.to_lowercase().to_string();
            let p = &mut self.panels[self.active];
            let find = |f: &dyn Fn(&str) -> bool| p.rows.iter().position(|e| f(&e.name.to_lowercase()));
            if let Some(i) = find(&|n| n.starts_with(&want)).or_else(|| find(&|n| n.contains(&want))) {
                p.at = i + p.up();
                self.quick = (want, Instant::now());
            }
            return Ok(());
        }
        self.quick.0.clear();
        let page = self.term.size().map_err(err)?.height.saturating_sub(5).max(1) as isize;
        use Action::*;
        let act = match key_name(&k).as_str() {
            "ENTER" => return self.open(),
            "F1" => return self.tell("RustCommander", HELP),
            "F2" => Some(Rename),
            "ALT+F5" => Some(Pack),
            n => self.keymap.find(n),
        };
        let (me, other) = (self.active, 1 - self.active);
        let p = &mut self.panels[me];
        let (at, last) = (p.at, p.len() as isize);
        let toggle = |p: &mut Panel| {
            if let Some(n) = p.entry(p.at).map(|e| e.name.clone())
                && !p.marks.remove(&n)
            {
                p.marks.insert(n);
            }
        };
        match act {
            Some(SelectNextRow) => p.step(1),
            Some(SelectPreviousRow) => p.step(-1),
            Some(SelectNextPage) => p.step(page),
            Some(SelectPreviousPage) => p.step(-page),
            Some(SelectFirstRow) => p.step(-last),
            Some(SelectLastRow) => p.step(last),
            Some(MarkSelectedFile | MarkNextRow) => {
                toggle(p);
                p.step(1);
            }
            Some(MarkPreviousRow) => {
                toggle(p);
                p.step(-1);
            }
            Some(MarkAll) => p.marks = p.rows.iter().map(|e| e.name.clone()).collect(),
            Some(UnmarkAll) => p.marks.clear(),
            Some(InvertSelection) => p.marks = p.rows.iter().map(|e| e.name.clone()).filter(|n| !p.marks.contains(n)).collect(),
            Some(SwitchActiveTable) => self.active = other,
            Some(SwapFolders) => self.panels.swap(0, 1),
            Some(SetSameFolder) => {
                let l = p.loc.clone();
                self.go(other, Some(l), String::new())?;
            }
            Some(GoToParent) => {
                if let Some(l) = p.loc.parent() {
                    self.go(me, Some(l), String::new())?;
                }
            }
            Some(GoToRoot) => {
                let l = p.loc.root();
                self.go(me, Some(l), String::new())?;
            }
            Some(GoToHome) => drop(self.go(me, None, vfs::home())?),
            Some(a @ (ChangeLocation | ConnectToServer)) => {
                let start = if a == ConnectToServer { "sftp://".into() } else { String::new() };
                if let Some(t) = self.input(a.label().trim_end_matches("..."), &self.panels[me].loc.display(), &start, false)?.filter(|t| !t.trim().is_empty()) {
                    self.go(me, None, t)?;
                }
            }
            Some(ToggleHiddenFiles) => {
                self.prefs.show_hidden ^= true;
                self.refresh()?;
            }
            Some(a @ (SortByName | SortByExtension | SortBySize | SortByDate)) => {
                let by = match a {
                    SortByName => Column::Name,
                    SortByExtension => Column::Extension,
                    SortBySize => Column::Size,
                    _ => Column::Date,
                };
                let name = p.entry(at).map(|e| e.name.clone());
                p.sort = Sort { by, asc: p.sort.by != by || !p.sort.asc };
                p.arrange(&self.prefs);
                if let Some(n) = name {
                    p.select(&n);
                }
            }
            Some(Refresh) => self.refresh()?,
            Some(View) => self.view()?,
            Some(Edit) => self.edit()?,
            Some(Copy) => self.transfer(false)?,
            Some(Move) => self.transfer(true)?,
            Some(Rename) => self.rename()?,
            Some(Mkdir) => self.mkdir()?,
            Some(Delete) => self.delete(true)?,
            Some(PermanentDelete) => self.delete(false)?,
            Some(Pack) => self.pack()?,
            Some(CloseWindow | Quit) => self.quit = true,
            Some(Stop) | None => {}
            Some(a) => self.note = format!("{}: only in the Mac app", a.label()),
        }
        Ok(())
    }
}
fn draw_panel(f: &mut Frame, area: Rect, p: &mut Panel, active: bool, prefs: &Prefs) {
    let edge = if active { Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD) } else { Style::new().fg(Color::DarkGray) };
    let block = Block::bordered().border_style(edge).title(format!(" {} ", shorten(&p.loc.display(), area.width.saturating_sub(4) as usize)));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let (w, h) = (inner.width as usize, inner.height as usize);
    if h == 0 {
        return;
    }
    p.top = p.top.clamp((p.at + 1).saturating_sub(h), p.at).min(p.len().saturating_sub(h));
    // The date only where the name keeps enough room.
    let date_width = if w >= 48 { 17 } else { 0 };
    let name_width = w.saturating_sub(date_width + 9);
    for row in p.top..p.len().min(p.top + h) {
        let e = p.entry(row);
        let marked = e.is_some_and(|e| p.marks.contains(&e.name));
        let name = shorten(e.map_or("..", |e| &e.name), name_width.saturating_sub(1));
        let size = match e {
            Some(e) if e.dir && e.size.is_none() => "<DIR>".into(),
            Some(e) => e.size.map(|s| util::size_column(s, true)).unwrap_or_default(),
            None => String::new(),
        };
        let date = e.and_then(|e| e.mtime).filter(|_| date_width > 0).map(|m| util::format_date(m, &prefs.date_format)).unwrap_or_default();
        // `*` as well as a colour, for those who cannot tell the colours apart.
        let pad = " ".repeat(name_width.saturating_sub(Line::from(name.as_str()).width() + 1));
        let text = format!("{}{name}{pad}{size:>9}{}", if marked { '*' } else { ' ' }, if date_width > 0 { format!("{date:>date_width$}") } else { String::new() });
        let mut s = Style::new();
        if e.is_none_or(|e| e.dir) {
            s = s.add_modifier(Modifier::BOLD);
        }
        if marked {
            s = s.fg(Color::Yellow);
        }
        if row == p.at {
            s = s.add_modifier(if active { Modifier::REVERSED } else { Modifier::UNDERLINED });
        }
        f.render_widget(Line::styled(text, s), Rect::new(inner.x, inner.y + (row - p.top) as u16, inner.width, 1));
    }
}

fn draw_popup(f: &mut Frame, p: &Popup) {
    let all = f.area();
    let w = all.width.saturating_sub(4).clamp(1, 72);
    let text = Paragraph::new(p.text.as_str()).wrap(Wrap { trim: false });
    let inner = w.saturating_sub(4).max(1);
    let under = if p.input.is_some() { 2 } else { p.choices.len() as u16 + !p.choices.is_empty() as u16 };
    // As tall as the wrapped text, but the choices must stay in sight.
    let rows = p.text.lines().map(|l| Line::from(l).width().div_ceil(inner as usize).max(1) as u16 + (Line::from(l).width() > inner as usize) as u16).sum::<u16>();
    let rows = rows.min(all.height.saturating_sub(under + 2));
    let h = (rows + under + 2).min(all.height);
    let area = Rect::new(all.x + (all.width - w) / 2, all.y + (all.height - h) / 2, w, h);
    f.render_widget(Clear, area);
    f.render_widget(Block::bordered().border_style(Style::new().fg(Color::Cyan)).title(format!(" {} ", shorten(p.title.trim_end_matches("..."), w.saturating_sub(4) as usize))), area);
    let line = |i: u16| Rect::new(area.x + 2, area.y + 1 + i, inner, 1).intersection(all);
    f.render_widget(text, Rect { height: rows, ..line(0) });
    if let Some((s, at)) = &p.input {
        // Scrolls once the cursor reaches the right edge.
        let shift = (at + 1).saturating_sub(inner as usize) as u16;
        let r = line(rows + 1);
        f.render_widget(Paragraph::new(s.as_str()).scroll((0, shift)).style(Style::new().add_modifier(Modifier::UNDERLINED)), r);
        f.set_cursor_position((r.x + *at as u16 - shift, r.y));
    }
    for (i, c) in p.choices.iter().enumerate() {
        let s = if i == p.pick { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
        f.render_widget(Line::styled(format!(" {} {c} ", i + 1), s), line(rows + 1 + i as u16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    /// `F5`, `CTRL+A`, or `=text` to type.
    fn keys(script: &[&str]) -> Vec<KeyEvent> {
        script.iter().flat_map(|s| match s.strip_prefix('=') {
            Some(t) => t.chars().map(|c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)).collect::<Vec<_>>(),
            None => {
                let (m, k) = s.rsplit_once('+').unwrap_or(("", s));
                let m = m.split('+').map(|m| match m {
                    "CTRL" => KeyModifiers::CONTROL,
                    "ALT" => KeyModifiers::ALT,
                    "SHIFT" => KeyModifiers::SHIFT,
                    _ => KeyModifiers::NONE,
                }).fold(KeyModifiers::NONE, |a, b| a | b);
                let code = match k {
                    "ENTER" => KeyCode::Enter,
                    "TAB" => KeyCode::Tab,
                    "ESC" => KeyCode::Esc,
                    "DOWN" => KeyCode::Down,
                    "UP" => KeyCode::Up,
                    "END" => KeyCode::End,
                    "BACKSPACE" => KeyCode::Backspace,
                    "SPACE" => KeyCode::Char(' '),
                    k if k.len() > 1 => KeyCode::F(k[1..].parse().unwrap()),
                    k => KeyCode::Char(k.chars().next().unwrap().to_ascii_lowercase()),
                };
                vec![KeyEvent::new(code, m)]
            }
        }).collect()
    }
    fn play(dir: &Path, script: &[&str]) -> (Tui<TestBackend>, String) {
        let mut k = keys(script).into_iter();
        // Answers only what is asked: while something is merely shown, nobody types.
        let input: Keys = Box::new(move |wait| Ok(if wait >= TICK * 10 { Some(k.next().unwrap_or(KeyEvent::new(KeyCode::F(10), KeyModifiers::NONE))) } else {
            std::thread::sleep(wait);
            None
        }));
        let mut t = Tui::new(Terminal::new(TestBackend::new(100, 24)).unwrap(), input, Prefs::default());
        let at = |s: &str| dir.join(s).to_str().unwrap().to_string();
        t.main([at("l"), at("r")]).unwrap();
        let b = t.term.backend().buffer().clone();
        let screen = b.content().chunks(100).map(|r| r.iter().map(|c| c.symbol()).collect::<String>() + "\n").collect();
        (t, screen)
    }

    #[test]
    fn works_with_keys_alone() {
        let d = tempfile::tempdir().unwrap();
        let (p, read) = (d.path(), |s: &str| std::fs::read_to_string(d.path().join(s)).ok());
        for x in ["l/sub", "r"] {
            std::fs::create_dir_all(p.join(x)).unwrap();
        }
        for (f, t) in [("l/one.txt", "one"), ("l/two.txt", "two"), ("l/sub/in", "in"), ("r/one.txt", "old")] {
            std::fs::write(p.join(f), t).unwrap();
        }
        let (_, s) = play(p, &["=two"]);
        assert!(s.contains("one.txt") && s.contains("<DIR>") && s.contains("F5 Copy"), "{s}");
        // F3 on a folder puts its size in the list.
        let (_, s) = play(p, &["=sub", "F3"]);
        assert!(s.contains("1 KB") && !s.contains("<DIR>"), "{s}");
        // Enter on the question about an existing file changes nothing; 3 overwrites.
        play(p, &["=one", "F5", "ENTER", "ENTER"]);
        assert_eq!(read("r/one.txt").unwrap(), "old");
        play(p, &["=one", "F5", "ENTER", "3"]);
        assert_eq!(read("r/one.txt").unwrap(), "one");
        // Move what is marked, make a folder, rename.
        play(p, &["=two", "SPACE", "F6", "ENTER", "TAB", "F7", "=new/deep", "ENTER", "=two", "F2", "CTRL+U", "=2.txt", "ENTER"]);
        assert!(read("l/two.txt").is_none() && p.join("r/new/deep").is_dir());
        assert_eq!(read("r/2.txt").unwrap(), "two");
        // Pack, look inside, take a file out.
        let (t, s) = play(p, &["=sub", "ALT+F5", "ENTER", "TAB", "=sub.zip", "ENTER", "DOWN", "ENTER"]);
        assert!(t.panels[1].loc.display().ends_with("sub.zip/sub") && s.contains(" in "), "{s}");
        play(p, &["TAB", "=sub.zip", "ENTER", "DOWN", "ENTER", "=in", "F5", "ENTER"]);
        assert_eq!(read("l/in").unwrap(), "in");
        // Deleting asks first, and Enter means no.
        play(p, &["=in", "SHIFT+F8", "ENTER"]);
        assert!(read("l/in").is_some());
        play(p, &["=in", "SHIFT+F8", "2"]);
        assert!(read("l/in").is_none());
    }
    #[test]
    fn names_of_keys_and_files() {
        let k = |c, m| key_name(&KeyEvent::new(c, m));
        assert_eq!(k(KeyCode::Char('5'), KeyModifiers::ALT), "F5");
        assert_eq!(k(KeyCode::Char('H'), KeyModifiers::ALT), "ALT+SHIFT+H");
        assert_eq!(k(KeyCode::BackTab, KeyModifiers::SHIFT), "SHIFT+TAB");
        assert_eq!(k(KeyCode::PageDown, KeyModifiers::NONE), "PAGEDOWN");
        assert_eq!(shorten("abcdefghij", 5), "ab…ij");
        assert_eq!(shorten("日本語日本語", 6), "日…語");
        assert_eq!(shorten("abc", 0), "…");
        assert_eq!(hex(b"A\0")[0].split_whitespace().collect::<Vec<_>>(), ["00000000", "41", "00", "A."]);
        // A name cannot send commands to the terminal.
        let mut t = Terminal::new(TestBackend::new(20, 1)).unwrap();
        t.draw(|f| f.render_widget(Line::raw("a\x1b[31mb\u{9b}c"), f.area())).unwrap();
        assert!(t.backend().buffer().content().iter().all(|c| !c.symbol().contains(char::is_control)));
    }
}
