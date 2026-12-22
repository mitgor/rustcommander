//! The dialogs for file operations: badge, title and place on top, content below, buttons at the
//! bottom right. Plain questions and forms stay native alerts (see form.rs).
use super::*;
use crate::i18n::{fmt, tr};
use crate::util;
use crate::vfs::{Entry, Loc};

pub const W: f64 = 540.0;
/// Margin, and where the text beside the badge starts.
pub const M: f64 = 20.0;
const TEXT_X: f64 = 74.0;

/// The theme's highlight, or the system's.
pub fn accent() -> Retained<NSColor> {
    app::theme(|t| t.color("tabs/selected/background").or_else(|| t.color("file_table/selected/background"))).map(color).unwrap_or_else(NSColor::controlAccentColor)
}
fn rounded(fill: &NSColor, border: Option<&NSColor>, radius: f64) -> Retained<NSBox> {
    let b = NSBox::new(mtm());
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    b.setCornerRadius(radius);
    b.setFillColor(fill);
    b.setBorderWidth(if border.is_some() { 1.0 } else { 0.0 });
    if let Some(c) = border {
        b.setBorderColor(c);
    }
    b
}
/// White symbol on a coloured, rounded square of 40 points.
pub fn badge(name: &str, back: &NSColor) -> (Retained<Area>, Retained<NSImageView>) {
    let a = Area::new(|_| {});
    let b = rounded(back, None, 10.0);
    b.setFrame(rect(0.0, 0.0, 40.0, 40.0));
    a.addSubview(&b);
    let v = NSImageView::new(mtm());
    v.setSymbolConfiguration(Some(&NSImageSymbolConfiguration::configurationWithPointSize_weight(19.0, unsafe { NSFontWeightMedium })));
    v.setImage(symbol(name, "").as_deref());
    v.setContentTintColor(Some(&NSColor::whiteColor()));
    v.setAccessibilityElement(false);
    v.setFrame(rect(4.0, 4.0, 32.0, 32.0));
    a.addSubview(&v);
    (a, v)
}
pub fn heading(s: &str) -> Retained<NSTextField> {
    let t = one_line(s);
    t.setFont(Some(&NSFont::systemFontOfSize_weight(15.0, unsafe { NSFontWeightSemibold })));
    t
}
/// Small and grey.
pub fn caption(s: &str) -> Retained<NSTextField> {
    let t = one_line(s);
    t.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    t.setTextColor(Some(&NSColor::secondaryLabelColor()));
    t
}
/// Shortened in the middle if need be; the whole text is in the tool tip.
pub fn one_line(s: &str) -> Retained<NSTextField> {
    let t = label(s);
    t.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    t.setToolTip(Some(&ns(s)));
    t
}
pub fn line() -> Retained<NSBox> {
    let b = NSBox::new(mtm());
    b.setBoxType(NSBoxType::Separator);
    b
}

pub struct Dialog {
    win: Retained<NSWindow>,
    root: Retained<Area>,
    /// Where the next row goes.
    y: f64,
}
/// Ends the dialog; `run` returns `code`.
pub fn answer(code: usize) {
    NSApplication::sharedApplication(mtm()).stopModalWithCode(code as isize);
}
impl Dialog {
    pub fn new(sym: &str, back: &NSColor, title: &str, place: &str) -> Dialog {
        let root = Area::new(|_| {});
        let win = window(title, W, 100.0, &root);
        // No title bar to look at, but the window can still be moved and announces its title.
        win.setStyleMask((win.styleMask() | NSWindowStyleMask::FullSizeContentView) & !NSWindowStyleMask::Resizable & !NSWindowStyleMask::Miniaturizable);
        win.setTitlebarAppearsTransparent(true);
        win.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        win.setMovableByWindowBackground(true);
        for b in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
            if let Some(b) = win.standardWindowButton(b) {
                b.setHidden(true)
            }
        }
        win.setAnimationBehavior(NSWindowAnimationBehavior::None);
        win.setAppearance(fitting_appearance("file_table/normal/background").as_deref());
        let mut d = Dialog { win, root, y: 0.0 };
        d.put(&badge(sym, back).0, M, M, 40.0, 40.0);
        d.put(&heading(title), TEXT_X, M + 1.0, W - TEXT_X - M, 20.0);
        d.put(&caption(place), TEXT_X, M + 22.0, W - TEXT_X - M, 16.0);
        d.y = M + 40.0 + 16.0;
        d
    }
    /// Starts with what it is about: the files and where they are.
    fn about(sym: &str, back: &NSColor, title: &str, items: &[(Loc, Entry)]) -> Dialog {
        let title = match items {
            [(_, e)] => format!("{title} “{}”", e.name),
            _ => format!("{title}: {}", fmt("nb_files", &[&items.len().to_string()])),
        };
        let mut place = items.first().and_then(|i| i.0.parent()).map(|l| l.display()).unwrap_or_default();
        // Nobody has counted what is inside folders yet.
        if items.len() > 1 && items.iter().all(|i| !i.1.dir) {
            place = format!("{} · {place}", util::size_short(items.iter().filter_map(|i| i.1.size).sum()));
        }
        let mut d = Dialog::new(sym, back, &title, &place);
        let (l, h) = list(items);
        d.row(&l, h, 16.0);
        d
    }
    pub fn put(&mut self, v: &NSView, x: f64, y: f64, w: f64, h: f64) {
        v.setFrame(rect(x, y, w, h));
        self.root.addSubview(v);
    }
    /// A row over the full width, and the space below it.
    pub fn row(&mut self, v: &NSView, h: f64, below: f64) {
        self.put(v, M, self.y, W - 2.0 * M, h);
        self.y += h + below;
    }
    /// Label above a control.
    fn labelled(&mut self, text: &str, v: &NSControl, w: f64) {
        self.row(&caption(text), 15.0, 4.0);
        self.put(v, M, self.y, w, 24.0);
        v.setAccessibilityLabel(Some(&ns(text)));
        self.y += 24.0;
    }
    /// A place to write to, with a button that chooses its folder.
    fn place(&mut self, prompt: &str, to: &str) -> Retained<NSTextField> {
        let field = text_field(to);
        self.labelled(prompt, &field, W - 2.0 * M - 40.0);
        let f = field.clone();
        let choose = button("", move |_| {
            let now = f.stringValue().to_string();
            // A file name at the end stays.
            let (dir, name) = now.rsplit_once('/').unwrap_or(("", &now));
            if let Some(p) = form::choose_folder(if dir.starts_with('/') { dir } else { "/" }) {
                f.setStringValue(&ns(&format!("{}/{name}", p.trim_end_matches('/'))));
                tools::changed(&f);
            }
        });
        let name = tr("choose_folder");
        choose.setImage(symbol("folder", &name).as_deref());
        choose.setImagePosition(NSCellImagePosition::ImageOnly);
        choose.setToolTip(Some(&ns(&name)));
        choose.setAccessibilityLabel(Some(&ns(&name)));
        self.put(&choose, W - M - 34.0, self.y - 25.0, 34.0, 26.0);
        field
    }
    /// Label and menu side by side. `right` stays free at the end of the row.
    fn choice(&mut self, text: &str, items: &[String], sel: usize, right: f64) -> Retained<NSPopUpButton> {
        let l = label(text);
        let w = l.fittingSize().width.ceil().min(W - 2.0 * M - 190.0 - right);
        self.put(&l, M, self.y + 4.0, w, 17.0);
        let p = popup(items, sel);
        p.setAccessibilityLabel(Some(&ns(text)));
        self.put(&p, M + w + 10.0, self.y, W - 2.0 * M - w - 10.0 - right, 26.0);
        self.y += 26.0;
        p
    }
    /// Buttons from the right: the first is what Return does, the last what Esc does.
    pub fn buttons(&mut self, names: &[&str]) -> Vec<Retained<NSButton>> {
        self.y += 18.0;
        let mut x = W - M;
        let all: Vec<_> = names.iter().enumerate().map(|(i, n)| {
            let b = button(n, move |_| answer(i));
            let w = (b.fittingSize().width + 12.0).max(92.0);
            x -= w;
            self.put(&b, x, self.y, w, 28.0);
            x -= 8.0;
            if i == 0 {
                b.setKeyEquivalent(&ns("\r"));
                b.setBezelColor(Some(&accent()));
            } else if i + 1 == names.len() {
                b.setKeyEquivalent(&ns("\u{1b}"));
            }
            b
        }).collect();
        self.y += 28.0 + M;
        all
    }
    /// Shows it until a button is pressed. `first` gets the focus, with its first `sel` characters
    /// selected (`None`: all).
    pub fn run(self, first: Option<(&NSTextField, Option<usize>)>) -> usize {
        let nsapp = NSApplication::sharedApplication(mtm());
        let over = nsapp.keyWindow().filter(|w| w.isVisible()).or_else(|| app::front().map(|w| w.window.clone()));
        self.win.setContentSize(NSSize::new(W, self.y));
        self.win.center();
        if let Some(o) = over {
            let (f, s) = (o.frame(), self.win.frame().size);
            let x = f.origin.x + (f.size.width - s.width) / 2.0;
            let top = f.origin.y + f.size.height - 90.0;
            let r = NSRect::new(NSPoint::new(x, top - s.height), s);
            self.win.setFrameOrigin(self.win.constrainFrameRect_toScreen(r, o.screen().as_deref()).origin);
        }
        self.win.setAutorecalculatesKeyViewLoop(true);
        if let Some((t, sel)) = first {
            self.win.setInitialFirstResponder(Some(t));
            self.win.makeFirstResponder(Some(t));
            if let (Some(n), Some(e)) = (sel, t.currentEditor()) {
                e.setSelectedRange(NSRange::new(0, n));
            }
        }
        self.win.makeKeyAndOrderFront(None);
        let r = app::in_modal(|| nsapp.runModalForWindow(&self.win));
        self.win.orderOut(None);
        release(&self.root);
        r.max(0) as usize
    }
}

/// What is about to be worked on: icon, name and size of the first few.
fn list(items: &[(Loc, Entry)]) -> (Retained<Area>, f64) {
    const SHOWN: usize = 4;
    // One more line than fits is no reason for a line saying so.
    let n = if items.len() <= SHOWN + 1 { items.len() } else { SHOWN };
    let rows = n + (n < items.len()) as usize;
    let h = rows as f64 * 21.0 + 12.0;
    let a = Area::new(|_| {});
    let w = W - 2.0 * M;
    let b = rounded(&NSColor::controlBackgroundColor(), Some(&NSColor::separatorColor()), 8.0);
    b.setFrame(rect(0.0, 0.0, w, h));
    a.addSubview(&b);
    let mut y = 6.0;
    for (l, e) in &items[..n] {
        let i = NSImageView::new(mtm());
        i.setImage(Some(&panel::icon(e, l.local_path())));
        i.setAccessibilityElement(false);
        i.setFrame(rect(10.0, y + 2.0, 16.0, 16.0));
        let t = one_line(&e.name);
        t.setFrame(rect(32.0, y + 2.0, w - 32.0 - 100.0, 17.0));
        let s = caption(&if e.dir { String::new() } else { e.size.map(util::size_short).unwrap_or_default() });
        s.setAlignment(NSTextAlignment::Right);
        s.setFrame(rect(w - 100.0, y + 3.0, 90.0, 15.0));
        a.addSubview(&i);
        a.addSubview(&t);
        a.addSubview(&s);
        y += 21.0;
    }
    if n < items.len() {
        let t = caption(&format!("+ {}", fmt("nb_files", &[&(items.len() - n).to_string()])));
        t.setFrame(rect(32.0, y + 3.0, w - 42.0, 15.0));
        a.addSubview(&t);
    }
    (a, h)
}

pub struct Destination {
    pub to: String,
    /// Index into `how`.
    pub how: usize,
    pub verify: bool,
    pub skip_errors: bool,
    pub more: bool,
}
/// Where to, and how. `None` when cancelled.
#[allow(clippy::too_many_arguments)]
pub fn destination(sym: &str, title: &str, items: &[(Loc, Entry)], prompt: &str, to: &str, ok: &str, how: &[String], more: Option<(&str, bool)>) -> Option<Destination> {
    let mut d = Dialog::about(sym, &accent(), title, items);
    let field = d.place(prompt, to);
    d.y += 16.0;

    d.row(&line(), 1.0, 12.0);
    let pick = d.choice(&tr("destination_dialog.file_exists_action"), how, 0, 0.0);
    d.y += 8.0;
    let (verify, skip) = (check_box(&tr("destination_dialog.verify_integrity"), false), check_box(&tr("destination_dialog.skip_errors"), false));
    // Side by side, unless a translation is too long for that.
    let half = (W - 2.0 * M) / 2.0;
    if verify.fittingSize().width < half - 8.0 && skip.fittingSize().width < half {
        d.put(&skip, M + half, d.y, half, 20.0);
        d.row(&verify, 20.0, 0.0);
    } else {
        d.row(&verify, 20.0, 6.0);
        d.row(&skip, 20.0, 0.0);
    }
    let more = more.map(|(t, on)| check_box(t, on));
    if let Some(b) = &more {
        d.y += 6.0;
        d.row(b, 20.0, 0.0);
    }
    let b = d.buttons(&[ok, &tr("cancel")]);
    let (f, go) = (field.clone(), b[0].clone());
    tools::on_change(&field, move || go.setEnabled(!f.stringValue().to_string().trim().is_empty()));
    (d.run(Some((&field, None))) == 0).then(|| Destination {
        to: field.stringValue().to_string(), how: pick.indexOfSelectedItem().max(0) as usize, verify: on(&verify), skip_errors: on(&skip), more: more.is_some_and(|b| on(&b)),
    })
}

fn on(b: &NSButton) -> bool {
    b.state() == NSControlStateValueOn
}

/// `forever`: not into the Trash.
pub fn delete(items: &[(Loc, Entry)], forever: bool, text: &str) -> bool {
    let red = NSColor::systemRedColor();
    let back = if forever { red.clone() } else { accent() };
    let mut d = Dialog::about("trash.fill", &back, &tr("delete"), items);
    let t = NSTextField::wrappingLabelWithString(&ns(text), mtm());
    let h = t.sizeThatFits(NSSize::new(W - 2.0 * M, 1000.0)).height.ceil();
    d.row(&t, h, 0.0);
    let b = d.buttons(&[&tr("delete"), &tr("cancel")]);
    if forever {
        b[0].setBezelColor(Some(&red));
    }
    d.run(None) == 0
}

/// Archive to make, and the index of its format. `result` names the file that would come out.
pub fn pack(items: &[(Loc, Entry)], to: &str, formats: &[String], result: impl Fn(&str, usize) -> String + 'static) -> Option<(String, usize)> {
    let mut d = Dialog::about("archivebox.fill", &accent(), &tr("pack"), items);
    let field = d.place(&tr("pack_dialog_description"), to);
    d.y += 5.0;
    let note = caption("");
    d.row(&note, 15.0, 11.0);
    d.row(&line(), 1.0, 12.0);
    let pick = d.choice(&tr("pack_dialog.archive_format"), formats, 0, 0.0);
    let b = d.buttons(&[&tr("pack"), &tr("cancel")]);
    let (f, p, go) = (field.clone(), pick.clone(), b[0].clone());
    let check = std::rc::Rc::new(move || {
        let s = f.stringValue().to_string();
        let s = s.trim();
        let ok = !s.is_empty() && !s.ends_with('/');
        go.setEnabled(ok);
        note.setStringValue(&ns(&if ok { format!("→ {}", result(s, p.indexOfSelectedItem().max(0) as usize)) } else { String::new() }));
    });
    check();
    let c = check.clone();
    on_click(&pick, move |_| c());
    tools::on_change(&field, move || check());
    (d.run(Some((&field, None))) == 0).then(|| (field.stringValue().to_string().trim().to_string(), pick.indexOfSelectedItem().max(0) as usize))
}

/// Folder, size of the parts and whether to write a checksum. The last of `sizes` stands for a typed
/// size; `size` works out the bytes, or what is wrong.
pub fn split(item: &(Loc, Entry), to: &str, sizes: &[String], size: impl Fn(usize, &str) -> Result<u64, String> + 'static) -> Option<(String, u64, bool)> {
    let mut d = Dialog::about("scissors", &accent(), &tr("split"), std::slice::from_ref(item));
    let field = d.place(&tr("split_file_dialog.target_directory"), to);
    d.y += 16.0;
    d.row(&line(), 1.0, 12.0);
    let pick = d.choice(&tr("split_file_dialog.part_size"), sizes, 1, 110.0);
    let own = text_field("5 MB");
    own.setAccessibilityLabel(Some(&ns(&tr("customize"))));
    d.put(&own, W - M - 100.0, d.y - 25.0, 100.0, 24.0);
    d.y += 5.0;
    let note = caption("");
    d.row(&note, 15.0, 9.0);
    let crc = check_box(&tr("split_file_dialog.generate_CRC"), true);
    d.row(&crc, 20.0, 0.0);
    let b = d.buttons(&[&tr("split"), &tr("cancel")]);
    let (total, last) = (item.1.size.unwrap_or(0), sizes.len() - 1);
    let part = std::rc::Rc::new(std::cell::Cell::new(0));
    let (f, p, o, go, n) = (field.clone(), pick.clone(), own.clone(), b[0].clone(), part.clone());
    let check = std::rc::Rc::new(move || {
        let i = p.indexOfSelectedItem().max(0) as usize;
        o.setEnabled(i == last);
        let r = size(i, &o.stringValue().to_string());
        n.set(*r.as_ref().unwrap_or(&0));
        go.setEnabled(r.is_ok() && !f.stringValue().to_string().trim().is_empty());
        let c = if r.is_ok() { NSColor::secondaryLabelColor() } else { NSColor::systemRedColor() };
        note.setTextColor(Some(&c));
        note.setStringValue(&ns(&match r {
            Ok(n) => format!("{}: {}", tr("split_file_dialog.parts"), total.div_ceil(n)),
            Err(e) => e,
        }));
    });
    check();
    for t in [&field, &own] {
        let c = check.clone();
        tools::on_change(t, move || c());
    }
    let o = own.clone();
    on_click(&pick, move |_| {
        check();
        if o.isEnabled() {
            unsafe { o.selectText(None) };
        }
    });
    (d.run(Some((&field, None))) == 0).then(|| (field.stringValue().to_string(), part.get(), on(&crc)))
}

/// Asks for a name. `problem` says what is wrong with it while it is being typed.
#[allow(clippy::too_many_arguments)]
pub fn name(sym: &str, title: &str, place: &str, prompt: &str, start: &str, sel: Option<usize>, ok: &str, problem: impl Fn(&str) -> Option<String> + 'static) -> Option<String> {
    let mut d = Dialog::new(sym, &accent(), title, place);
    let field = text_field(start);
    d.labelled(prompt, &field, W - 2.0 * M);
    d.y += 5.0;
    let note = caption("");
    note.setTextColor(Some(&NSColor::systemRedColor()));
    d.row(&note, 15.0, -10.0);
    let b = d.buttons(&[ok, &tr("cancel")]);
    let (f, go) = (field.clone(), b[0].clone());
    let check = move || {
        let s = f.stringValue().to_string();
        let p = problem(s.trim());
        go.setEnabled(p.is_none() && !s.trim().is_empty());
        note.setStringValue(&ns(&p.unwrap_or_default()));
    };
    check();
    tools::on_change(&field, check);
    (d.run(Some((&field, sel))) == 0).then(|| field.stringValue().to_string().trim().to_string())
}

/// One side of a collision. The newer date and the larger size stand out.
fn side(title: &str, l: &Loc, e: Option<&Entry>, other: Option<&Entry>, w: f64) -> Retained<Area> {
    let a = Area::new(|_| {});
    let b = rounded(&NSColor::controlBackgroundColor(), Some(&NSColor::separatorColor()), 8.0);
    b.setFrame(rect(0.0, 0.0, w, SIDE_H));
    a.addSubview(&b);
    let put = |v: &NSView, x: f64, y: f64, h: f64| {
        v.setFrame(rect(x, y, w - x - 12.0, h));
        a.addSubview(v);
    };
    put(&caption(title), 12.0, 9.0, 15.0);
    if let Some(e) = e {
        let i = NSImageView::new(mtm());
        // A copy: the cached one is shared with the file table.
        let img = panel::icon(e, l.local_path()).copy();
        img.setSize(NSSize::new(32.0, 32.0));
        i.setImage(Some(&img));
        i.setAccessibilityElement(false);
        i.setFrame(rect(12.0, 31.0, 32.0, 32.0));
        let strong = |t: &NSTextField, on: bool| t.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe { if on { NSFontWeightBold } else { NSFontWeightRegular } })));
        let size = one_line(&if e.dir { "<DIR>".into() } else { e.size.map(util::size_short).unwrap_or_default() });
        if let Some(n) = e.size.filter(|_| !e.dir) {
            size.setToolTip(Some(&ns(&format!("{} {}", util::thousands(n), tr("search_dialog.size_unit.bytes")))));
        }
        strong(&size, !e.dir && other.is_some_and(|o| !o.dir && o.size < e.size));
        let date = one_line(&e.mtime.map(|d| util::format_date(d, "%Y-%m-%d %H:%M:%S")).unwrap_or_default());
        strong(&date, other.is_some_and(|o| o.mtime < e.mtime));
        put(&size, 52.0, 29.0, 17.0);
        put(&date, 52.0, 47.0, 17.0);
        a.addSubview(&i);
    }
    put(&caption(&l.parent().unwrap_or(l.clone()).display()), 12.0, 71.0, 15.0);
    a
}
const SIDE_H: f64 = 95.0;

/// Something is in the way. `main` become buttons, `more` a menu; both count as one list. Returns the
/// choice (`None`: cancel) and whether it is meant for all further cases.
pub fn collision(title: &str, src: (&Loc, &Entry), dst: (&Loc, Option<&Entry>), main: &[&str], more: &[&str]) -> (Option<usize>, bool) {
    let mut d = Dialog::new("exclamationmark.triangle.fill", &NSColor::systemOrangeColor(), &dst.0.name(), title);
    let w = (W - 2.0 * M - 28.0) / 2.0;
    d.put(&side(&tr("source"), src.0, Some(src.1), dst.1, w), M, d.y, w, SIDE_H);
    let arrow = NSImageView::new(mtm());
    arrow.setImage(symbol("arrow.right", "").as_deref());
    arrow.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    arrow.setAccessibilityElement(false);
    d.put(&arrow, M + w + 4.0, d.y + SIDE_H / 2.0 - 10.0, 20.0, 20.0);
    d.put(&side(&tr("destination"), dst.0, dst.1, Some(src.1), w), W - M - w, d.y, w, SIDE_H);
    d.y += SIDE_H + 14.0;
    let all = check_box(&tr("apply_to_all"), false);
    d.put(&all, M, d.y + 3.0, 260.0, 20.0);
    if !more.is_empty() {
        let t = tr("progress_dialog.advanced");
        let mut names = vec![t.as_str()];
        names.extend(more);
        let p = popup(&names, 0);
        p.setPullsDown(true);
        let base = main.len();
        on_click(&p, move |p| {
            if let Some(i) = p.downcast_ref::<NSPopUpButton>().map(|p| p.indexOfSelectedItem()).filter(|i| *i > 0) {
                // One code is taken by Cancel.
                answer(base + i as usize)
            }
        });
        d.put(&p, W - M - 150.0, d.y, 150.0, 26.0);
    }
    d.y += 26.0;
    let cancel = tr("cancel");
    let mut names = main.to_vec();
    names.push(&cancel);
    d.buttons(&names);
    let r = d.run(None);
    let pick = match r {
        i if i < main.len() => Some(i),
        i if i > main.len() && i - 1 < main.len() + more.len() => Some(i - 1),
        _ => None,
    };
    (pick, on(&all))
}
