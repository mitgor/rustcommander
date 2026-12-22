//! Runs a file job on its own thread, with a progress window and the questions it may have.
use super::*;
use crate::i18n::{fmt, tr};
use crate::jobs::{Answer, Conflict, Ctl, Job, JobUi, OnError, OnExists};
use crate::util;
use crate::vfs::{Entry, Loc};
use std::cell::Cell;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

/// Asks on the main thread and waits. `None` only when the app is going down.
fn ask_main<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    on_main(move || {
        let _ = tx.send(f());
    });
    rx.recv().ok()
}

struct Ui {
    title: String,
}
impl JobUi for Ui {
    fn collision(&self, kind: Conflict, src: (&Loc, &Entry), dst: (&Loc, Option<&Entry>)) -> Answer {
        let (src, dst) = ((src.0.clone(), src.1.clone()), (dst.0.clone(), dst.1.cloned()));
        let r = ask_main(move || {
            let name = dst.0.name();
            let can_resume = matches!((src.1.size, dst.1.as_ref().and_then(|d| d.size)), (Some(a), Some(b)) if b < a);
            let title = tr(match kind {
                Conflict::SameFile => "same_source_destination",
                Conflict::IntoItself => "source_parent_of_destination",
                Conflict::Exists => "file_exists_in_destination",
            });
            // First, and so what Return does: the answer that destroys nothing.
            let mut how = vec![("skip", OnExists::Skip)];
            if kind == Conflict::Exists {
                how.push(("overwrite", OnExists::Overwrite));
            }
            if kind != Conflict::IntoItself {
                how.push(("rename", OnExists::Rename));
            }
            let main = how.len();
            if kind == Conflict::Exists {
                how.extend([("overwrite_if_older", OnExists::OverwriteIfOlder), ("overwrite_if_size_differs", OnExists::OverwriteIfSizeDiffers)]);
                if can_resume {
                    how.push(("resume", OnExists::Resume));
                }
            }
            let names: Vec<String> = how.iter().map(|h| tr(h.0)).collect();
            let names: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
            loop {
                let (i, all) = dialog::collision(&title, (&src.0, &src.1), (&dst.0, dst.1.as_ref()), &names[..main], &names[main..]);
                match i.map(|i| how[i].1) {
                    None => return Answer::Cancel,
                    Some(OnExists::Rename) => {
                        let place = dst.0.parent().map(|l| l.display()).unwrap_or_default();
                        let n = dialog::name("pencil", &tr("rename"), &place, &tr("rename_dialog.new_name"), &name, Some(form::stem_len(&name, src.1.dir)), &tr("rename"), |n| {
                            (n.contains('/') || n == "." || n == "..").then(|| fmt("invalid_path", &[n]))
                        });
                        match n {
                            Some(n) => return Answer::RenameTo(n),
                            None => continue,
                        }
                    }
                    Some(how) => return Answer::Do { how, all },
                }
            }
        });
        r.unwrap_or(Answer::Cancel)
    }
    fn error(&self, message: &str, e: &io::Error) -> OnError {
        let (title, text) = (self.title.clone(), format!("{message}\n\n{e}"));
        let r = ask_main(move || form::ask(&title, &text, &[&tr("retry"), &tr("skip"), &tr("skip_all"), &tr("cancel")]));
        match r {
            Some(0) => OnError::Retry,
            Some(1) => OnError::Skip,
            Some(2) => OnError::SkipAll,
            _ => OnError::Cancel,
        }
    }
    fn password(&self, archive: &str) -> Option<String> {
        let a = archive.to_string();
        ask_main(move || form::archive_password(&a)).flatten()
    }
}

/// `done` gets the result once the job is over, on the main thread.
pub fn run<T: Send + 'static>(title: &str, work: impl FnOnce(&mut Job) -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let ctl = Arc::new(Ctl::default());
    let over = Rc::new(Cell::new(false));
    let win: Rc<RefCell<Option<Progress>>> = Default::default();
    app::count_jobs(1);
    // Quick jobs never show a window.
    show_later(title.to_string(), ctl.clone(), over.clone(), win.clone());
    let ui = Ui { title: title.into() };
    spawn(move || {
        let r = work(&mut Job::new(&ctl, &ui));
        (r, ctl.cancelled())
    }, move |(r, cancelled)| {
        over.set(true);
        app::count_jobs(-1);
        let p = win.borrow_mut().take();
        if let Some(p) = p {
            p.finish(cancelled);
        }
        done(r);
    });
}

/// Not on top of a question the job is asking: wait until that is answered.
fn show_later(title: String, ctl: Arc<Ctl>, over: Rc<Cell<bool>>, win: Rc<RefCell<Option<Progress>>>) {
    after(0.6, move || {
        if over.get() {
        } else if app::is_modal() {
            show_later(title, ctl, over, win)
        } else {
            *win.borrow_mut() = Some(Progress::open(&title, ctl))
        }
    });
}

struct Progress {
    win: Retained<NSWindow>,
    timer: Retained<NSTimer>,
    over: Rc<Cell<bool>>,
    head: Retained<NSTextField>,
    sign: Retained<NSImageView>,
    stop: Retained<NSButton>,
    pause: Retained<NSButton>,
    skip: Retained<NSButton>,
}
const LIMITS: [u64; 9] = [0, 100, 500, 1_000, 5_000, 10_000, 25_000, 50_000, 100_000];

fn bar() -> Retained<NSProgressIndicator> {
    let b = NSProgressIndicator::new(mtm());
    b.setIndeterminate(false);
    b.setMaxValue(1.0);
    b
}
impl Progress {
    fn open(title: &str, ctl: Arc<Ctl>) -> Progress {
        // On top the whole job, below it the file at hand.
        let (badge, sign) = dialog::badge("arrow.triangle.2.circlepath", &dialog::accent());
        let (name, time, stats, share) = (dialog::heading(title), dialog::caption(""), label(""), label(""));
        let (head, file_share) = (dialog::caption(""), dialog::caption(""));
        for t in [&share, &file_share] {
            t.setAlignment(NSTextAlignment::Right);
        }
        for t in [&time, &stats, &share, &file_share] {
            // Digits of equal width, so that the numbers do not dance.
            t.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(t.font().map_or(13.0, |f| f.pointSize()), unsafe { NSFontWeightRegular })));
        }
        let (one, all) = (bar(), bar());
        one.setControlSize(NSControlSize::Small);
        one.setAccessibilityLabel(Some(&ns("Current file")));
        all.setAccessibilityLabel(Some(&ns("Total")));
        let over = Rc::new(Cell::new(false));
        let c = ctl.clone();
        let pause = button(&tr("pause"), move |b| {
            let p = !c.paused.fetch_xor(true, Relaxed);
            if let Some(b) = b.downcast_ref::<NSButton>() {
                b.setTitle(&ns(&tr(if p { "resume" } else { "pause" })));
            }
        });
        let c = ctl.clone();
        let skip = button(&tr("skip"), move |_| c.skip_file.store(true, Relaxed));
        let c = ctl.clone();
        let o = over.clone();
        let holder: Rc<RefCell<Option<Retained<NSWindow>>>> = Default::default();
        let h = holder.clone();
        let stop = button(&tr("stop"), move |_| {
            if o.get() {
                // Closing empties the holder.
                let w = h.borrow().clone();
                if let Some(w) = w {
                    w.close()
                }
            } else {
                c.cancel.store(true, Relaxed)
            }
        });
        let keep_open = check_box(&tr("progress_dialog.close_when_finished"), app::prefs(|p| p.close_progress_when_done));
        on_click(&keep_open, |b| {
            let on = b.downcast_ref::<NSButton>().is_some_and(|b| b.state() == NSControlStateValueOn);
            app::set_prefs(|p| p.close_progress_when_done = on)
        });
        let names: Vec<String> = LIMITS.iter().map(|l| if *l == 0 { format!("{}: -", tr("progress_dialog.limit_speed")) } else { format!("{}/s", util::size_short(l * 1000)) }).collect();
        let limit = popup(&names, 0);
        limit.setAccessibilityLabel(Some(&ns(&tr("progress_dialog.limit_speed"))));
        let c = ctl.clone();
        on_click(&limit, move |b| {
            let i = b.downcast_ref::<NSPopUpButton>().map_or(0, |b| b.indexOfSelectedItem().max(0) as usize);
            c.limit.store(LIMITS[i] * 1000, Relaxed);
        });
        let root = Area::new(|_| {});
        let line = dialog::line();
        for v in [&*badge as &NSView, &name, &time, &all, &stats, &share, &head, &file_share, &one, &line, &keep_open, &limit, &pause, &skip, &stop] {
            root.addSubview(v);
        }
        const M: f64 = dialog::M;
        let w = dialog::W - 2.0 * M;
        badge.setFrame(rect(M, M, 40.0, 40.0));
        name.setFrame(rect(74.0, M + 1.0, w - 54.0, 20.0));
        time.setFrame(rect(74.0, M + 22.0, w - 54.0, 16.0));
        all.setFrame(rect(M, 74.0, w, 16.0));
        stats.setFrame(rect(M, 94.0, w - 60.0, 17.0));
        share.setFrame(rect(M + w - 60.0, 94.0, 60.0, 17.0));
        head.setFrame(rect(M, 126.0, w - 60.0, 15.0));
        file_share.setFrame(rect(M + w - 60.0, 126.0, 60.0, 15.0));
        one.setFrame(rect(M, 143.0, w, 10.0));
        line.setFrame(rect(M, 168.0, w, 1.0));
        keep_open.setFrame(rect(M, 183.0, w - 190.0, 20.0));
        limit.setFrame(rect(M + w - 180.0, 180.0, 180.0, 26.0));
        let mut x = M + w;
        for b in [&stop, &skip, &pause] {
            // "Pause" turns into "Resume", "Stop" into "Close".
            x -= (b.fittingSize().width + 12.0).max(104.0);
            b.setFrame(rect(x, 222.0, (b.fittingSize().width + 12.0).max(104.0), 28.0));
            x -= 8.0;
        }
        let win = window(title, dialog::W, 222.0 + 28.0 + M, &root);
        win.setAppearance(fitting_appearance("file_table/normal/background").as_deref());
        win.setStyleMask(win.styleMask() & !NSWindowStyleMask::Resizable);
        *holder.borrow_mut() = Some(win.clone());
        let (c, o, h) = (ctl.clone(), over.clone(), holder);
        app::show(&win, |_| false, || true, move || {
            if !o.get() {
                c.cancel.store(true, Relaxed);
            }
            h.borrow_mut().take();
        });
        let speed = Cell::new((std::time::Instant::now(), 0u64, 0f64));
        let hd = head.clone();
        let update = move || {
            let g = |a: &std::sync::atomic::AtomicU64| a.load(Relaxed);
            let (done, total) = (g(&ctl.bytes_done), g(&ctl.bytes_total));
            let (fd, ft) = (g(&ctl.files_done), g(&ctl.files_total));
            let cur = ctl.current.lock().unwrap().clone();
            hd.setStringValue(&ns(&if cur.is_empty() { tr("progress_dialog.starting") } else { fmt("progress_dialog.processing_file", &[&cur]) }));
            let part = |a: u64, b: u64| if b == 0 { 0.0 } else { (a as f64 / b as f64).min(1.0) };
            let percent = |p: f64| ns(&format!("{} %", (p * 100.0) as u32));
            let (p1, p) = (part(g(&ctl.file_done), g(&ctl.file_size)), if total > 0 { part(done, total) } else { part(fd, ft) });
            one.setDoubleValue(p1);
            file_share.setStringValue(&percent(p1));
            all.setDoubleValue(p);
            share.setStringValue(&percent(p));
            // Speed over the last second or so, smoothed.
            let (at, was, v) = speed.get();
            let dt = at.elapsed().as_secs_f64();
            let mut v = v;
            if dt >= 1.0 {
                let now = done.saturating_sub(was) as f64 / dt;
                v = if v == 0.0 { now } else { v * 0.6 + now * 0.4 };
                speed.set((std::time::Instant::now(), done, v));
            }
            let rate = if v > 0.0 { format!("{}/s", util::size_short(v as u64)) } else { "…".into() };
            stats.setStringValue(&ns(&fmt("progress_dialog.transferred", &[&format!("{} / {}", util::size_short(done), util::size_short(total)), &rate])));
            let left = if v > 1.0 && total > done { format!("  →  {}", util::duration(((total - done) as f64 / v) as u64)) } else { String::new() };
            time.setStringValue(&ns(&format!("{fd} / {ft}  ·  {}: {}{left}", tr("progress_dialog.elapsed_time"), util::duration(ctl.started.elapsed().as_secs()))));
        };
        update();
        let timer = every(0.25, update);
        Progress { win, timer, over, head, sign, stop, pause, skip }
    }
    fn finish(self, cancelled: bool) {
        self.timer.fire();
        self.timer.invalidate();
        self.over.set(true);
        if cancelled || app::prefs(|p| p.close_progress_when_done) {
            self.win.close();
        } else {
            self.head.setStringValue(&ns(&tr("progress_dialog.job_finished")));
            self.sign.setImage(symbol("checkmark", "").as_deref());
            self.stop.setTitle(&ns(&tr("close")));
            self.stop.setKeyEquivalent(&ns("\r"));
            self.pause.setEnabled(false);
            self.skip.setEnabled(false);
        }
    }
}
