//! Modal dialogs described as data: a native alert with a grid of labelled fields.
use super::*;
use crate::i18n::tr;
use crate::vfs::{Need, url};
use std::io;

pub enum Field<'a> {
    /// label, value, how many leading characters to preselect (`None` = all)
    Text(&'a str, &'a str, Option<usize>),
    Secret(&'a str, &'a str),
    Check(&'a str, bool),
    Choice(&'a str, Vec<String>, usize),
    Note(&'a str),
}
#[derive(Debug, Clone)]
pub enum Val {
    Text(String),
    On(bool),
    Pick(usize),
    None,
}
impl Val {
    pub fn text(&self) -> &str {
        if let Val::Text(s) = self { s } else { "" }
    }
    pub fn on(&self) -> bool {
        matches!(self, Val::On(true))
    }
    pub fn pick(&self) -> usize {
        if let Val::Pick(i) = self { *i } else { 0 }
    }
}

fn alert(title: &str, info: &str, buttons: &[&str]) -> Retained<NSAlert> {
    let a = NSAlert::new(mtm());
    a.setMessageText(&ns(title));
    a.setInformativeText(&ns(info));
    let cancel = tr("cancel");
    for b in buttons {
        let n = a.addButtonWithTitle(&ns(b));
        if *b == cancel {
            n.setKeyEquivalent(&ns("\u{1b}"));
        }
    }
    a
}
fn run(a: &NSAlert) -> usize {
    app::in_modal(|| (a.runModal() - NSAlertFirstButtonReturn).max(0) as usize)
}

/// Index of the pressed button.
pub fn ask(title: &str, info: &str, buttons: &[&str]) -> usize {
    run(&alert(title, info, buttons))
}
pub fn confirm(title: &str, info: &str, ok: &str) -> bool {
    ask(title, info, &[ok, &tr("cancel")]) == 0
}
pub fn info(title: &str, text: &str) {
    ask(title, text, &[&tr("ok")]);
}
pub fn error(title: &str, text: &str) {
    let a = alert(title, text, &[&tr("ok")]);
    a.setAlertStyle(NSAlertStyle::Critical);
    run(&a);
}

/// `None` when cancelled. Values come back in field order.
pub fn form(title: &str, note: &str, fields: &[Field], ok: &str) -> Option<Vec<Val>> {
    let (b, v) = form_buttons(title, note, fields, &[ok, &tr("cancel")]);
    (b == 0).then_some(v)
}

pub fn form_buttons(title: &str, note: &str, fields: &[Field], buttons: &[&str]) -> (usize, Vec<Val>) {
    const W: f64 = 420.0;
    let a = alert(title, note, buttons);
    let label_width = fields.iter().map(|f| match f {
        Field::Text(l, ..) | Field::Secret(l, _) | Field::Choice(l, ..) if !l.is_empty() => label(l).fittingSize().width.ceil() + 8.0,
        _ => 0.0,
    }).fold(0.0, f64::max).min(200.0);
    let area = Area::new(|_| {});
    let mut y = 0.0;
    let mut views: Vec<Retained<NSControl>> = vec![];
    let mut first: Option<(Retained<NSTextField>, Option<usize>)> = None;
    let mut last: Option<Retained<NSView>> = None;
    for f in fields {
        let (lab, v, h): (&str, Retained<NSControl>, f64) = match f {
            Field::Text(l, s, n) => {
                let t = text_field(s);
                if s.is_empty() && first.as_ref().is_none_or(|f| !f.0.stringValue().is_empty()) || first.is_none() {
                    first = Some((t.clone(), *n));
                }
                (l, Retained::into_super(t), 24.0)
            }
            Field::Secret(l, s) => {
                let t = NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm()), rect(0.0, 0.0, 10.0, 10.0));
                t.setStringValue(&ns(s));
                let t: Retained<NSTextField> = Retained::into_super(t);
                // Login known, password not: start there.
                if s.is_empty() && first.as_ref().is_none_or(|f| !f.0.stringValue().is_empty()) {
                    first = Some((t.clone(), None));
                }
                (l, Retained::into_super(t), 24.0)
            }
            Field::Check(l, on) => ("", Retained::into_super(check_box(l, *on)), 20.0),
            Field::Choice(l, o, i) => (l, Retained::into_super(Retained::into_super(popup(o, *i))), 26.0),
            Field::Note(s) => {
                let t = NSTextField::wrappingLabelWithString(&ns(s), mtm());
                let sz = t.sizeThatFits(NSSize::new(W, 10_000.0));
                ("", Retained::into_super(t), sz.height.ceil())
            }
        };
        let note = matches!(f, Field::Note(_));
        let x = if note { 0.0 } else { label_width };
        if !lab.is_empty() {
            let l = label(lab);
            l.setAlignment(NSTextAlignment::Right);
            l.setFrame(rect(0.0, y + 4.0, label_width - 8.0, 18.0));
            area.addSubview(&l);
            v.setAccessibilityLabel(Some(&ns(lab)));
        }
        v.setFrame(rect(x, y, W - x, h));
        area.addSubview(&v);
        y += h + 8.0;
        if !note {
            // Keyboard order is the order on screen.
            if let Some(p) = &last {
                unsafe { p.setNextKeyView(Some(&v)) };
            }
            last = Some(Retained::into_super(v.clone()));
        }
        views.push(v);
    }
    area.setFrame(rect(0.0, 0.0, W, (y - 8.0).max(0.0)));
    a.setAccessoryView(Some(&area));
    a.layout();
    if let Some((t, n)) = first {
        let w = a.window();
        w.setInitialFirstResponder(Some(&t));
        if let Some(n) = n {
            after(0.0, move || {
                if let Some(e) = t.currentEditor() {
                    e.setSelectedRange(NSRange::new(0, n));
                }
            });
        }
    }
    let b = run(&a);
    let vals = fields.iter().zip(&views).map(|(f, v)| match f {
        Field::Text(..) | Field::Secret(..) => Val::Text(v.stringValue().to_string()),
        Field::Check(..) => Val::On(v.integerValue() == 1),
        Field::Choice(..) => Val::Pick(v.downcast_ref::<NSPopUpButton>().map_or(0, |p| p.indexOfSelectedItem().max(0) as usize)),
        Field::Note(_) => Val::None,
    }).collect();
    (b, vals)
}

/// UTF-16 length of a file name without extension: what gets preselected when renaming.
pub fn stem_len(name: &str, dir: bool) -> usize {
    if dir { name } else { crate::vfs::stem_of(name) }.encode_utf16().count()
}

pub fn choose_folder(start: &str) -> Option<String> {
    let p = NSOpenPanel::openPanel(mtm());
    p.setCanChooseDirectories(true);
    p.setCanChooseFiles(false);
    p.setDirectoryURL(Some(&file_url(start.as_ref())));
    let r = app::in_modal(|| p.runModal());
    (r == NSModalResponseOK).then(|| p.URLs().firstObject()?.path().map(|s| s.to_string())).flatten()
}
pub fn choose_file() -> Option<String> {
    let p = NSOpenPanel::openPanel(mtm());
    let r = app::in_modal(|| p.runModal());
    (r == NSModalResponseOK).then(|| p.URLs().firstObject()?.path().map(|s| s.to_string())).flatten()
}

/// Lets the user supply what an operation was missing. `Some(url)`: try again, with this URL if it is not empty.
pub fn satisfy(n: &Need) -> Option<String> {
    match n {
        Need::HostKey { host, port, fingerprint, key } => {
            let text = format!("{host}:{port}\n\n{fingerprint}\n\nIf you did not expect this, check the fingerprint with the server's administrator.");
            if !confirm("The authenticity of this server can't be established", &text, &tr("server_connect_dialog.connect")) {
                return None;
            }
            match crate::vfs::sftp::trust(host, *port, key) {
                Ok(()) => Some(String::new()),
                Err(e) => {
                    error(&tr("error"), &e.to_string());
                    None
                }
            }
        }
        Need::Auth { url: text } => {
            let mut u = url::Url::parse(text).ok()?;
            let v = form(&tr("auth_dialog.title"), &format!("{}: {}", tr("auth_dialog.server"), u.base()), &[
                Field::Text(&tr("login"), &u.user, None),
                Field::Secret(&tr("password"), ""),
                Field::Check("Save in Keychain", false),
            ], &tr("ok"))?;
            (u.user, u.password) = (v[0].text().into(), v[1].text().into());
            if v[2].on()
                && let Err(e) = crate::conf::save_credentials(&u)
            {
                error(&tr("error"), &e.to_string());
            }
            // Secrets such as a key's passphrase are not part of the public form.
            let saved = crate::conf::with_credentials(url::Url { password: String::new(), ..u.clone() });
            u.opts.extend(saved.opts.into_iter().filter(|o| url::SECRET_OPTS.contains(&o.0.as_str())));
            Some(u.with_secrets())
        }
        Need::Password { .. } => None,
    }
}
pub fn archive_password(archive: &str) -> Option<String> {
    form(&tr("password"), archive, &[Field::Secret(&tr("password"), "")], &tr("ok")).map(|v| v[0].text().to_string())
}
pub fn show_io(title: &str, e: &io::Error) {
    error(title, &e.to_string());
}
