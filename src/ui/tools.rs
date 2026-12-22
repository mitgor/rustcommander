//! Secondary windows: search, batch rename, properties, checksum, servers, bookmarks, shortcuts.
use super::form::{Field, form};
use super::list::List;
use super::panel::Panel;
use super::win::Win;
use super::*;
use crate::actions::{self, Action, Category};
use crate::conf::{self, Bookmark};
use crate::i18n::{fmt, tr};
use crate::jobs::{Algo, Ctl, Item, digest, measure};
use crate::rename::{self, Case};
use crate::util;
use crate::vfs::{self, Entry, Loc, url::Url};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const PAD: f64 = 12.0;
/// Rows of (label, control) on top, a list filling the rest, buttons at the bottom right.
fn dialog(title: &str, size: (f64, f64), rows: Vec<Vec<(&str, Retained<NSView>, f64)>>, list: Option<&List>, status: &Retained<NSTextField>, buttons: Vec<Retained<NSButton>>) -> Retained<NSWindow> {
    let root = Area::new(|_| {});
    // width <= 1 is a share of what fixed-width controls leave.
    let mut lines: Vec<Vec<(Option<Retained<NSTextField>>, f64, Retained<NSView>, f64)>> = vec![];
    for r in rows {
        let mut line = vec![];
        for (t, v, w) in r {
            let l = (!t.is_empty()).then(|| label(t));
            if let Some(l) = &l {
                root.addSubview(l);
                v.setAccessibilityLabel(Some(&ns(t)));
            }
            root.addSubview(&v);
            let lw = l.as_ref().map_or(0.0, |l| l.fittingSize().width.ceil() + 6.0);
            line.push((l, lw, v, w));
        }
        lines.push(line);
    }
    // Labels of the first column line up.
    let first = lines.iter().filter_map(|l| l.first()).map(|c| c.1).fold(0.0, f64::max);
    for l in &mut lines {
        if let Some(c) = l.first_mut().filter(|c| c.1 > 0.0) {
            c.1 = first
        }
    }
    // Tab goes through the controls in reading order, then the list and the buttons, then round again.
    let mut chain: Vec<Retained<NSView>> = lines.iter().flatten().map(|c| c.2.clone()).collect();
    chain.extend(list.iter().map(|l| view(&l.table)));
    chain.extend(buttons.iter().map(view));
    let list = list.map(|l| l.scroll.clone());
    if let Some(l) = &list {
        root.addSubview(l);
    }
    status.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    root.addSubview(status);
    buttons.iter().for_each(|b| root.addSubview(b));
    let st = status.clone();
    root.set_layout(move |s| {
        let mut y = PAD;
        for l in &lines {
            let gaps = 10.0 * (l.len() - 1) as f64;
            let fixed: f64 = l.iter().map(|c| c.1 + if c.3 > 1.0 { c.3 } else { 0.0 }).sum();
            let rest = (s.width - 2.0 * PAD - gaps - fixed).max(0.0);
            let mut x = PAD;
            for (t, lw, v, w) in l {
                if let Some(t) = t {
                    t.setFrame(rect(x, y + 4.0, *lw, 18.0));
                }
                let w = if *w > 1.0 { *w } else { rest * w };
                v.setFrame(rect(x + lw, y, w, 24.0));
                x += lw + w + 10.0;
            }
            y += 30.0;
        }
        let bottom = s.height - 42.0;
        if let Some(l) = &list {
            l.setFrame(rect(PAD, y + 2.0, s.width - 2.0 * PAD, bottom - y - 2.0));
        }
        let mut x = s.width - PAD;
        for b in buttons.iter().rev() {
            let w = b.fittingSize().width.max(80.0);
            x -= w;
            b.setFrame(rect(x, bottom + 8.0, w, 28.0));
            x -= 4.0;
        }
        st.setFrame(rect(PAD, bottom + 13.0, x - PAD - 4.0, 18.0));
    });
    let w = window(title, size.0, size.1, &root);
    w.setMinSize(NSSize::new(size.0 * 0.7, size.1 * 0.7));
    root.relayout();
    for (i, v) in chain.iter().enumerate() {
        unsafe { v.setNextKeyView(Some(&chain[(i + 1) % chain.len()])) };
    }
    w.setInitialFirstResponder(chain.first().map(|v| &**v));
    w
}
fn view<T: AsRef<NSView>>(v: &Retained<T>) -> Retained<NSView>
where
    T: Message,
{
    let v: &NSView = (**v).as_ref();
    v.retain()
}
fn on(b: &NSButton) -> bool {
    b.state() == NSControlStateValueOn
}
fn text(f: &NSTextField) -> String {
    f.stringValue().to_string()
}
fn number(f: &NSTextField) -> Result<Option<u64>, ()> {
    let s = text(f);
    if s.trim().is_empty() { Ok(None) } else { acts::parse_size(&s).map(Some).ok_or(()) }
}

// ---- search ----

pub fn find(w: &Rc<Win>) {
    let k = |s: &str| tr(&format!("search_dialog.{s}"));
    let found: Rc<RefCell<Vec<Item>>> = Default::default();
    let f = found.clone();
    let list = List::new(&[(&tr("name"), 220.0), (&tr("size"), 80.0), (&tr("date"), 130.0), (&tr("location"), 300.0)], false, move |r, c| {
        f.borrow().get(r).map(|(l, e)| match c {
            0 => e.name.clone(),
            1 => if e.dir { "<DIR>".into() } else { e.size.map(|s| util::size_column(s, true)).unwrap_or_default() },
            2 => e.mtime.map(|d| util::format_date(d, &app::prefs(|p| p.date_format.clone()))).unwrap_or_default(),
            _ => l.parent().map(|p| p.display()).unwrap_or_default(),
        }).unwrap_or_default()
    });
    let (name, path, words) = (text_field("*"), text_field(&w.active().loc().display()), text_field(""));
    name.setToolTip(Some(&ns(&k("wildcards"))));
    let c = |s: &str, on: bool| check_box(&k(s), on);
    let (case, re, tcase, tre) = (c("case_sensitive", false), c("matches_regexp", false), c("text_case_sensitive", false), c("text_matches_regexp", false));
    let (sub, arch, hid, sym) = (c("search_in_subfolders", true), c("search_in_archives", false), c("search_in_hidden_files", false), c("search_in_symlinks", false));
    let (ff, fa, fh, fs) = (c("search_for_folders", true), c("search_for_archives", true), c("search_for_hidden_files", false), c("search_for_symlinks", true));
    let (depth, min, max) = (text_field(""), text_field(""), text_field(""));
    depth.setPlaceholderString(Some(&ns(&k("unlimited_depth"))));
    min.setPlaceholderString(Some(&ns("10 MB")));
    let status = label("");
    let stop: Rc<RefCell<Option<Arc<AtomicBool>>>> = Default::default();

    let go = {
        let (win, found, list, status, stop) = (Rc::downgrade(w), found.clone(), list.clone(), status.clone(), stop.clone());
        let (name, path, words) = (name.clone(), path.clone(), words.clone());
        let (case, re, tcase, tre) = (case.clone(), re.clone(), tcase.clone(), tre.clone());
        let (sub, arch, hid, sym) = (sub.clone(), arch.clone(), hid.clone(), sym.clone());
        let (ff, fa, fh, fs) = (ff.clone(), fa.clone(), fh.clone(), fs.clone());
        let (depth, min, max) = (depth.clone(), min.clone(), max.clone());
        move || {
            if let Some(s) = stop.borrow_mut().take() {
                // The running search ends and reports so itself.
                return s.store(true, Relaxed);
            }
            let (Ok(min_size), Ok(max_size)) = (number(&min), number(&max)) else {
                return form::error(&tr("error"), &tr("search_dialog.size_error"));
            };
            let q = crate::search::Query {
                name: if text(&name).is_empty() { "*".into() } else { text(&name) },
                case: on(&case), regex: on(&re), text: text(&words), text_case: on(&tcase), text_regex: on(&tre), in_subfolders: on(&sub), in_archives: on(&arch),
                in_hidden: on(&hid), in_symlinks: on(&sym), for_folders: on(&ff), for_archives: on(&fa), for_hidden: on(&fh), for_symlinks: on(&fs),
                depth: text(&depth).trim().parse().unwrap_or(0), min_size, max_size,
            };
            let q = if re_all(&q) { crate::search::Query { name: ".*".into(), ..q } } else { q };
            found.borrow_mut().clear();
            list.reload(0);
            status.setStringValue(&ns(&tr("loading")));
            let flag = Arc::new(AtomicBool::new(false));
            *stop.borrow_mut() = Some(flag.clone());
            let base = win.upgrade().map(|w| w.active().loc());
            let p = text(&path);
            let hits: Arc<std::sync::Mutex<Vec<Item>>> = Default::default();
            // Results are collected on the side and shown a few times a second.
            let timer = {
                let (hits, found, list, status) = (hits.clone(), found.clone(), list.clone(), status.clone());
                every(0.3, move || {
                    let new = std::mem::take(&mut *hits.lock().unwrap());
                    if !new.is_empty() {
                        found.borrow_mut().extend(new);
                        let n = found.borrow().len();
                        list.reload(n);
                        status.setStringValue(&ns(&format!("{} {}", tr("loading"), fmt("nb_files", &[&n.to_string()]))));
                    }
                })
            };
            let (h, fl) = (hits, flag.clone());
            let (stop, found, status) = (stop.clone(), found.clone(), status.clone());
            spawn(move || {
                let root = match base {
                    Some(b) if b.display() == p => b,
                    _ => vfs::resolve(&p).map_err(|e| e.to_string())?,
                };
                crate::search::run(&root, q, &fl, |v| h.lock().unwrap().extend(v))
            }, move |r| {
                timer.fire();
                timer.invalidate();
                // Unless a new search has started since.
                if stop.borrow().as_ref().is_none_or(|s| Arc::ptr_eq(s, &flag)) {
                    stop.borrow_mut().take();
                    let n = found.borrow().len();
                    status.setStringValue(&ns(&fmt("nb_files", &[&n.to_string()])));
                }
                if let Err(e) = r {
                    form::error(&tr("error"), &e)
                }
            });
        }
    };
    let go = Rc::new(go);
    let g = go.clone();
    let start = button(&format!("{} / {}", tr("find"), tr("stop")), move |_| g());
    let show = {
        let (win, found) = (Rc::downgrade(w), found.clone());
        Rc::new(move |r: usize| {
            let hit = found.borrow().get(r).cloned();
            if let (Some(w), Some((l, e))) = (win.upgrade(), hit)
                && let Some(d) = l.parent()
            {
                w.active().go_select(d, &e.name);
                w.window.makeKeyAndOrderFront(None);
            }
        })
    };
    let s = show.clone();
    list.on_double(move |r| s(r));
    let (l, s) = (list.clone(), show.clone());
    let goto = button(&tr("go_to"), move |_| {
        if let Some(r) = l.selected() {
            s(r)
        }
    });
    let act = |f: fn(Loc)| {
        let (l, found) = (list.clone(), found.clone());
        move || {
            let i = l.selected().and_then(|r| found.borrow().get(r).cloned());
            if let Some((l, _)) = i.filter(|i| !i.1.dir) {
                f(l)
            }
        }
    };
    let (v, e, v2, e2) = (act(viewer::view), act(viewer::edit), act(viewer::view), act(viewer::edit));
    let (bv, be) = (button(&tr("view"), move |_| v()), button(&tr("edit"), move |_| e()));
    let win = dialog(&tr("find"), (860.0, 620.0), vec![
        vec![(&k("search_files"), view(&name), 1.0), ("", view(&case), 130.0), ("", view(&re), 150.0)],
        vec![(&k("search_text"), view(&words), 1.0), ("", view(&tcase), 130.0), ("", view(&tre), 150.0)],
        vec![(&k("search_path"), view(&path), 1.0)],
        vec![("", view(&sub), 0.25), ("", view(&arch), 0.25), ("", view(&hid), 0.25), ("", view(&sym), 0.25)],
        vec![("", view(&ff), 0.25), ("", view(&fa), 0.25), ("", view(&fh), 0.25), ("", view(&fs), 0.25)],
        vec![(&k("search_depth"), view(&depth), 90.0), (&format!("{} ≥", k("size")), view(&min), 90.0), ("≤", view(&max), 90.0)],
    ], Some(&list), &status, vec![bv, be, goto, start]);
    win.setInitialFirstResponder(Some(&name));
    let st = stop.clone();
    let l = list.clone();
    app::show(&win, move |k| {
        let in_list = l.table.window().and_then(|w| w.firstResponder()).is_some_and(|r| same(&l.table, &r));
        match k {
            "ENTER" if in_list => {
                if let Some(r) = l.selected() {
                    show(r)
                }
            }
            "F3" => v2(),
            "F4" => e2(),
            _ => return false,
        }
        true
    }, || true, move || {
        if let Some(s) = st.borrow_mut().take() {
            s.store(true, Relaxed)
        }
    });
    for f in [&name, &words, &path, &depth, &min, &max] {
        let g = go.clone();
        // Return in any field starts the search.
        on_enter(f, move || g());
    }
    win.makeFirstResponder(Some(&name));
}
fn re_all(q: &crate::search::Query) -> bool {
    q.regex && q.name == "*"
}
/// Runs `f` when Return is pressed in the field.
fn on_enter(f: &NSTextField, run: impl Fn() + 'static) {
    on_click(f, move |_| run());
    if let Some(c) = f.cell() {
        c.setSendsActionOnEndEditing(false);
    }
}

// ---- batch rename ----

pub fn batch_rename(w: &Rc<Win>) {
    let p = w.active();
    let dir = p.loc();
    let files: Vec<Entry> = p.selected().into_iter().map(|i| i.1).collect();
    if files.is_empty() || !dir.fs.writable() {
        return beep();
    }
    let others: Vec<String> = p.entries().into_iter().map(|e| e.name).collect();
    let k = |s: &str| tr(&format!("batch_rename_dialog.{s}"));
    let files = Rc::new(files);
    let new: Rc<RefCell<(Vec<String>, Vec<Option<&'static str>>)>> = Default::default();
    let (f, n) = (files.clone(), new.clone());
    let list = List::new(&[(&k("old_name"), 330.0), (&k("new_name"), 330.0)], false, move |r, c| {
        if c == 0 { f[r].name.clone() } else { n.borrow().0.get(r).cloned().unwrap_or_default() }
    });
    let n = new.clone();
    list.tint(move |r, c| (c == 1 && n.borrow().1.get(r).is_some_and(|p| p.is_some())).then(NSColor::systemRedColor));
    let o = rename::Options::default();
    let (mask, from, to) = (text_field(&o.mask), text_field(""), text_field(""));
    mask.setToolTip(Some(&ns("[N] name   [N2-5] characters 2 to 5   [N-3-] last 3   [E] extension   [P] parent folder   [C] counter   [YMD] [hms] date and time")));
    let re = check_box(&tr("file_selection_dialog.matches_regexp"), false);
    let cases = [("no_change", Case::Unchanged), ("lower_case", Case::Lower), ("upper_case", Case::Upper), ("first_upper", Case::FirstUpper), ("word", Case::WordUpper)];
    let case = popup(&cases.map(|c| k(c.0)), 0);
    let (start, step, digits) = (text_field("1"), text_field("1"), popup(&["1", "2", "3", "4", "5"], 0));
    let status = label("");
    let update = {
        let (mask, from, to, re, case, start, step, digits) = (mask.clone(), from.clone(), to.clone(), re.clone(), case.clone(), start.clone(), step.clone(), digits.clone());
        let (list, status, files, new, parent) = (list.clone(), status.clone(), files.clone(), new.clone(), dir.name());
        Rc::new(move || -> bool {
            let o = rename::Options {
                mask: text(&mask), search: text(&from), replace: text(&to), regex: on(&re), case: cases[case.indexOfSelectedItem().max(0) as usize].1,
                start: text(&start).trim().parse().unwrap_or(1), step: text(&step).trim().parse().unwrap_or(1), digits: digits.indexOfSelectedItem().max(0) as usize + 1,
            };
            match rename::preview(&files, &parent, &o) {
                Err(e) => {
                    status.setStringValue(&ns(&e));
                    false
                }
                Ok(v) => {
                    let bad = rename::problems(&files, &v, &others);
                    let ok = bad.iter().all(|b| b.is_none());
                    let changed = files.iter().zip(&v).filter(|(e, n)| e.name != **n).count();
                    status.setStringValue(&ns(&bad.iter().flatten().next().map_or_else(|| fmt("nb_files", &[&changed.to_string()]), |b| format!("{}: {b}", tr("error")))));
                    *new.borrow_mut() = (v, bad);
                    list.reload(files.len());
                    ok && changed > 0
                }
            }
        })
    };
    for f in [&mask, &from, &to, &start, &step] {
        let u = update.clone();
        on_change(f, move || {
            u();
        });
    }
    for c in [&*re as &NSControl, &case, &digits] {
        let u = update.clone();
        on_click(c, move |_| {
            u();
        });
    }
    let holder: Rc<RefCell<Option<Retained<NSWindow>>>> = Default::default();
    let (u, h, me) = (update.clone(), holder.clone(), Rc::downgrade(w));
    let ok = button(&tr("rename"), move |_| {
        if !u() {
            return beep();
        }
        let pairs: Vec<(String, String)> = files.iter().map(|e| e.name.clone()).zip(new.borrow().0.clone()).filter(|(a, b)| a != b).collect();
        let (dir, me) = (dir.clone(), me.clone());
        let w = h.borrow_mut().take();
        if let Some(w) = w {
            w.close();
        }
        job::run(&tr("rename"), move |j| j.batch_rename(&dir, pairs), move |_| {
            if let Some(w) = me.upgrade() {
                w.reload_all()
            }
        });
    });
    let win = dialog(tr("BatchRename.label").trim_end_matches("..."), (720.0, 520.0), vec![
        vec![(&k("mask"), view(&mask), 1.0)],
        vec![(&k("search_for"), view(&from), 0.5), (&k("replace_with"), view(&to), 0.5), ("", view(&re), 150.0)],
        vec![(&k("upper_lower_case"), view(&case), 180.0), (&k("start_at"), view(&start), 50.0), (&k("step_by"), view(&step), 50.0), (&k("format"), view(&digits), 60.0)],
    ], Some(&list), &status, vec![ok]);
    *holder.borrow_mut() = Some(win.clone());
    app::show(&win, |_| false, || true, move || drop(holder.borrow_mut().take()));
    win.makeFirstResponder(Some(&mask));
    update();
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Rc<dyn Fn()>>>]
    #[name = "MuFieldWatch"]
    struct FieldWatch;
    unsafe impl NSObjectProtocol for FieldWatch {}
    unsafe impl NSControlTextEditingDelegate for FieldWatch {
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _n: &NSNotification) {
            let f = self.ivars().borrow().clone();
            if let Some(f) = f {
                f()
            }
        }
    }
    unsafe impl NSTextFieldDelegate for FieldWatch {}
);
pub fn unwatch(f: &NSTextField) {
    if let Some(d) = f.delegate()
        && let Some(w) = AsRef::<AnyObject>::as_ref(&*d).downcast_ref::<FieldWatch>()
    {
        drop(w.ivars().take());
    }
}
/// Does what typing would: AppKit says nothing when a program sets the text.
pub fn changed(f: &NSTextField) {
    let run = f.delegate().and_then(|d| AsRef::<AnyObject>::as_ref(&*d).downcast_ref::<FieldWatch>().and_then(|w| w.ivars().borrow().clone()));
    if let Some(run) = run {
        run()
    }
}
pub fn on_change(f: &NSTextField, run: impl Fn() + 'static) {
    let d = FieldWatch::alloc(mtm()).set_ivars(RefCell::new(Some(Rc::new(run))));
    let d: Retained<FieldWatch> = unsafe { msg_send![super(d), init] };
    unsafe { f.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*d))) };
    keep(f, &d);
}

// ---- properties and checksum ----

pub fn properties(p: &Rc<Panel>) {
    let mut items = p.selected();
    if items.is_empty() {
        let l = p.loc();
        items = vec![(l.clone(), Entry::new(l.name(), true))];
    }
    let mut rows: Vec<(String, String)> = vec![];
    let title = if let [(l, e)] = &items[..] {
        rows.push((tr("name"), e.name.clone()));
        rows.push((tr("location"), l.parent().unwrap_or(l.clone()).display()));
        if let Some(d) = e.mtime {
            rows.push((tr("date"), util::format_date(d, "%Y-%m-%d %H:%M:%S")));
        }
        if let Some(m) = e.mode {
            rows.push((tr("permissions"), format!("{}  ({m:03o})", e.perm_string())));
        }
        if let Some(o) = &e.owner {
            rows.push((tr("owner"), format!("{o} / {}", e.group.as_deref().unwrap_or(""))));
        }
        if let Some(t) = p.link_target().filter(|_| e.link) {
            rows.push(("→".into(), t));
        }
        e.name.clone()
    } else {
        rows.push((tr("location"), p.loc().display()));
        fmt("nb_files", &[&items.len().to_string()])
    };
    rows.insert(rows.len().min(2), (tr("properties_dialog.contents"), tr("properties_dialog.calculating")));
    rows.insert(rows.len().min(3), (tr("size"), tr("properties_dialog.calculating")));
    let at = rows.iter().position(|r| r.1 == tr("properties_dialog.calculating")).unwrap();
    let rows = Rc::new(RefCell::new(rows));
    let r = rows.clone();
    let list = List::new(&[("", 120.0), ("", 300.0)], false, move |i, c| if c == 0 { r.borrow()[i].0.clone() } else { r.borrow()[i].1.clone() });
    list.reload(rows.borrow().len());
    let r = rows.clone();
    let copy = button(&tr("copy"), move |_| copy_text(&r.borrow().iter().map(|r| format!("{}: {}", r.0, r.1)).collect::<Vec<_>>().join("\n")));
    let win = dialog(&fmt("properties_dialog.file_properties", &[&title]), (480.0, 280.0), vec![], Some(&list), &label(""), vec![copy]);
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    app::show(&win, |_| false, || true, move || s.store(true, Relaxed));
    // Counting a big tree takes a while: show how far it is.
    let now: Arc<std::sync::Mutex<(u64, u64, u64)>> = Default::default();
    let put = move |(files, dirs, size): (u64, u64, u64)| {
        let mut r = rows.borrow_mut();
        r[at].1 = format!("{}, {}", fmt("nb_files", &[&util::thousands(files)]), fmt("nb_folders", &[&util::thousands(dirs)]));
        r[at + 1].1 = format!("{}  ({} {})", util::size_short(size), util::thousands(size), tr("search_dialog.size_unit.bytes"));
        drop(r);
        let n = list.selected();
        list.reload(rows.borrow().len());
        if let Some(n) = n {
            list.select(n)
        }
    };
    let put = Rc::new(put);
    let (n, q) = (now.clone(), put.clone());
    let timer = every(0.4, move || q(*n.lock().unwrap()));
    spawn(move || measure(&items, &stop, &mut |a, b, c| *now.lock().unwrap() = (a, b, c)), move |t| {
        timer.invalidate();
        put(t)
    });
}

pub fn checksum(p: &Rc<Panel>) {
    let items: Vec<Item> = p.selected().into_iter().filter(|i| !i.1.dir).collect();
    if items.is_empty() {
        return beep();
    }
    let names: Vec<String> = Algo::ALL.iter().map(|a| a.1.into()).collect();
    let Some(v) = form(tr("CalculateChecksum.label").trim_end_matches("..."), &fmt("nb_files", &[&items.len().to_string()]), &[Field::Choice(&tr("calculate_checksum_dialog.checksum_algorithm"), names, 5)], &tr("ok")) else { return };
    let (algo, name) = Algo::ALL[v[0].pick()];
    let rows: Rc<Vec<String>> = Rc::new(items.iter().map(|i| i.1.name.clone()).collect());
    let sums: Rc<RefCell<Vec<String>>> = Default::default();
    let (r, s) = (rows.clone(), sums.clone());
    let list = List::new(&[(&tr("name"), 200.0), (name, 460.0)], false, move |i, c| if c == 0 { r[i].clone() } else { s.borrow().get(i).cloned().unwrap_or_else(|| "…".into()) });
    list.reload(rows.len());
    let expect = text_field("");
    expect.setPlaceholderString(Some(&ns("Paste a checksum here to compare")));
    let status = label("");
    let compare = {
        let (e, s, st) = (expect.clone(), sums.clone(), status.clone());
        Rc::new(move || {
            let want = text(&e).trim().to_lowercase();
            let hit = s.borrow().iter().any(|x| x.to_lowercase() == want);
            st.setStringValue(&ns(if want.is_empty() { "" } else if hit { "✓ match" } else { "✗ no match" }));
        })
    };
    let c = compare.clone();
    on_change(&expect, move || c());
    // The format of shasum and md5sum, so their -c option can check it.
    let lines = {
        let (r, s) = (rows.clone(), sums.clone());
        Rc::new(move || r.iter().zip(s.borrow().iter()).map(|(n, h)| format!("{h}  {n}\n")).collect::<String>())
    };
    let l = lines.clone();
    let copy = button(&tr("copy"), move |_| copy_text(l().trim_end()));
    let (dir, me, n) = (p.loc(), Rc::downgrade(p), sums.clone());
    let total = rows.len();
    let ext = name.to_lowercase().replace('-', "");
    let file = if total == 1 { format!("{}.{ext}", rows[0]) } else { format!("{ext}sums.txt") };
    let save = button(tr("file_editor.save_as").as_str(), move |_| {
        if n.borrow().len() < total {
            return beep();
        }
        let Some(v) = form(&tr("save"), &dir.display(), &[Field::Text(&tr("name"), &file, None)], &tr("save")) else { return };
        let (t, text, me) = (dir.join(v[0].text()), lines(), me.clone());
        spawn(move || {
            if t.lookup()?.is_some() {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            let _one = crate::jobs::hold(&t);
            t.write_all(text.as_bytes()).inspect_err(|_| t.fs.discard())
        }, move |r| {
            if let Err(e) = r {
                form::show_io(&tr("error"), &e)
            }
            if let Some(p) = me.upgrade() {
                p.reload()
            }
        });
    });
    let win = dialog(name, (720.0, 320.0), vec![vec![("=", view(&expect), 1.0)]], Some(&list), &status, vec![copy, save]);
    let ctl = Arc::new(Ctl::default());
    let c = ctl.clone();
    app::show(&win, |_| false, || true, move || c.cancel.store(true, Relaxed));
    std::thread::spawn({
        let ui = Parcel(Some((sums, list, compare)));
        let ui = Arc::new(std::sync::Mutex::new(Some(ui)));
        move || {
            for (l, _) in items {
                let h = digest(&ctl, &l, algo).unwrap_or_else(|e| format!("{}: {e}", tr("error")));
                if ctl.cancelled() {
                    break;
                }
                let ui = ui.clone();
                on_main(move || {
                    let g = ui.lock().unwrap();
                    if let Some((sums, list, compare)) = g.as_ref().and_then(|p| p.0.as_ref()) {
                        sums.borrow_mut().push(h);
                        list.reload(total);
                        compare();
                    }
                });
            }
            // Dropping AppKit objects belongs on the main thread.
            on_main(move || drop(ui.lock().unwrap().take().map(Parcel::open)));
        }
    });
}
// ---- servers ----

struct Proto {
    name: &'static str,
    scheme: &'static str,
    host: &'static str,
    user: &'static str,
    password: &'static str,
    port: &'static str,
    /// option key, label, secret
    opts: &'static [(&'static str, &'static str, bool)],
}
const PROTOS: [Proto; 15] = [
    Proto { name: "SFTP (SSH)", scheme: "sftp", host: "Server", user: "Username", password: "Password", port: "22", opts: &[("key", "Private key file", false), ("passphrase", "Key passphrase", true)] },
    Proto { name: "FTP", scheme: "ftp", host: "Server", user: "Username", password: "Password", port: "21", opts: &[("passive", "Passive mode (true/false)", false)] },
    Proto { name: "FTPS", scheme: "ftps", host: "Server", user: "Username", password: "Password", port: "21", opts: &[("passive", "Passive mode (true/false)", false)] },
    Proto { name: "SMB (Windows share)", scheme: "smb", host: "Server", user: "Username", password: "Password", port: "", opts: &[] },
    Proto { name: "NFS", scheme: "nfs", host: "Server", user: "", password: "", port: "", opts: &[] },
    Proto { name: "AFP", scheme: "afp", host: "Server", user: "Username", password: "Password", port: "", opts: &[] },
    Proto { name: "WebDAV", scheme: "webdav", host: "Server", user: "Username", password: "Password", port: "80", opts: &[] },
    Proto { name: "WebDAV (HTTPS)", scheme: "webdavs", host: "Server", user: "Username", password: "Password", port: "443", opts: &[] },
    Proto { name: "HTTPS (read only)", scheme: "https", host: "Server", user: "Username", password: "Password", port: "443", opts: &[] },
    Proto { name: "Amazon S3", scheme: "s3", host: "Bucket", user: "Access key", password: "Secret key", port: "", opts: &[("region", "Region", false), ("endpoint", "Endpoint (optional)", false)] },
    Proto { name: "Google Cloud Storage", scheme: "gcs", host: "Bucket", user: "", password: "", port: "", opts: &[("credential", "Service account JSON, Base64", true), ("credential_path", "or: path to the JSON file", false)] },
    Proto { name: "Azure Blob Storage", scheme: "azblob", host: "Container", user: "Account", password: "Account key", port: "", opts: &[("endpoint", "Endpoint", false)] },
    Proto { name: "Google Drive", scheme: "gdrive", host: "", user: "", password: "", port: "", opts: &[("client_id", "Client ID", false), ("client_secret", "Client secret", true), ("refresh_token", "Refresh token", true), ("access_token", "or: access token", true)] },
    Proto { name: "Dropbox", scheme: "dropbox", host: "", user: "", password: "", port: "", opts: &[("client_id", "App key", false), ("client_secret", "App secret", true), ("refresh_token", "Refresh token", true), ("access_token", "or: access token", true)] },
    Proto { name: "OneDrive", scheme: "onedrive", host: "", user: "", password: "", port: "", opts: &[("client_id", "Client ID", false), ("client_secret", "Client secret", true), ("refresh_token", "Refresh token", true), ("access_token", "or: access token", true)] },
];

pub fn connect(w: &Rc<Win>) {
    thread_local!(static LAST: Cell<usize> = const { Cell::new(0) });
    let k = |s: &str| tr(&format!("server_connect_dialog.{s}"));
    let names = PROTOS.iter().map(|p| p.name.to_string()).collect();
    let title = tr("ConnectToServer.label");
    let title = title.trim_end_matches("...");
    let v = form(title, "", &[Field::Choice(&k("protocol"), names, LAST.get()), Field::Text(&format!("{} / URL", tr("or")), "", None)], &k("connect"));
    let Some(v) = v else { return };
    if !v[1].text().trim().is_empty() {
        return w.active().go_text(v[1].text());
    }
    LAST.set(v[0].pick());
    let p = &PROTOS[v[0].pick()];
    let mut f = vec![];
    if !p.host.is_empty() {
        f.push(Field::Text(p.host, "", None));
    }
    if !p.port.is_empty() {
        f.push(Field::Text("Port", p.port, None));
    }
    if !p.user.is_empty() {
        f.push(Field::Text(p.user, "", None));
    }
    if !p.password.is_empty() {
        f.push(Field::Secret(p.password, ""));
    }
    for (_, l, secret) in p.opts {
        f.push(if *secret { Field::Secret(l, "") } else { Field::Text(l, "", None) });
    }
    let dir = if matches!(p.scheme, "smb" | "afp") { "Share / folder".into() } else { k("initial_dir") };
    f.push(Field::Text(&dir, "", None));
    f.push(Field::Check("Save in Keychain", false));
    let Some(v) = form(p.name, "", &f, &k("connect")) else { return };
    let mut v = v.into_iter();
    let mut next = |have: bool| if have { v.next().map(|v| v.text().trim().to_string()).unwrap_or_default() } else { String::new() };
    let host = next(!p.host.is_empty());
    let port = next(!p.port.is_empty());
    let user = next(!p.user.is_empty());
    let password = next(!p.password.is_empty());
    let mut opts: Vec<(String, String)> = p.opts.iter().map(|o| (o.0.to_string(), next(true))).filter(|o| !o.1.is_empty()).collect();
    let path = next(true);
    let save = v.next().is_some_and(|v| v.on());
    // Drives have no host; the name keeps the URL well-formed.
    let host = if p.host.is_empty() { p.scheme.to_string() } else { host };
    if host.is_empty() {
        return form::error(title, p.host);
    }
    if let Some(o) = opts.iter_mut().find(|o| o.0 == "key") {
        o.1 = o.1.replacen('~', &vfs::home(), if o.1.starts_with('~') { 1 } else { 0 });
    }
    let port = port.parse().ok().filter(|_| port != p.port);
    let path = if path.is_empty() || path.starts_with('/') { path } else { format!("/{path}") };
    let u = Url { scheme: p.scheme.into(), user, password, host, port, path, opts };
    if save
        && let Err(e) = conf::save_credentials(&u)
    {
        form::show_io(&tr("error"), &e)
    }
    w.active().go_text(&u.with_secrets());
}
pub fn connections(w: &Rc<Win>) {
    let items: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(vfs::connections()));
    let i = items.clone();
    let list = List::new(&[("", 400.0)], false, move |r, _| i.borrow()[r].clone());
    list.reload(items.borrow().len());
    let (l, i) = (list.clone(), items.clone());
    let off = button(&tr("server_connections_dialog.disconnect"), move |_| {
        if let Some(r) = l.selected() {
            vfs::disconnect(&i.borrow()[r]);
            *i.borrow_mut() = vfs::connections();
            l.reload(i.borrow().len());
        }
    });
    let (l, i, me) = (list.clone(), items.clone(), Rc::downgrade(w));
    let go = button(&tr("go_to"), move |_| {
        if let (Some(r), Some(w)) = (l.selected(), me.upgrade()) {
            w.active().go_text(&i.borrow()[r])
        }
    });
    let n = if items.borrow().is_empty() { "-" } else { "" };
    let win = dialog(tr("ShowServerConnections.label").trim_end_matches("..."), (460.0, 260.0), vec![], Some(&list), &label(n), vec![go, off]);
    app::show(&win, |_| false, || true, || {});
}
pub fn edit_credentials(w: &Rc<Win>) {
    let items: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(conf::servers()));
    let i = items.clone();
    let list = List::new(&[("", 400.0)], false, move |r, _| i.borrow()[r].clone());
    list.reload(items.borrow().len());
    let (l, i) = (list.clone(), items.clone());
    let del = button(&tr("remove"), move |_| {
        if let Some(r) = l.selected() {
            if let Err(e) = conf::forget_credentials(&i.borrow()[r]) {
                form::show_io(&tr("error"), &e)
            }
            *i.borrow_mut() = conf::servers();
            l.reload(i.borrow().len());
        }
    });
    let (l, i, me) = (list.clone(), items.clone(), Rc::downgrade(w));
    let go = button(&tr("go_to"), move |_| {
        if let (Some(r), Some(w)) = (l.selected(), me.upgrade()) {
            w.active().go_text(&i.borrow()[r])
        }
    });
    let win = dialog(tr("EditCredentials.label").trim_end_matches("..."), (460.0, 260.0), vec![], Some(&list), &label("Passwords are in the Keychain."), vec![del, go]);
    app::show(&win, |_| false, || true, || {});
}

// ---- bookmarks ----

pub fn edit_bookmarks() {
    let items = Rc::new(RefCell::new(app::bookmarks()));
    // Saves each change, and takes in what was added in a main window meanwhile.
    let save = {
        let (items, last) = (items.clone(), RefCell::new(app::bookmarks()));
        Rc::new(move || {
            let new: Vec<_> = app::bookmarks().into_iter().filter(|b| !last.borrow().contains(b)).collect();
            items.borrow_mut().extend(new);
            *last.borrow_mut() = items.borrow().clone();
            app::set_bookmarks(items.borrow().clone());
        })
    };
    let i = items.clone();
    let list = List::new(&[(&tr("name"), 160.0), (&tr("location"), 320.0)], false, move |r, c| {
        let b = &i.borrow()[r];
        if c == 0 { b.name.clone() } else { b.location.clone() }
    });
    list.reload(items.borrow().len());
    let (name, location) = (text_field(""), text_field(""));
    let (i, n, l) = (items.clone(), name.clone(), location.clone());
    list.on_select(move |r| {
        let b = r.and_then(|r| i.borrow().get(r).cloned()).unwrap_or(Bookmark { name: "".into(), location: "".into() });
        n.setStringValue(&ns(&b.name));
        l.setStringValue(&ns(&b.location));
    });
    for (f, is_name) in [(&name, true), (&location, false)] {
        let (i, l, me, save) = (items.clone(), list.clone(), f.clone(), save.clone());
        on_change(f, move || {
            let Some(r) = l.selected() else { return };
            let s = text(&me);
            if is_name { i.borrow_mut()[r].name = s } else { i.borrow_mut()[r].location = s }
            save();
            l.table.reloadDataForRowIndexes_columnIndexes(&NSIndexSet::indexSetWithIndex(r), &NSIndexSet::indexSetWithIndexesInRange(NSRange::new(0, 2)));
        });
    }
    // Each edit takes the list and the selected row, and says which row to select next.
    let edit = |f: fn(&mut Vec<Bookmark>, Option<usize>) -> Option<usize>| {
        let (i, l, save) = (items.clone(), list.clone(), save.clone());
        move |_: &AnyObject| {
            let r = f(&mut i.borrow_mut(), l.selected());
            save();
            let n = i.borrow().len();
            l.reload(n);
            if let Some(r) = r.filter(|r| *r < n) {
                l.select(r)
            }
        }
    };
    let new = button(&tr("edit_bookmarks_dialog.new"), edit(|v, _| {
        v.push(Bookmark { name: tr("untitled"), location: vfs::home() });
        Some(v.len() - 1)
    }));
    let dup = button(&tr("duplicate"), edit(|v, r| {
        let r = r?;
        v.insert(r + 1, v[r].clone());
        Some(r + 1)
    }));
    let del = button(&tr("remove"), edit(|v, r| {
        v.remove(r?);
        r
    }));
    let up = button("↑", edit(|v, r| {
        let r = r.filter(|r| *r > 0)?;
        v.swap(r, r - 1);
        Some(r - 1)
    }));
    let down = button("↓", edit(|v, r| {
        let r = r.filter(|r| r + 1 < v.len())?;
        v.swap(r, r + 1);
        Some(r + 1)
    }));
    up.setToolTip(Some(&ns(&tr("sortable_list.move_up"))));
    down.setToolTip(Some(&ns(&tr("sortable_list.move_down"))));
    let win = dialog(tr("EditBookmarks.label").trim_end_matches("..."), (600.0, 400.0), vec![
        vec![(&tr("name"), view(&name), 0.35), (&tr("location"), view(&location), 0.65)],
    ], Some(&list), &label(""), vec![up, down, dup, del, new]);
    app::show(&win, |_| false, || true, || {});
}

// ---- shortcuts ----

pub fn shortcuts() {
    let order: Vec<Action> = Category::ALL.iter().flat_map(|c| Action::ALL.iter().copied().filter(|a| a.category() == c.0)).collect();
    let shown: Rc<RefCell<Vec<Action>>> = Rc::new(RefCell::new(order.clone()));
    let s = shown.clone();
    let list = List::new(&[(&tr("shortcuts_table.action_description"), 280.0), (&tr("shortcuts_table.shortcut"), 130.0), (&tr("shortcuts_table.alternate_shortcut"), 130.0), ("", 120.0)], false, move |r, c| {
        let a = s.borrow()[r];
        match c {
            0 => a.label(),
            1 | 2 => app::keymap(|m| actions::pretty(m.keys(a)[c - 1])),
            _ => Category::ALL.iter().find(|x| x.0 == a.category()).map(|x| tr(x.1)).unwrap_or_default(),
        }
    });
    list.reload(order.len());
    let filter = text_field("");
    let status = label("");
    let (l, s, f) = (list.clone(), shown.clone(), filter.clone());
    on_change(&filter, move || {
        let t = text(&f).to_lowercase();
        *s.borrow_mut() = order.iter().copied().filter(|a| a.label().to_lowercase().contains(&t)).collect();
        l.reload(s.borrow().len());
    });
    // While set, the next key press becomes the shortcut (action, main or alternate).
    let wait: Rc<Cell<Option<(Action, usize)>>> = Default::default();
    let record = |which: usize| {
        let (l, s, w, st) = (list.clone(), shown.clone(), wait.clone(), status.clone());
        move |_: &AnyObject| {
            if let Some(r) = l.selected() {
                w.set(Some((s.borrow()[r], which)));
                st.setStringValue(&ns(&format!("{} — {}", s.borrow()[r].label(), tr("shortcuts_table.type_in_a_shortcut"))));
                if let Some(w) = l.table.window() {
                    w.makeFirstResponder(Some(&l.table));
                }
            }
        }
    };
    let b1 = button(&tr("shortcuts_table.shortcut"), record(0));
    let b2 = button(&tr("shortcuts_table.alternate_shortcut"), record(1));
    let r1 = record(0);
    list.on_double(move |_| r1(&NSObject::new()));
    let set = |a: Action, keys: [String; 2]| {
        let (m, n) = a.default_keys();
        app::set_keys(|p| {
            if keys == [actions::normalize(m), actions::normalize(n)] { p.keys.remove(a.id()) } else { p.keys.insert(a.id().into(), keys) };
        })
    };
    let (l, s) = (list.clone(), shown.clone());
    let clear = button(&tr("remove"), move |_| {
        if let Some(r) = l.selected() {
            set(s.borrow()[r], Default::default());
            l.reload(s.borrow().len());
            l.select(r);
        }
    });
    let (l, s) = (list.clone(), shown.clone());
    let reset = button(&tr("shortcuts_panel.restore_defaults"), move |_| {
        if form::confirm(&tr("shortcuts_panel.restore_defaults"), "", &tr("reset")) {
            app::set_keys(|p| p.keys.clear());
            l.reload(s.borrow().len());
        }
    });
    let win = dialog(&tr("shortcuts_panel.title"), (740.0, 560.0), vec![vec![(&tr("shortcuts_panel.filter"), view(&filter), 1.0)]], Some(&list), &status, vec![b1, b2, clear, reset]);
    app::show(&win, move |k| {
        let Some((a, i)) = wait.take() else { return false };
        status.setStringValue(&ns(""));
        if k == "ESCAPE" && a != Action::Stop {
            return true;
        }
        let other = app::keymap(|m| m.find(k)).filter(|o| *o != a);
        if let Some(o) = other {
            let (t, b) = (fmt("shortcuts_panel.already_assigned", &[&actions::pretty(k), &o.label()]), tr("replace"));
            if !form::confirm(&t, "", &b) {
                return true;
            }
            let mut keys = app::keymap(|m| m.keys(o).map(String::from));
            keys.iter_mut().filter(|x| *x == k).for_each(|x| x.clear());
            set(o, keys);
        }
        let mut keys = app::keymap(|m| m.keys(a).map(String::from));
        keys[i] = k.into();
        set(a, keys);
        let r = list.selected();
        list.reload(shown.borrow().len());
        if let Some(r) = r {
            list.select(r)
        }
        true
    }, || true, || {});
}
