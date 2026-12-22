//! What every action does.
use super::form::{Field, form};
use super::panel::{Files, Panel};
use super::win::Win;
use super::*;
use crate::actions::Action;
use crate::i18n::{fmt, tr};
use crate::jobs::{self, Item, OnExists, destination};
use crate::sort::Column;
use crate::util;
use crate::vfs::archive::{Kind, PACK_FORMATS};
use crate::vfs::{self, Entry, Loc, Need};
use std::collections::HashMap;
use std::io;
use std::rc::Rc;

pub fn perform(w: &Rc<Win>, a: Action) {
    use Action::*;
    let (p, o) = (w.active(), w.other());
    if a != Stop {
        p.quick_end();
    }
    let row = p.row();
    let last = p.count().saturating_sub(1);
    // Distance of the "block" movements, as in the Java app.
    const BLOCK: usize = 5;
    let mark_to = |to: usize| {
        // The row the cursor lands on is not marked, except at the very ends.
        let end = if to > row { if to >= last { last } else { to - 1 } } else if to == 0 { 0 } else { (to + 1).min(row) };
        p.mark_range(row, end);
        p.set_row(to);
    };
    match a {
        // navigation
        Open => open(w, &p, &p),
        OpenNatively => {
            if let Some(i) = p.current_item() {
                open_natively(i.0)
            }
        }
        OpenInNewTab => {
            if let Some(l) = folder_under_cursor(&p) {
                p.open_tab(l)
            }
        }
        OpenInOtherPanel => open(w, &p, &o),
        OpenInBothPanels => {
            if let Some(l) = folder_under_cursor(&p) {
                p.go_loc(l.clone());
                o.go_loc(l);
            }
        }
        ShowInEnclosingFolder => {
            if let Some((l, e)) = p.current_item()
                && let Some(d) = l.parent()
            {
                p.go_select(d, &e.name)
            }
        }
        RevealInDesktop => {
            let v: Vec<_> = p.selected().iter().filter_map(|i| i.0.local_path()).chain(p.loc().local_path()).collect();
            // The folder itself only if there is nothing in it to show.
            let v = if v.len() > 1 { &v[..v.len() - 1] } else { &v[..] };
            let v: Vec<_> = v.iter().map(|p| file_url(p)).collect();
            if v.is_empty() { beep() } else { NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&v)) }
        }
        OpenCommandPrompt | ToggleTerminal => match p.loc().local_path() {
            Some(d) => run_tool(std::process::Command::new("/usr/bin/open").arg("-a").arg(app::prefs(|p| p.terminal.clone())).arg(d)),
            None => beep(),
        },
        GoBack => p.go_history(true),
        GoForward => p.go_history(false),
        GoToHome => p.go_text(&vfs::home()),
        GoToParent => p.go_parent(),
        GoToParentInOtherPanel => o.go_parent(),
        GoToParentInBothPanels => {
            p.go_parent();
            o.go_parent();
        }
        GoToRoot => p.go_loc(p.loc().root()),
        ChangeLocation => p.edit_location(),
        ConnectToServer => tools::connect(w),
        ShowServerConnections => tools::connections(w),
        PopupLeftDriveButton => w.panels[0].popup_drives(),
        PopupRightDriveButton => w.panels[1].popup_drives(),
        SwitchActiveTable => {
            w.focus(1 - w.active.get())
        }
        Stop => {
            w.panels.iter().for_each(|p| p.stop());
            w.update_status();
        }
        AddBookmark => {
            let l = p.loc();
            let v = form(&tr("AddBookmark.label"), "", &[Field::Text(&tr("name"), &l.name(), None), Field::Text(&tr("location"), &l.display(), None)], &tr("add_bookmark_dialog.add"));
            if let Some(v) = v.filter(|v| !v[0].text().is_empty()) {
                let mut b = app::bookmarks();
                b.push(crate::conf::Bookmark { name: v[0].text().into(), location: v[1].text().into() });
                app::set_bookmarks(b);
            }
        }
        EditBookmarks => tools::edit_bookmarks(),
        EditCredentials => tools::edit_credentials(w),
        ShowParentFoldersQL => {
            let mut v = vec![];
            let mut l = p.loc().parent();
            while let Some(x) = l {
                l = x.parent();
                v.push(goto(x.display(), x));
            }
            p.quick_list(&a.label(), v)
        }
        ShowRecentLocationsQL => p.quick_list(&a.label(), app::prefs(|p| p.recent.clone()).into_iter().map(goto_text).collect()),
        ShowRecentExecutedFilesQL => {
            let v = app::prefs(|p| p.recent_files.clone());
            p.quick_list(&a.label(), v.into_iter().map(|s| {
                let t = s.clone();
                (s, Box::new(move |_: &Rc<Panel>| open_natively(Loc::local(&t))) as Box<dyn Fn(&Rc<Panel>)>)
            }).collect())
        }
        ShowBookmarksQL | ExploreBookmarks => p.quick_list(&a.label(), app::bookmarks().into_iter().map(|b| {
            let l = b.location;
            (b.name, Box::new(move |p: &Rc<Panel>| p.go_text(&l)) as Box<dyn Fn(&Rc<Panel>)>)
        }).collect()),
        ShowRootFoldersQL => p.quick_list(&a.label(), vfs::local::volumes().into_iter().map(|(n, l)| {
            (format!("{n}  ({l})"), Box::new(move |p: &Rc<Panel>| p.go_text(&l)) as Box<dyn Fn(&Rc<Panel>)>)
        }).collect()),
        ShowTabsQL => p.quick_list(&a.label(), p.tab_labels().into_iter().enumerate().map(|(i, s)| (s, Box::new(move |p: &Rc<Panel>| p.show_tab(i)) as Box<dyn Fn(&Rc<Panel>)>)).collect()),
        ShowFilePopupMenu => {
            let m = context_menu(w, p.count() > 0);
            let r = p.table.rectOfRow(row as isize);
            m.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(40.0, r.origin.y + r.size.height), Some(&p.table));
        }
        OpenTrash => {
            NSWorkspace::sharedWorkspace().openURL(&file_url(format!("{}/.Trash", vfs::home()).as_ref()));
        }

        // selection
        MarkSelectedFile => {
            p.toggle_mark(row);
            p.set_row(row + 1);
        }
        MarkGroup => mark_group(&p, true),
        UnmarkGroup => mark_group(&p, false),
        MarkAll => p.mark_where(true, |_| true),
        UnmarkAll => p.mark_where(false, |_| true),
        MarkExtension => {
            if let Some(e) = p.current() {
                let x = e.ext().to_lowercase();
                p.mark_where(true, |f| !f.dir && f.ext().to_lowercase() == x)
            }
        }
        InvertSelection => p.invert_marks(),
        MarkNextRow => {
            p.toggle_mark(row);
            p.set_row(row + 1);
        }
        MarkPreviousRow => {
            p.toggle_mark(row);
            p.set_row(row.saturating_sub(1));
        }
        MarkNextPage => mark_to((row + p.page()).min(last)),
        MarkPreviousPage => mark_to(row.saturating_sub(p.page())),
        MarkNextBlock => mark_to((row + BLOCK).min(last)),
        MarkPreviousBlock => mark_to(row.saturating_sub(BLOCK)),
        MarkToFirstRow => mark_to(0),
        MarkToLastRow => mark_to(last),
        SelectNextRow => p.set_row(row + 1),
        SelectPreviousRow => p.set_row(row.saturating_sub(1)),
        SelectNextPage => p.set_row(row + p.page()),
        SelectPreviousPage => p.set_row(row.saturating_sub(p.page())),
        SelectNextBlock => p.set_row(row + BLOCK),
        SelectPreviousBlock => p.set_row(row.saturating_sub(BLOCK)),
        SelectFirstRow => p.set_row(0),
        SelectLastRow => p.set_row(last),
        CopyFilesToClipboard => {
            if !panel::put_files(&NSPasteboard::generalPasteboard(), p.selected()) {
                beep()
            }
        }
        CopyFileNames => copy_lines(&p, |i| i.1.name.clone()),
        CopyFileBaseNames => copy_lines(&p, |i| if i.1.dir { i.1.name.clone() } else { vfs::stem_of(&i.1.name).into() }),
        CopyFilePaths => copy_lines(&p, |i| i.0.display()),
        PasteClipboardFiles => drop_files(w, panel::get_files(&NSPasteboard::generalPasteboard()), p.loc(), false),
        CompareFolders => {
            let (a, b) = (p.entries(), o.entries());
            for (x, y, t) in [(&a, &b, &p), (&b, &a, &o)] {
                let there: HashMap<&str, &Entry> = y.iter().map(|e| (e.name.as_str(), e)).collect();
                t.mark_where(false, |_| true);
                // Dates are compared by the second: not every file system stores more.
                let sec = |e: &Entry| e.mtime.map(|m| m / 1000);
                t.mark_where(true, |e| !e.dir && there.get(e.name.as_str()).is_none_or(|f| sec(e) > sec(f)));
                let _ = x;
            }
        }

        // files
        View => {
            if let Some(i) = p.current_item().filter(|i| !i.1.dir) {
                viewer::view(i.0)
            }
        }
        Edit => {
            if let Some(i) = p.current_item().filter(|i| !i.1.dir) {
                viewer::edit(i.0)
            }
        }
        Copy => ask_transfer(w, false),
        Move => ask_transfer(w, true),
        LocalCopy => {
            let base = p.loc();
            if let Some((l, e)) = p.current_item() {
                let (t, sel) = (tr("LocalCopy.label"), form::stem_len(&e.name, e.dir));
                let to = dialog::name("doc.on.doc.fill", t.trim_end_matches("..."), &l.display(), &tr("copy_dialog.destination"), &e.name, Some(sel), &tr("copy"), |_| None);
                if let Some(to) = to {
                    transfer(w, vec![(l, e)], to, base, Opts::default(), false)
                }
            }
        }
        Rename => p.rename(),
        Mkdir => {
            let l = p.loc();
            if let Some(n) = ask_name(&p, a, "folder.fill.badge.plus") {
                create(&p, l, n, None)
            }
        }
        Mkfile => {
            let l = p.loc();
            if let Some(n) = ask_name(&p, a, "doc.fill.badge.plus") {
                create(&p, l, n, Some(()))
            }
        }
        Delete => delete(w, true),
        PermanentDelete => delete(w, false),
        Pack => pack(w),
        Unpack => unpack(w),
        Email => {
            let v: Vec<_> = p.selected().iter().filter(|i| !i.1.dir).filter_map(|i| i.0.local_path()).map(|p| Retained::into_super(Retained::into_super(file_url(&p)))).collect();
            let v: Vec<Retained<AnyObject>> = v;
            match unsafe { NSSharingService::sharingServiceNamed(NSSharingServiceNameComposeEmail) } {
                Some(s) if !v.is_empty() => unsafe { s.performWithItems(&NSArray::from_retained_slice(&v)) },
                _ => form::error(&tr("email_dialog.error_title"), "Only files on this computer can be sent, and an email program must be set up."),
            }
        }
        BatchRename => tools::batch_rename(w),
        SplitFile => split(w),
        CombineFiles => combine(w),
        ShowFileProperties => tools::properties(&p),
        CalculateChecksum => tools::checksum(&p),
        ChangePermissions => permissions(w),
        ChangeDate => change_date(w),
        Find => tools::find(w),
        EmptyTrash => {
            if form::confirm(&a.label(), &tr("this_operation_cannot_be_undone"), &tr("delete")) {
                run_tool(std::process::Command::new("/usr/bin/osascript").args(["-e", "tell application \"Finder\" to empty trash"]))
            }
        }

        // view
        Refresh => p.reload(),
        SwapFolders => {
            let (x, y) = (p.loc(), o.loc());
            p.go_loc(y);
            o.go_loc(x);
        }
        SetSameFolder => o.go_loc(p.loc()),
        ToggleShowFoldersFirst => option(w, |p| p.folders_first ^= true),
        ToggleHiddenFiles => option(w, |p| p.show_hidden ^= true),
        ToggleShowParentFolder => option(w, |p| p.show_parent ^= true),
        ToggleAutoSize => option(w, |p| p.auto_size_columns ^= true),
        ToggleTree => p.toggle_tree(),
        ToggleUseSinglePanel => w.toggle_single(),
        SortByExtension => p.sort_by(Column::Extension),
        SortByName => p.sort_by(Column::Name),
        SortBySize => p.sort_by(Column::Size),
        SortByDate => p.sort_by(Column::Date),
        SortByPermissions => p.sort_by(Column::Permissions),
        SortByOwner => p.sort_by(Column::Owner),
        SortByGroup => p.sort_by(Column::Group),
        ReverseSortOrder => p.reverse(),
        ToggleExtensionColumn => p.toggle_column(Column::Extension),
        ToggleSizeColumn => p.toggle_column(Column::Size),
        ToggleDateColumn => p.toggle_column(Column::Date),
        TogglePermissionsColumn => p.toggle_column(Column::Permissions),
        ToggleOwnerColumn => p.toggle_column(Column::Owner),
        ToggleGroupColumn => p.toggle_column(Column::Group),
        ToggleToolBar => bar(|p| p.toolbar ^= true),
        ToggleStatusBar => bar(|p| p.status_bar ^= true),
        ToggleCommandBar => bar(|p| p.command_bar ^= true),
        SplitEqually => w.set_ratio(0.5),
        SplitVertically => w.set_split(false),
        SplitHorizontally => w.set_split(true),

        // tabs
        NewTab | DuplicateTab => p.open_tab(p.loc()),
        CloseTab => {
            if !p.close_tab() {
                w.window.performClose(None)
            }
        }
        CloseOtherTabs => p.keep_tabs(true),
        CloseDuplicateTabs => p.keep_tabs(false),
        NextTab => p.step_tab(1),
        PreviousTab => p.step_tab(-1),
        ToggleLockTab => p.toggle_lock(),
        SetTabTitle => {
            if let Some(v) = form(&tr("SetTabTitle.label"), "", &[Field::Text(&tr("title"), &p.tab_title(), None)], &tr("ok")) {
                p.set_tab_title(v[0].text().trim())
            }
        }
        MoveTabToOtherPanel => {
            let l = p.loc();
            if p.close_tab() { o.open_tab(l) } else { beep() }
        }
        CloneTabToOtherPanel => o.open_tab(p.loc()),

        // windows
        NewWindow => {
            w.save_state();
            Win::open(Some([0, 1].map(|i| w.panels[i].loc().display())));
        }
        CloseWindow => w.window.performClose(None),
        MinimizeWindow => w.window.miniaturize(None),
        MaximizeWindow => w.window.zoom(None),
        RecallPreviousWindow | RecallNextWindow => {
            let all = app::windows();
            let i = all.iter().position(|x| Rc::ptr_eq(x, w)).unwrap_or(0) + all.len();
            let j = if a == RecallNextWindow { i + 1 } else { i - 1 };
            all[j % all.len()].window.makeKeyAndOrderFront(None);
        }
        BringAllToFront => NSApplication::sharedApplication(mtm()).arrangeInFront(None),
        RecallWindow1 | RecallWindow2 | RecallWindow3 | RecallWindow4 | RecallWindow5 | RecallWindow6 | RecallWindow7 | RecallWindow8 | RecallWindow9 | RecallWindow10 => {
            let n: usize = a.id()["RecallWindow".len()..].parse().unwrap();
            if let Some(w) = app::windows().get(n - 1) {
                w.window.makeKeyAndOrderFront(None)
            }
        }
        Quit => NSApplication::sharedApplication(mtm()).terminate(None),

        // misc
        ShowPreferences => prefs::show(),
        ShowKeyboardShortcuts => tools::shortcuts(),
        GoToDocumentation => open_url("https://github.com/mitgor/rustcommander#readme"),
        GoToWebsite => open_url("https://github.com/mitgor/rustcommander"),
        ReportBug => open_url("https://github.com/mitgor/rustcommander/issues"),
        ShowAbout => NSApplication::sharedApplication(mtm()).orderFrontStandardAboutPanel(None),
    }
}

/// Starts a helper without waiting, but tells if it fails.
fn run_tool(c: &mut std::process::Command) {
    match c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn() {
        Err(e) => form::show_io(&tr("error"), &e),
        Ok(child) => spawn(move || child.wait_with_output(), |r| {
            if let Ok(o) = r
                && !o.status.success()
            {
                form::error(&tr("error"), &String::from_utf8_lossy(&o.stderr))
            }
        }),
    }
}
type Choice = (String, Box<dyn Fn(&Rc<Panel>)>);
fn goto(t: String, l: Loc) -> Choice {
    (t, Box::new(move |p| p.go_loc(l.clone())))
}
fn goto_text(t: String) -> Choice {
    let s = t.clone();
    (t, Box::new(move |p| p.go_text(&s)))
}
fn option(w: &Rc<Win>, f: impl FnOnce(&mut crate::conf::Prefs)) {
    app::set_prefs(f);
    let _ = w;
    refresh_views();
}
/// After a change of what panels show.
pub fn refresh_views() {
    app::windows().iter().flat_map(|w| w.panels.clone()).for_each(|p| p.rearrange());
}
fn bar(f: impl FnOnce(&mut crate::conf::Prefs)) {
    app::set_prefs(f);
    app::windows().iter().for_each(|w| w.relayout());
}
fn copy_lines(p: &Panel, f: impl Fn(&Item) -> String) {
    copy_text(&p.selected().iter().map(f).collect::<Vec<_>>().join("\n"))
}

fn folder_under_cursor(p: &Panel) -> Option<Loc> {
    if p.on_parent() {
        return p.loc().parent();
    }
    p.current_item().filter(|i| i.1.dir || i.1.is_archive()).map(|i| i.0)
}
fn open(w: &Rc<Win>, p: &Rc<Panel>, target: &Rc<Panel>) {
    let _ = w;
    if p.on_parent() {
        return if Rc::ptr_eq(p, target) { p.go_parent() } else if let Some(l) = p.loc().parent() { target.go_loc(l) };
    }
    let Some((l, e)) = p.current_item() else { return };
    if e.dir || e.is_archive() {
        let real = (e.link && app::prefs(|p| p.cd_follows_symlinks)).then(|| l.local_path()?.canonicalize().ok()).flatten();
        target.go_loc(match real {
            Some(r) => Loc::local(r.to_string_lossy()),
            None => l,
        });
    } else {
        open_natively(l)
    }
}
/// Reads through `f` off the main thread and asks for an archive's password when one is needed.
pub fn fetch<T: Send + 'static>(l: Loc, f: fn(&Loc) -> io::Result<T>, done: impl FnOnce(T) + 'static) {
    let m = l.clone();
    spawn(move || f(&m), move |r| match r {
        Ok(v) => done(v),
        Err(e) => match Need::of(&e) {
            Some(Need::Password { archive }) => {
                let Some(pw) = form::archive_password(archive) else { return };
                vfs::archive::set_password(archive, &pw);
                fetch(l, f, done)
            }
            _ => form::error(&fmt("cannot_read_file", &[&l.name()]), &e.to_string()),
        },
    })
}
pub fn open_natively(l: Loc) {
    fetch(l, vfs::local_copy, |p| {
        app::remember_file(&p.to_string_lossy());
        if !NSWorkspace::sharedWorkspace().openURL(&file_url(&p)) {
            viewer::view(Loc::local(p.to_string_lossy()));
        }
    })
}
pub fn open_with_items(w: &Rc<Win>, m: &NSMenu) {
    let Some(p) = w.active().current_item().and_then(|i| i.0.local_path()) else { return };
    let u = file_url(&p);
    for a in NSWorkspace::sharedWorkspace().URLsForApplicationsToOpenURL(&u).iter().take(30) {
        let path = a.path().map(|p| p.to_string()).unwrap_or_default();
        let name = vfs::stem_of(path.rsplit('/').next().unwrap_or("")).to_string();
        let u = u.clone();
        let i = menu_item(&name, move |_| {
            let conf = NSWorkspaceOpenConfiguration::configuration();
            NSWorkspace::sharedWorkspace().openURLs_withApplicationAtURL_configuration_completionHandler(&NSArray::from_slice(&[&*u]), &a, &conf, None);
        });
        let img = NSWorkspace::sharedWorkspace().iconForFile(&ns(&path));
        img.setSize(NSSize::new(16.0, 16.0));
        i.setImage(Some(&img));
        m.addItem(&i);
    }
}
pub fn context_menu(w: &Rc<Win>, on_row: bool) -> Retained<NSMenu> {
    use Action::*;
    let m = app::new_menu("");
    if on_row {
        app::add(&m, &[Some(Open), Some(OpenNatively)]);
        let s = app::new_menu("");
        open_with_items(w, &s);
        let i = menu_item(&tr("file_menu.open_with"), |_| {});
        i.setSubmenu(Some(&s));
        m.addItem(&i);
        app::add(&m, &[
            Some(OpenInNewTab), Some(RevealInDesktop), None, Some(View), Some(Edit), Some(Copy), Some(Move), Some(Rename), Some(Delete), None,
            Some(CopyFilesToClipboard), Some(CopyFileNames), Some(CopyFileBaseNames), Some(CopyFilePaths), None, Some(MarkAll), Some(UnmarkAll), Some(MarkSelectedFile), None,
            Some(Pack), Some(Unpack), None, Some(ShowFileProperties), Some(ChangePermissions), Some(ChangeDate),
        ]);
    } else {
        app::add(&m, &[Some(Mkdir), Some(Mkfile), Some(PasteClipboardFiles), None, Some(MarkAll), Some(UnmarkAll), None, Some(Refresh), Some(OpenCommandPrompt)]);
    }
    m
}

fn mark_group(p: &Rc<Panel>, on: bool) {
    let k = |s: &str| tr(&format!("file_selection_dialog.{s}"));
    let how = ["contains", "starts_with", "ends_with", "is", "matches_regexp"].map(k).to_vec();
    let verb = k(if on { "mark" } else { "unmark" });
    let v = form(&verb, "", &[
        Field::Choice(&k(if on { "mark_description" } else { "unmark_description" }), how, 0), Field::Text("", "", None),
        Field::Check(&k("case_sensitive"), false), Field::Check(&k("include_folders"), false),
    ], &verb);
    let Some(v) = v else { return };
    let s = v[1].text();
    // `*` and `?` work in all of them, like in the search window.
    let any = |s: &str| crate::search::wildcard(s);
    let re = match v[0].pick() {
        0 => format!(".*{}.*", any(s)),
        1 => format!("{}.*", any(s)),
        2 => format!(".*{}", any(s)),
        3 => any(s),
        _ => s.into(),
    };
    match crate::search::name_regex(&re, v[2].on(), true) {
        Ok(re) => p.mark_where(on, |e| (v[3].on() || !e.dir) && re.is_match(&e.name)),
        Err(e) => form::error(&tr("error"), &e),
    }
}

#[derive(Clone, Default)]
struct Opts {
    how: Option<OnExists>,
    verify: bool,
    skip_errors: bool,
}
const HOW: [(&str, OnExists); 7] = [
    ("ask", OnExists::Ask), ("skip", OnExists::Skip), ("overwrite", OnExists::Overwrite), ("overwrite_if_older", OnExists::OverwriteIfOlder),
    ("overwrite_if_size_differs", OnExists::OverwriteIfSizeDiffers), ("resume", OnExists::Resume), ("rename", OnExists::Rename),
];
/// Destination plus the usual transfer options.
fn ask_destination(sym: &str, title: &str, items: &[Item], prompt: &str, to: &str, ok: &str, more: Option<(&str, bool)>) -> Option<(String, Opts, bool)> {
    let how: Vec<String> = HOW.iter().map(|h| tr(h.0)).collect();
    let d = dialog::destination(sym, title, items, prompt, to, ok, &how, more)?;
    Some((d.to, Opts { how: Some(HOW[d.how].1), verify: d.verify, skip_errors: d.skip_errors }, d.more))
}
fn as_folder(l: &Loc) -> String {
    let d = l.display();
    if d.ends_with('/') { d } else { d + "/" }
}
fn ask_transfer(w: &Rc<Win>, mv: bool) {
    let (p, o) = (w.active(), w.other());
    let items = p.selected();
    if items.is_empty() {
        return beep();
    }
    let base = p.loc();
    let (sym, t, prompt, ok) = if mv { ("arrowshape.turn.up.right.fill", "Move.label", "move_dialog.move_description", "move") } else { ("doc.on.doc.fill", "Copy.label", "copy_dialog.destination", "copy") };
    if let Some((to, opts, _)) = ask_destination(sym, tr(t).trim_end_matches("..."), &items, &tr(prompt), &as_folder(&o.loc()), &tr(ok), None) {
        transfer(w, items, to, base, opts, mv)
    }
}
/// Folder and names of files a job works on.
struct Marks(String, std::collections::HashSet<String>);
impl Marks {
    fn of(items: &[Item]) -> Marks {
        let dir = items.first().and_then(|i| i.0.parent()).map(|l| l.display()).unwrap_or_default();
        Marks(dir, items.iter().map(|i| i.1.name.clone()).collect())
    }
}
/// The end of every job: show what changed. `Ok(true)` = done, so its files need their marks no longer.
fn finish(w: &std::rc::Weak<Win>, m: &Marks, r: io::Result<bool>, title: &str) {
    let done = r.unwrap_or_else(|e| {
        form::show_io(title, &e);
        false
    });
    if let Some(w) = w.upgrade() {
        for p in w.panels.iter().filter(|p| done && p.loc().display() == m.0) {
            p.mark_where(false, |e| m.1.contains(&e.name));
        }
        w.reload_all();
    }
}
fn transfer(w: &Rc<Win>, items: Vec<Item>, to: String, base: Loc, opts: Opts, mv: bool) {
    let title = tr(if mv { "move_dialog.moving" } else { "copy_dialog.copying" });
    let err = tr(if mv { "move_dialog.error_title" } else { "copy_dialog.error_title" });
    let me = Rc::downgrade(w);
    let (again, marks) = ((items.clone(), base.clone(), opts.clone(), to.clone()), Marks::of(&items));
    job::run(&title, move |j| {
        let (dir, name) = destination(&to, &base, items.len() == 1)?;
        (j.on_exists, j.verify, j.skip_errors) = (opts.how.unwrap_or(OnExists::Ask), opts.verify, opts.skip_errors);
        j.transfer(&items, &dir, name.as_deref(), mv);
        Ok(!j.ctl.cancelled())
    }, move |r| {
        // A server typed in as destination may still want a password.
        if let Err(e) = &r
            && let (Some(n), Some(w)) = (Need::of(e), me.upgrade())
            && let Some(u) = form::satisfy(n)
        {
            return transfer(&w, again.0, if u.is_empty() { again.3 } else { u }, again.1, again.2, mv);
        }
        finish(&me, &marks, r, &err)
    });
}
pub fn drop_files(w: &Rc<Win>, f: Files, dir: Loc, mv: bool) {
    let me = Rc::downgrade(w);
    let title = tr(if mv { "move_dialog.moving" } else { "copy_dialog.copying" });
    let t = title.clone();
    let empty = match &f {
        Files::Items(v) => v.is_empty(),
        Files::Paths(v) => v.is_empty(),
    };
    if empty {
        return beep();
    }
    let marks = Marks::of(if let Files::Items(v) = &f { v } else { &[] });
    job::run(&title, move |j| {
        let items: Vec<Item> = match f {
            Files::Items(v) => v,
            Files::Paths(v) => v.iter().map(|p| Loc::local(p).stat().map(|e| (Loc::local(p), e))).collect::<io::Result<_>>()?,
        };
        j.transfer(&items, &dir, None, mv);
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, &t));
}
/// End of a rename in the table. `next`: the file to go on with after Tab.
pub fn rename_to(w: &Rc<Win>, p: &Rc<Panel>, old: &str, new: &str, next: Option<String>) {
    let _ = w;
    if new.contains('/') || new == "." || new == ".." {
        return form::error(&tr("rename"), &fmt("invalid_path", &[new]));
    }
    let l = p.loc();
    let Some(e) = p.entries().into_iter().find(|e| e.name == old) else { return };
    let (me, o, n) = (Rc::downgrade(p), old.to_string(), new.to_string());
    let target = l.join(new);
    let new = new.to_string();
    job::run(&tr("rename"), move |j| {
        let src = l.join(&e.name);
        j.transfer(&[(src.clone(), e)], &l, Some(&new), true);
        // The user may have skipped, or chosen yet another name.
        let done = target.lookup().ok().flatten().is_some();
        done && (src.path.to_lowercase() == target.path.to_lowercase() || src.lookup().ok().flatten().is_none())
    }, move |ok| {
        let Some(p) = me.upgrade() else { return };
        if !ok {
            return p.reload();
        }
        p.renamed(&o, &n);
        match next {
            Some(n) => p.rename_at(&n),
            None => p.reload_select(&n),
        }
    });
}

fn ask_name(p: &Panel, a: Action, sym: &str) -> Option<String> {
    let there: std::collections::HashSet<String> = p.entries().into_iter().map(|e| e.name).collect();
    dialog::name(sym, a.label().trim_end_matches("..."), &p.loc().display(), &tr("name"), "", None, &tr("create"), move |n| {
        if n.split('/').any(|s| s == "." || s == "..") {
            Some(fmt("invalid_path", &[n]))
        } else {
            there.contains(n.trim_matches('/')).then(|| fmt("directory_already_exists", &[n]))
        }
    })
}
/// New folder, or new empty file.
fn create(p: &Rc<Panel>, l: Loc, name: String, file: Option<()>) {
    let me = Rc::downgrade(p);
    let first = name.trim_matches('/').split('/').next().unwrap_or("").to_string();
    let n = name.clone();
    spawn(move || -> io::Result<()> {
        if name.split('/').any(|s| s == ".." || s == ".") {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, fmt("invalid_path", &[&name])));
        }
        let _one = jobs::hold(&l);
        // "a/b/c" creates what is missing on the way.
        let mut parts: Vec<&str> = name.split('/').filter(|s| !s.is_empty()).collect();
        let last = parts.pop().unwrap_or("");
        let mut d = l.clone();
        for x in parts {
            d = d.join(x);
            if d.lookup()?.is_none() {
                d.fs.mkdir(&d.path).inspect_err(|_| d.fs.discard())?;
            }
        }
        let t = d.join(last);
        if t.lookup()?.is_some() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, fmt("directory_already_exists", &[last])));
        }
        let r = if file.is_some() { t.write_all(b"") } else { t.fs.mkdir(&t.path).and_then(|_| t.fs.commit()) };
        if r.is_err() {
            t.fs.discard();
        }
        r
    }, move |r| {
        if let Err(e) = r {
            form::show_io(&fmt(if file.is_some() { "cannot_write_file" } else { "cannot_create_folder" }, &[&n]), &e);
        }
        if let Some(p) = me.upgrade() {
            p.reload_select(&first)
        }
    });
}

fn delete(w: &Rc<Win>, trash: bool) {
    let items = w.active().selected();
    if items.is_empty() {
        return beep();
    }
    let trash = trash && items.iter().all(|i| i.0.local_path().is_some());
    let text = if trash {
        tr("delete_dialog.move_to_trash.confirmation_details")
    } else {
        format!("{}\n{}", tr("delete_dialog.permanently_delete.confirmation"), tr("this_operation_cannot_be_undone"))
    };
    if !dialog::delete(&items, !trash, &text) {
        return;
    }
    let (me, marks) = (Rc::downgrade(w), Marks::of(&items));
    job::run(&tr("delete_dialog.deleting"), move |j| {
        j.delete(&items, trash);
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, ""));
}

fn pack(w: &Rc<Win>) {
    let (p, o) = (w.active(), w.other());
    let items = p.selected();
    if items.is_empty() {
        return beep();
    }
    let (base, marks) = (p.loc(), Marks::of(&items));
    let stem = if items.len() == 1 { if items[0].1.dir { items[0].1.name.clone() } else { vfs::stem_of(&items[0].1.name).into() } } else { p.loc().name().replace('/', "") };
    let stem = if stem.is_empty() { "archive".into() } else { stem };
    // A typed extension of a known format beats the menu.
    let choose = |to: &str, i: usize| {
        let typed = PACK_FORMATS.iter().find(|f| to.to_lowercase().ends_with(&format!(".{}", f.1)));
        let f = typed.unwrap_or(&PACK_FORMATS[i]);
        (if typed.is_some() { to.to_string() } else { format!("{to}.{}", f.1) }, f.2)
    };
    let formats: Vec<String> = PACK_FORMATS.iter().map(|f| format!("{} (.{})", f.0, f.1)).collect();
    let r = dialog::pack(&items, &format!("{}{stem}", as_folder(&o.loc())), &formats, move |to, i| {
        let (to, _) = choose(to, i);
        to.rsplit('/').next().unwrap_or(&to).to_string()
    });
    let Some((to, i)) = r else { return };
    let (to, format) = choose(&to, i);
    let me = Rc::downgrade(w);
    job::run(&tr("pack_dialog.packing"), move |j| {
        let (dir, name) = destination(&to, &base, true)?;
        let name = name.unwrap_or_else(|| Loc::local(&to).name());
        let dst = dir.join(&name);
        // An archive that is already there becomes the destination, as in "add selected files to".
        if name.is_empty() || dst.lookup()?.is_some_and(|e| e.dir) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, fmt("directory_already_exists", &[&dst.display()])));
        }
        if dst.lookup()?.is_some() {
            j.transfer(&items, &dst.open_archive()?, None, false);
        } else {
            return Ok(j.pack(&items, &dst, format));
        }
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, &tr("pack_dialog.error_title")));
}
fn unpack(w: &Rc<Win>) {
    let (p, o) = (w.active(), w.other());
    let base = p.loc();
    let inside = base.fs.container().is_some();
    let items: Vec<Item> = p.selected().into_iter().filter(|i| inside || i.1.is_archive()).collect();
    if items.is_empty() {
        return beep();
    }
    let own = "Create a folder for each archive";
    let own = (!inside).then_some((own, items.len() > 1));
    let r = ask_destination("archivebox.fill", &tr("unpack"), &items, &tr("unpack_dialog.destination"), &as_folder(&o.loc()), &tr("unpack"), own);
    let Some((to, opts, own)) = r else { return };
    if inside {
        return transfer(w, items, to, base, opts, false);
    }
    let (me, marks) = (Rc::downgrade(w), Marks::of(&items));
    job::run(&tr("unpack_dialog.unpacking"), move |j| {
        let (dir, _) = destination(&to, &base, false)?;
        (j.on_exists, j.verify, j.skip_errors) = (opts.how.unwrap_or(OnExists::Ask), opts.verify, opts.skip_errors);
        for (l, e) in &items {
            if j.ctl.cancelled() {
                break;
            }
            let root = l.open_archive()?;
            let content: Vec<Item> = root.list()?.into_iter().map(|e| (root.join(&e.name), e)).collect();
            let mut d = dir.clone();
            if own {
                d = dir.join(Kind::stem(&e.name));
                let _one = jobs::hold(&d);
                if d.lookup()?.is_none() {
                    d.fs.mkdir(&d.path)?;
                }
            }
            j.transfer(&content, &d, None, false);
        }
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, &tr("unpack_dialog.error_title")));
}

const PARTS: [(&str, u64); 6] = [("1.44 MB (floppy)", 1_457_664), ("10 MB", 10 << 20), ("100 MB", 100 << 20), ("650 MB (CD)", 650 << 20), ("2 GB", 2 << 30), ("4 GB (FAT32)", (4 << 30) - 1)];
/// "10", "10 MB", "1.5g"
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_lowercase();
    let i = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let n: f64 = s[..i].parse().ok()?;
    let unit = match s[i..].trim().trim_end_matches('b') {
        "" | "byte" | "bytes" => 1u64,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        _ => return None,
    };
    Some((n * unit as f64) as u64)
}
fn split(w: &Rc<Win>) {
    let p = w.active();
    let base = p.loc();
    let Some((l, mut e)) = p.current_item().filter(|i| !i.1.dir) else { return beep() };
    // The size of a link is that of its text, not of the file behind it.
    if let Some(m) = l.local_path().filter(|_| e.link).and_then(|p| std::fs::metadata(p).ok()) {
        e.size = Some(m.len()).filter(|_| m.is_file());
    }
    if e.size.unwrap_or(0) < 2 {
        return beep();
    }
    let mut sizes: Vec<String> = PARTS.iter().map(|p| p.0.into()).collect();
    sizes.push(tr("customize"));
    let total = e.size.unwrap_or(0);
    let r = dialog::split(&(l.clone(), e.clone()), &as_folder(&w.other().loc()), &sizes, move |i, own| {
        let n = PARTS.get(i).map(|p| p.1).or_else(|| parse_size(own)).filter(|n| *n > 0).ok_or_else(|| tr("search_dialog.size_error"))?;
        if total.div_ceil(n) > 999 { Err(fmt("split_file_dialog.max_parts", &["999"])) } else { Ok(n) }
    });
    let Some((to, part, crc)) = r else { return };
    let (me, marks) = (Rc::downgrade(w), Marks::of(&[(l.clone(), e.clone())]));
    job::run(&tr("split"), move |j| {
        let (dir, _) = destination(&to, &base, false)?;
        j.split(&l, &e, &dir, part, crc);
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, &tr("split_file_dialog.error_title")));
}
fn combine(w: &Rc<Win>) {
    let p = w.active();
    let number = |n: &str| n.rsplit_once('.').and_then(|x| x.1.parse::<u32>().ok());
    let mut parts: Vec<Item> = p.selected().into_iter().filter(|i| !i.1.dir && number(&i.1.name).is_some()).collect();
    // With only the first part under the cursor, take its siblings as well.
    if parts.len() == 1 {
        let stem = vfs::stem_of(&parts[0].1.name).to_string();
        let l = p.loc();
        parts = p.entries().into_iter().filter(|e| !e.dir && number(&e.name).is_some() && vfs::stem_of(&e.name) == stem).map(|e| (l.join(&e.name), e)).collect();
    }
    if parts.len() < 2 {
        return form::error(&tr("combine_files_dialog.error_title"), "Mark the parts first: name.001, name.002, ...");
    }
    parts.sort_by_key(|i| number(&i.1.name));
    let (base, marks) = (p.loc(), Marks::of(&parts));
    let name = vfs::stem_of(&parts[0].1.name).to_string();
    let Some((to, _, _)) = ask_destination("square.stack.3d.up.fill", &tr("combine"), &parts, &tr("destination"), &format!("{}{name}", as_folder(&w.other().loc())), &tr("combine"), None) else { return };
    let me = Rc::downgrade(w);
    job::run(&tr("combine"), move |j| {
        let (dir, n) = destination(&to, &base, true)?;
        Ok(j.combine(&parts, &dir.join(&n.unwrap_or(name))))
    }, move |r: io::Result<Option<Option<bool>>>| {
        let t = tr("combine");
        match &r {
            Ok(Some(None)) => form::info(&t, &tr("combine_files_job.no_crc_file")),
            Ok(Some(Some(true))) => form::info(&t, &tr("combine_files_job.crc_ok")),
            Ok(Some(Some(false))) => form::error(&t, &tr("integrity_check_error")),
            _ => {}
        }
        finish(&me, &marks, r.map(|x| x.is_some()), &tr("combine_files_dialog.error_title"))
    });
}

/// `755` or `rwxr-xr-x`
pub fn parse_mode(s: &str) -> Option<u32> {
    let s = s.trim();
    if !s.is_empty() && s.len() <= 4 && s.chars().all(|c| ('0'..='7').contains(&c)) {
        return u32::from_str_radix(s, 8).ok();
    }
    let ok = s.len() == 9 && s.chars().enumerate().all(|(i, c)| c == '-' || c == ['r', 'w', 'x'][i % 3]);
    ok.then(|| s.chars().fold(0, |m, c| m << 1 | (c != '-') as u32))
}
fn permissions(w: &Rc<Win>) {
    let items = w.active().selected();
    let Some(first) = items.first() else { return beep() };
    let mode = first.1.mode.unwrap_or(0o644);
    let who = ["user", "group", "other"].map(|k| tr(&format!("permissions.{k}")));
    let what = ["read", "write", "executable"].map(|k| tr(&format!("permissions.{k}")));
    let names: Vec<String> = who.iter().flat_map(|a| what.iter().map(move |b| format!("{a}: {b}"))).collect();
    let (oct, rec) = (tr("permissions.octal_notation"), tr("recurse_directories"));
    let start = format!("{:03o}", mode);
    let mut f: Vec<Field> = names.iter().enumerate().map(|(i, n)| Field::Check(n, mode >> (8 - i) & 1 == 1)).collect();
    f.push(Field::Text(&oct, &start, None));
    f.push(Field::Check(&rec, false));
    let Some(v) = form(tr("ChangePermissions.label").trim_end_matches("..."), &fmt("nb_files", &[&items.len().to_string()]), &f, &tr("apply")) else { return };
    let boxes = v[..9].iter().fold(0, |m, x| m << 1 | x.on() as u32);
    // Whichever of the two was changed counts; the text wins.
    let typed = parse_mode(v[9].text());
    let new = match typed {
        Some(t) if t != mode => t,
        Some(_) => mode & 0o7000 | boxes,
        None => return form::error(&tr("error"), &format!("{oct}: {}", v[9].text())),
    };
    let (recurse, me, marks) = (v[10].on(), Rc::downgrade(w), Marks::of(&items));
    let mask = if typed.is_some_and(|t| t > 0o777) || mode > 0o777 { 0o7777 } else { 0o777 };
    job::run(&tr("ChangePermissions.label"), move |j| {
        j.attributes(&items, Some((new, mask)), None, recurse);
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, ""));
}
fn change_date(w: &Rc<Win>) {
    let items = w.active().selected();
    let Some(first) = items.first() else { return beep() };
    let k = |s: &str| tr(&format!("change_date_dialog.{s}"));
    let v = form(tr("ChangeDate.label").trim_end_matches("..."), "YYYY-MM-DD HH:MM:SS", &[
        Field::Choice("", vec![k("now"), k("specific_date")], 1),
        Field::Text(&k("specific_date"), &util::format_date(first.1.mtime.unwrap_or_else(util::now_ms), "%Y-%m-%d %H:%M:%S"), None),
        Field::Check(&tr("recurse_directories"), false),
    ], &tr("apply"));
    let Some(v) = v else { return };
    let date = if v[0].pick() == 0 { Some(util::now_ms()) } else { util::parse_date(v[1].text()) };
    let Some(date) = date else { return form::error(&tr("error"), &format!("{}: {}", k("specific_date"), v[1].text())) };
    let (recurse, me, marks) = (v[2].on(), Rc::downgrade(w), Marks::of(&items));
    job::run(&tr("ChangeDate.label"), move |j| {
        j.attributes(&items, None, Some(date), recurse);
        Ok(!j.ctl.cancelled())
    }, move |r| finish(&me, &marks, r, ""));
}

#[test]
fn sizes_and_modes() {
    assert_eq!(parse_size("1.5 kB"), Some(1536));
    assert_eq!(parse_size("10"), Some(10));
    assert_eq!(parse_size("2g"), Some(2 << 30));
    assert_eq!(parse_size("x"), None);
    assert_eq!(parse_mode("755"), Some(0o755));
    assert_eq!(parse_mode("rwxr-x--x"), Some(0o751));
    assert_eq!(parse_mode("rwx"), None);
    assert_eq!(parse_mode("789"), None);
}
