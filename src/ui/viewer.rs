//! F3 and F4: text, images, PDF and hex; a plain text editor.
use super::list::List;
use super::*;
use crate::i18n::tr;
use crate::util;
use crate::vfs::{self, Loc};
use objc2::rc::Allocated;
use std::cell::Cell;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::rc::Rc;

/// NSTextView gets slow beyond this; larger files open as hex, which reads only what is visible.
const MAX_TEXT: u64 = 50 << 20;

pub fn view(l: Loc) {
    let m = l.clone();
    acts::fetch(l, vfs::local_copy, move |p| {
        let ext = vfs::ext_of(&m.name()).to_lowercase();
        let r = match ext.as_str() {
            "pdf" => pdf(&m, &p),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "heic" | "webp" | "ico" | "icns" | "svg" | "psd" | "avif" => image(&m, &p),
            _ => None,
        };
        if r.is_none() {
            let head = read_head(&p);
            let size = std::fs::metadata(&p).map_or(0, |m| m.len());
            if size > MAX_TEXT || util::looks_binary(&head) { hex(m, &p) } else { open_text(m, &p, false) }
        }
    })
}
pub fn edit(l: Loc) {
    let m = l.clone();
    acts::fetch(l, vfs::local_copy, move |p| {
        if std::fs::metadata(&p).map_or(0, |m| m.len()) > MAX_TEXT {
            return form::error(&tr("file_editor.edit_error_title"), &tr("file_viewer.large_file_warning"));
        }
        if util::looks_binary(&read_head(&p)) && !form::confirm(&tr("warning"), &tr("text_viewer.binary_file_warning"), &tr("file_viewer.open_anyway")) {
            return;
        }
        open_text(m, &p, true)
    })
}
fn read_head(p: &Path) -> Vec<u8> {
    let mut b = vec![0; 8192];
    let n = std::fs::File::open(p).and_then(|f| f.read_at(&mut b, 0)).unwrap_or(0);
    b.truncate(n);
    b
}
fn title(l: &Loc) -> String {
    format!("{} — {}", l.name(), l.parent().map(|p| p.display()).unwrap_or_default())
}

fn image(l: &Loc, p: &Path) -> Option<()> {
    let img = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns(&p.to_string_lossy())).filter(|i| i.isValid())?;
    // Pixels, not points: a 144 dpi picture would otherwise open at half size.
    let px = img.representations().iter().map(|r| (r.pixelsWide(), r.pixelsHigh())).max().filter(|p| p.0 > 0 && p.1 > 0);
    let size = px.map_or(img.size(), |(w, h)| NSSize::new(w as f64, h as f64));
    img.setSize(size);
    let v = NSImageView::imageViewWithImage(&img, mtm());
    v.setFrame(rect(0.0, 0.0, size.width, size.height));
    v.setAnimates(true);
    v.setAccessibilityLabel(Some(&ns(&l.name())));
    let s = NSScrollView::initWithFrame(NSScrollView::alloc(mtm()), rect(0.0, 0.0, 400.0, 300.0));
    s.setDocumentView(Some(&v));
    s.setHasVerticalScroller(true);
    s.setHasHorizontalScroller(true);
    s.setAllowsMagnification(true);
    s.setMinMagnification(0.02);
    s.setMaxMagnification(32.0);
    let (w, h) = (size.width.clamp(300.0, 1200.0), size.height.clamp(200.0, 800.0));
    let win = window(&format!("{} ({}×{})", title(l), size.width, size.height), w, h, &s);
    let whole = v.frame();
    let fit = {
        let s = s.clone();
        move || s.magnifyToFitRect(whole)
    };
    if size.width > w || size.height > h {
        s.layoutSubtreeIfNeeded();
        fit();
    }
    app::show(&win, move |k| {
        match k {
            "+" | "=" | "CMD+=" | "KP+" | "SHIFT+=" => s.setMagnification(s.magnification() * 1.25),
            "-" | "CMD+-" | "KP-" => s.setMagnification(s.magnification() / 1.25),
            "0" | "CMD+0" => s.setMagnification(1.0),
            "9" | "CMD+9" => fit(),
            _ => return false,
        }
        true
    }, || true, || {});
    Some(())
}
fn pdf(l: &Loc, p: &Path) -> Option<()> {
    use objc2_pdf_kit::{PDFDocument, PDFView};
    let a: Allocated<PDFDocument> = PDFDocument::alloc();
    let d = unsafe { PDFDocument::initWithURL(a, &file_url(p)) }?;
    let v = unsafe { PDFView::initWithFrame(PDFView::alloc(mtm()), rect(0.0, 0.0, 800.0, 900.0)) };
    unsafe {
        v.setAutoScales(true);
        v.setDocument(Some(&d));
    }
    let win = window(&title(l), 800.0, 900.0, &v);
    app::show(&win, |_| false, || true, || {});
    win.makeFirstResponder(Some(&v));
    Some(())
}

fn hex(l: Loc, p: &Path) {
    let f = match std::fs::File::open(p) {
        Ok(f) => f,
        Err(e) => return form::show_io(&tr("file_viewer.view_error_title"), &e),
    };
    let size = f.metadata().map_or(0, |m| m.len());
    let list = List::new(&[("", 90.0), ("", 370.0), ("", 160.0)], true, move |r, c| {
        let at = r as u64 * 16;
        if c == 0 {
            return format!("{at:010X}");
        }
        let mut b = [0u8; 16];
        let n = f.read_at(&mut b, at).unwrap_or(0);
        hex_line(&b[..n], c == 2)
    });
    list.reload(size.div_ceil(16) as usize);
    list.scroll.setBorderType(NSBorderType::NoBorder);
    let win = window(&format!("{} ({})", title(&l), util::size_short(size)), 680.0, 560.0, &list.scroll);
    let path = p.to_path_buf();
    app::show(&win, move |k| {
        if k == "T" && size <= MAX_TEXT {
            open_text(l.clone(), &path, false);
            return true;
        }
        false
    }, || true, || {});
    win.makeFirstResponder(Some(&list.table));
    list.select(0);
}
fn hex_line(b: &[u8], text: bool) -> String {
    if text {
        return b.iter().map(|&c| if (0x20..0x7f).contains(&c) { c as char } else { '.' }).collect();
    }
    b.iter().enumerate().map(|(i, c)| format!("{c:02X}{}", if i == 7 { "  " } else { " " })).collect()
}

fn open_text(l: Loc, p: &Path, editable: bool) {
    let data = match std::fs::read(p) {
        Ok(d) => d,
        Err(e) => return form::show_io(&tr("file_viewer.view_error_title"), &e),
    };
    let (s, enc, bom) = util::decode_text(&data);
    let scroll = NSTextView::scrollableTextView(mtm());
    let Some(t) = scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()) else { return };
    t.setRichText(false);
    t.setUsesFindBar(true);
    t.setIncrementalSearchingEnabled(true);
    // Files must be saved exactly as typed.
    t.setAutomaticQuoteSubstitutionEnabled(false);
    t.setAutomaticDashSubstitutionEnabled(false);
    t.setAutomaticTextReplacementEnabled(false);
    t.setAutomaticSpellingCorrectionEnabled(false);
    t.setAutomaticLinkDetectionEnabled(false);
    t.setAllowsUndo(editable);
    t.setFont(Some(&themed_font("editor", true)));
    let (fg, bg) = themed_pair("editor/normal", NSColor::textColor, NSColor::textBackgroundColor);
    t.setTextColor(Some(&fg));
    t.setBackgroundColor(&bg);
    t.setInsertionPointColor(Some(&fg));
    t.setString(&ns(&s));
    t.setEditable(editable);
    // Decoding may have lost bytes that are not valid text; saving would then damage the file.
    let lossy = util::encode_text(&s, enc, bom).as_deref() != Some(&data[..]);

    let win = window(&title(&l), 820.0, 640.0, &scroll);
    let clean = Rc::new(RefCell::new(s));
    let changed = {
        let (t, c) = (t.clone(), clean.clone());
        Rc::new(move || editable && t.string().to_string() != *c.borrow())
    };
    let stamp = Rc::new(Cell::new(None::<i64>));
    if l.local_path().is_some() {
        stamp.set(l.stat().ok().and_then(|e| e.mtime));
    }
    // True once the text is safely stored.
    let save = {
        let (t, l, clean, win, stamp) = (t.clone(), l.clone(), clean.clone(), win.clone(), stamp.clone());
        let warned = Cell::new(false);
        Rc::new(move || -> bool {
            let s = t.string().to_string();
            let err = tr("file_editor.edit_error_title");
            if lossy && !warned.get() {
                if !form::confirm(&tr("warning"), &format!("This file contains bytes that are not valid {} text. They would be lost.", enc.name()), &tr("save")) {
                    return false;
                }
                warned.set(true);
            }
            let now = l.local_path().and_then(|_| l.stat().ok()).and_then(|e| e.mtime);
            if now != stamp.get() && now.is_some() && !form::confirm(&tr("warning"), "The file was changed by another program since it was opened.", &tr("overwrite")) {
                return false;
            }
            let (data, enc_now) = match util::encode_text(&s, enc, bom) {
                Some(d) => (d, enc),
                None => (s.clone().into_bytes(), encoding_rs::UTF_8),
            };
            if enc_now != enc && !form::confirm(&tr("warning"), &format!("The text no longer fits into {}. Save as UTF-8?", enc.name()), &tr("save")) {
                return false;
            }
            // ponytail: blocks the window while uploading to a server; move to a job if that hurts.
            if let Err(e) = store(&l, &data) {
                form::error(&err, &format!("{}\n\n{e}", tr("file_editor.cannot_write")));
                return false;
            }
            *clean.borrow_mut() = s;
            stamp.set(l.local_path().and_then(|_| l.stat().ok()).and_then(|e| e.mtime));
            win.setDocumentEdited(false);
            for w in app::windows() {
                w.panels.iter().filter(|p| Some(p.loc().display()) == l.parent().map(|d| d.display())).for_each(|p| p.reload());
            }
            true
        })
    };
    let (w, c) = (win.clone(), changed.clone());
    let tick = editable.then(|| every(1.0, move || w.setDocumentEdited(c())));
    let (sv, tv, path, m) = (save.clone(), t.clone(), p.to_path_buf(), l.clone());
    app::show(&win, move |k| {
        let find = |tag: NSTextFinderAction| {
            let i = NSMenuItem::new(mtm());
            i.setTag(tag.0);
            unsafe { tv.performTextFinderAction(Some(&i)) };
        };
        match k {
            "CMD+S" | "F2" if editable => {
                sv();
            }
            "CMD+F" => find(NSTextFinderAction::ShowFindInterface),
            "CMD+G" | "F3" => find(NSTextFinderAction::NextMatch),
            "SHIFT+CMD+G" | "SHIFT+F3" => find(NSTextFinderAction::PreviousMatch),
            "ALT+CMD+F" if editable => find(NSTextFinderAction::ShowReplaceInterface),
            "F4" if !editable => edit(m.clone()),
            "CMD+H" => return false,
            "F9" if !editable => hex(m.clone(), &path),
            "ALT+CMD+W" => wrap(&tv),
            _ => return false,
        }
        true
    }, move || {
        !changed() || match form::ask(&tr("file_editor.save_warning"), &title(&l), &[&tr("save"), &tr("dont_save"), &tr("cancel")]) {
            0 => save(),
            1 => true,
            _ => false,
        }
    }, move || {
        if let Some(t) = &tick {
            t.invalidate();
        }
    });
    win.makeFirstResponder(Some(&t));
    t.setSelectedRange(NSRange::new(0, 0));
}
/// Switches line wrapping.
fn wrap(t: &NSTextView) {
    let Some(c) = (unsafe { t.textContainer() }) else { return };
    let on = c.widthTracksTextView();
    c.setWidthTracksTextView(!on);
    t.setHorizontallyResizable(on);
    let w = if on { 1.0e7 } else { t.enclosingScrollView().map_or(800.0, |s| s.contentSize().width) };
    c.setSize(NSSize::new(w, 1.0e7));
    t.setMaxSize(NSSize::new(1.0e7, 1.0e7));
    if let Some(s) = t.enclosingScrollView() {
        s.setHasHorizontalScroller(on);
        if !on {
            t.setFrameSize(NSSize::new(w, t.frame().size.height));
        }
    }
}

/// Saves without ever leaving a half-written file: a complete copy (with all attributes) replaces the old one.
fn store(l: &Loc, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    let Some(p) = l.local_path() else {
        let _one = crate::jobs::try_hold(l)?;
        return l.write_all(data).inspect_err(|_| l.fs.discard());
    };
    // Write to what a link points at, not over the link.
    let p = p.canonicalize()?;
    let tmp = p.with_file_name(vfs::temp_name());
    let m = std::fs::metadata(&p)?;
    // Replacing would tear hard links apart and lift write protection; and it needs a writable folder.
    let direct = m.nlink() > 1 || m.permissions().readonly() || std::fs::copy(&p, &tmp).is_err();
    if direct {
        let _ = std::fs::remove_file(&tmp);
        return std::fs::write(&p, data);
    }
    let r = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all())).and_then(|_| std::fs::rename(&tmp, &p));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
#[test]
fn storing_keeps_attributes_and_links() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let (f, s) = (d.path().join("f"), d.path().join("s"));
    std::fs::write(&f, "old").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o750)).unwrap();
    std::os::unix::fs::symlink("f", &s).unwrap();
    store(&Loc::local(s.to_str().unwrap()), b"new").unwrap();
    assert_eq!(std::fs::read(&f).unwrap(), b"new");
    assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o750);
    assert!(s.is_symlink());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
    assert_eq!(hex_line(b"A\x00", false), "41 00 ");
    assert_eq!(hex_line(b"A\x00", true), "A.");
}
