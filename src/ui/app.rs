//! Application object, menus and everything shared between windows.
use super::win::Win;
use super::*;
use crate::actions::{Action, Keymap};
use crate::conf::{self, Bookmark, Prefs};
use crate::i18n::{self, tr};
use crate::theme::{self, Theme};
use objc2::runtime::ProtocolObject;
use std::cell::Cell;
use std::rc::Rc;

/// A window other than the main ones: viewer, search, preferences...
struct Aux {
    win: Retained<NSWindow>,
    keys: Rc<dyn Fn(&str) -> bool>,
    /// The window's own reference is weak.
    _delegate: Retained<win::WinDelegate>,
}
struct App {
    prefs: RefCell<Prefs>,
    theme: RefCell<Theme>,
    keymap: RefCell<Keymap>,
    wins: RefCell<Vec<Rc<Win>>>,
    aux: RefCell<Vec<Aux>>,
    bookmarks: RefCell<Vec<Bookmark>>,
    modal: Cell<u32>,
    jobs: Cell<u32>,
    delegate: RefCell<Option<Retained<Delegate>>>,
    /// Files being dragged or copied inside the app, by pasteboard, with the mark left there. Needed for
    /// files without a local path.
    parcels: RefCell<std::collections::HashMap<String, (String, Vec<crate::jobs::Item>)>>,
}
thread_local! {
    static APP: App = {
        let p = Prefs::load();
        let lang = if p.language.is_empty() {
            NSLocale::preferredLanguages().firstObject().map(|s| s.to_string()).unwrap_or_default()
        } else {
            p.language.clone()
        };
        i18n::init(&lang);
        App {
            theme: RefCell::new(theme::load(&p.theme)),
            keymap: RefCell::new(Keymap::new(&p.keys)),
            prefs: RefCell::new(p),
            wins: Default::default(), aux: Default::default(), bookmarks: RefCell::new(conf::load_bookmarks()),
            modal: Cell::new(0), jobs: Cell::new(0), delegate: Default::default(), parcels: Default::default(),
        }
    };
}

pub fn prefs<R>(f: impl FnOnce(&Prefs) -> R) -> R {
    APP.with(|a| f(&a.prefs.borrow()))
}
/// Changes the preferences and writes them to disk.
pub fn set_prefs(f: impl FnOnce(&mut Prefs)) {
    let r = APP.with(|a| {
        f(&mut a.prefs.borrow_mut());
        a.prefs.borrow().save()
    });
    if let Err(e) = r {
        eprintln!("Cannot save preferences: {e}");
    }
}
pub fn theme<R>(f: impl FnOnce(&Theme) -> R) -> R {
    APP.with(|a| f(&a.theme.borrow()))
}
pub fn set_theme(name: &str) {
    set_prefs(|p| p.theme = name.into());
    APP.with(|a| *a.theme.borrow_mut() = theme::load(name));
    windows().iter().for_each(|w| w.restyle());
}
pub fn keymap<R>(f: impl FnOnce(&Keymap) -> R) -> R {
    APP.with(|a| f(&a.keymap.borrow()))
}
pub fn set_keys(f: impl FnOnce(&mut Prefs)) {
    set_prefs(f);
    let k = prefs(|p| Keymap::new(&p.keys));
    APP.with(|a| *a.keymap.borrow_mut() = k);
    build_menu();
    windows().iter().for_each(|w| w.rebuild_bars());
}
pub fn bookmarks() -> Vec<Bookmark> {
    APP.with(|a| a.bookmarks.borrow().clone())
}
pub fn set_bookmarks(b: Vec<Bookmark>) {
    if let Err(e) = conf::save_bookmarks(&b) {
        form::show_io(&tr("error"), &e);
    }
    APP.with(|a| *a.bookmarks.borrow_mut() = b);
}
pub fn parcel(board: &str, mark: &str) -> Option<Vec<crate::jobs::Item>> {
    APP.with(|a| a.parcels.borrow().get(board).filter(|p| p.0 == mark).map(|p| p.1.clone()))
}
pub fn set_parcel(board: String, mark: String, v: Vec<crate::jobs::Item>) {
    APP.with(|a| a.parcels.borrow_mut().insert(board, (mark, v)));
}
/// Adds to the recent folders. Written to disk with the window state.
pub fn remember(text: &str) {
    APP.with(|a| push_recent(&mut a.prefs.borrow_mut().recent, text));
}
pub fn remember_file(text: &str) {
    APP.with(|a| push_recent(&mut a.prefs.borrow_mut().recent_files, text));
}
fn push_recent(v: &mut Vec<String>, s: &str) {
    v.retain(|x| x != s);
    v.insert(0, s.into());
    v.truncate(20);
}
pub fn in_modal<R>(f: impl FnOnce() -> R) -> R {
    APP.with(|a| a.modal.set(a.modal.get() + 1));
    let r = f();
    APP.with(|a| a.modal.set(a.modal.get() - 1));
    r
}
pub fn is_modal() -> bool {
    APP.with(|a| a.modal.get() > 0)
}
pub fn count_jobs(d: i32) {
    APP.with(|a| a.jobs.set(a.jobs.get().saturating_add_signed(d)));
}
pub fn windows() -> Vec<Rc<Win>> {
    APP.with(|a| a.wins.borrow().clone())
}
/// The main window used last.
pub fn front() -> Option<Rc<Win>> {
    let all = windows();
    all.iter().max_by_key(|w| w.used.get()).cloned()
}
pub fn add_window(w: Rc<Win>) {
    APP.with(|a| a.wins.borrow_mut().push(w));
}
pub fn remove_window(w: &NSWindow) {
    // Dropped after the borrow ends: tearing down views calls back into the app.
    let _gone: Vec<Rc<Win>> = APP.with(|a| {
        let mut v = a.wins.borrow_mut();
        let (gone, keep) = v.drain(..).partition(|x| std::ptr::eq(&*x.window, w));
        *v = keep;
        gone
    });
}
/// Shows a secondary window. `keys` sees key presses first, unless a text field has the focus and
/// the key could be meant for it; `may_close` can veto closing, and is also asked before quitting, so
/// whatever ends with the window belongs into `closed`.
pub fn show(win: &Retained<NSWindow>, keys: impl Fn(&str) -> bool + 'static, may_close: impl Fn() -> bool + 'static, closed: impl Fn() + 'static) {
    let me = Retained::as_ptr(win);
    let d = win::WinDelegate::new(may_close, move || {
        closed();
        let gone = APP.with(|a| {
            let mut v = a.aux.borrow_mut();
            v.iter().position(|x| Retained::as_ptr(&x.win) == me).map(|i| v.remove(i))
        });
        // The window is still in use further up the stack.
        after(0.0, move || {
            if let Some(v) = gone.as_ref().and_then(|g| g.win.contentView()) {
                release(&v)
            }
            drop(gone)
        });
    }, || {}, || {});
    win.setDelegate(Some(ProtocolObject::from_ref(&*d)));
    APP.with(|a| a.aux.borrow_mut().push(Aux { win: win.clone(), keys: Rc::new(keys), _delegate: d }));
    win.makeKeyAndOrderFront(None);
}

fn is_text(r: Option<&NSResponder>) -> bool {
    r.is_some_and(|r| r.downcast_ref::<NSText>().is_some())
}

define_class!(
    /// Sees every key press before the menus do. That way one keymap rules all of them, and text
    /// fields keep the usual editing shortcuts although the file commands use the same ones.
    #[unsafe(super(NSApplication, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MuApplication"]
    pub struct MuApplication;
    impl MuApplication {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, e: &NSEvent) {
            if e.r#type() == NSEventType::KeyDown && self.key(e) {
                return;
            }
            unsafe { msg_send![super(self), sendEvent: e] }
        }
    }
);
impl MuApplication {
    fn key(&self, e: &NSEvent) -> bool {
        let Some(w) = self.keyWindow().or_else(|| e.window(mtm())) else { return false };
        let k = keys::name(e);
        let first = w.firstResponder();
        let text = is_text(first.as_deref());
        if text {
            let s = match k.as_str() {
                "CMD+C" => Some(sel!(copy:)),
                "CMD+V" => Some(sel!(paste:)),
                "CMD+X" => Some(sel!(cut:)),
                "CMD+A" => Some(sel!(selectAll:)),
                "CMD+Z" => Some(sel!(undo:)),
                "SHIFT+CMD+Z" => Some(sel!(redo:)),
                _ => None,
            };
            if let Some(s) = s {
                unsafe { self.sendAction_to_from(s, None, Some(self)) };
                return true;
            }
        }
        let aux = APP.with(|a| a.aux.borrow().iter().find(|x| x.win == w).map(|x| x.keys.clone()));
        // The menus would run file commands in a main window that is somewhere behind this one.
        let blocked = aux.is_some() && {
            let f_key = k.rsplit('+').next().is_some_and(|l| l.len() > 1 && l.starts_with('F') && l[1..].bytes().all(|b| b.is_ascii_digit()));
            let combined = k.contains("CMD+") || f_key || (!text && (k.contains("CTRL+") || k.contains("ALT+")));
            combined && keymap(|m| m.find(&k)).is_some_and(|a| !matches!(a.category(), crate::actions::Category::Window | crate::actions::Category::Misc))
        };
        if let Some(f) = aux {
            let typing = text && !k.contains("CMD+") && !k.starts_with('F') && k != "ESCAPE";
            if !typing && f(&k) {
                return true;
            }
            if k == "CMD+W" || (k == "ESCAPE" && !is_modal()) {
                w.performClose(None);
                return true;
            }
        }
        if text {
            // Cmd+arrows, Cmd+backspace and friends move and delete in the text.
            if ["LEFT", "RIGHT", "UP", "DOWN", "BACKSPACE"].iter().any(|a| k.ends_with(a)) && k.contains("CMD+") {
                first.unwrap().keyDown(e);
                return true;
            }
            return blocked;
        }
        if blocked {
            if let Some(s) = match k.as_str() {
                "CMD+C" => Some(sel!(copy:)),
                "CMD+A" => Some(sel!(selectAll:)),
                _ => None,
            } {
                unsafe { self.sendAction_to_from(s, None, Some(self)) };
            }
            return true;
        }
        if is_modal() {
            return false;
        }
        match windows().iter().find(|x| x.window == w) {
            Some(x) => x.key(&k, e),
            None => false,
        }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MuDelegate"]
    pub struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _n: &NSNotification) {
            Win::open(None);
            NSApplication::sharedApplication(mtm()).activate();
            #[cfg(debug_assertions)]
            script::start();
        }
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn last_closed(&self, _a: &NSApplication) -> bool {
            true
        }
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_quit(&self, _a: &NSApplication) -> NSApplicationTerminateReply {
            if may_quit() { NSApplicationTerminateReply::TerminateNow } else { NSApplicationTerminateReply::TerminateCancel }
        }
        #[unsafe(method(applicationWillTerminate:))]
        fn quitting(&self, _n: &NSNotification) {
            if let Some(w) = front() {
                w.save_state();
            }
            crate::vfs::cleanup_temp();
        }
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _a: &NSApplication, visible: bool) -> bool {
            if !visible && windows().is_empty() {
                Win::open(None);
            }
            true
        }
        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _a: &NSApplication, urls: &NSArray<NSURL>) {
            let w = front().unwrap_or_else(|| Win::open(None));
            for u in urls {
                if let Some(s) = u.absoluteString() {
                    w.active().go_text(&s.to_string());
                }
            }
        }
        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn secure(&self, _a: &NSApplication) -> bool {
            true
        }
    }
    impl Delegate {
        #[unsafe(method(muAction:))]
        fn action(&self, sender: &NSMenuItem) {
            if let (Some(&a), false) = (Action::ALL.get(sender.tag() as usize), is_modal()) {
                dispatch(a);
            }
        }
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, i: &NSMenuItem) -> bool {
            validate(i)
        }
    }
);
fn validate(i: &NSMenuItem) -> bool {
    let Some(&a) = Action::ALL.get(i.tag() as usize) else { return true };
    if is_modal() {
        return false;
    }
    let w = front();
    i.setState(if w.as_ref().is_some_and(|w| w.is_on(a)) { NSControlStateValueOn } else { NSControlStateValueOff });
    w.is_some() || matches!(a, Action::NewWindow | Action::Quit)
}

/// The menu may be used while a secondary window is in front; Close then means that one.
pub fn dispatch(a: Action) {
    if a == Action::Quit {
        return NSApplication::sharedApplication(mtm()).terminate(None);
    }
    if let Some(k) = NSApplication::sharedApplication(mtm()).keyWindow()
        && matches!(a, Action::CloseWindow | Action::CloseTab)
        && !windows().iter().any(|w| w.window == k)
    {
        return k.performClose(None);
    }
    match front() {
        Some(w) => acts::perform(&w, a),
        None if a == Action::NewWindow => drop(Win::open(None)),
        None => {}
    }
}

fn may_quit() -> bool {
    // Give editors a chance to save. The list changes while windows close.
    let aux: Vec<_> = APP.with(|a| a.aux.borrow().iter().map(|x| x.win.clone()).collect());
    for w in aux {
        let ok: bool = w.delegate().is_none_or(|d| unsafe { msg_send![&*d, windowShouldClose: &*w] });
        if !ok {
            return false;
        }
    }
    let n = APP.with(|a| a.jobs.get());
    if n > 0 && !form::confirm(&tr("quit_dialog.title"), "File operations are still running. They will be interrupted.", &tr("Quit.label")) {
        return false;
    }
    if n == 0 && prefs(|p| p.confirm_quit) && !windows().is_empty() {
        let text = i18n::fmt("quit_dialog.desc", &[&windows().len().to_string()]);
        let (b, v) = form::form_buttons(&tr("quit_dialog.title"), &text, &[form::Field::Check(&tr("quit_dialog.show_next_time"), true)], &[&tr("Quit.label"), &tr("cancel")]);
        if b != 0 {
            return false;
        }
        if !v[0].on() {
            set_prefs(|p| p.confirm_quit = false);
        }
    }
    true
}

type Fill = Box<dyn Fn(&NSMenu)>;
define_class!(
    /// Rebuilds a submenu each time it opens.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Fill]
    #[name = "MuMenuMaker"]
    struct MenuMaker;
    unsafe impl NSObjectProtocol for MenuMaker {}
    unsafe impl NSMenuDelegate for MenuMaker {
        #[unsafe(method(menuNeedsUpdate:))]
        fn update(&self, m: &NSMenu) {
            (self.ivars())(m)
        }
    }
);

pub fn new_menu(title: &str) -> Retained<NSMenu> {
    NSMenu::initWithTitle(NSMenu::alloc(mtm()), &ns(title))
}
fn submenu(m: &NSMenu, title: &str) -> Retained<NSMenu> {
    let s = new_menu(title);
    let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(title), None, &ns("")) };
    i.setSubmenu(Some(&s));
    m.addItem(&i);
    s
}
pub fn separator(m: &NSMenu) {
    m.addItem(&NSMenuItem::separatorItem(mtm()));
}
pub fn action_item(a: Action) -> Retained<NSMenuItem> {
    let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(&a.label()), Some(sel!(muAction:)), &ns("")) };
    i.setTag(Action::ALL.iter().position(|x| *x == a).unwrap() as isize);
    APP.with(|x| unsafe { i.setTarget(x.delegate.borrow().as_deref().map(|d| d.as_ref())) });
    if let Some((k, m)) = keymap(|m| m.keys(a).iter().find_map(|k| keys::equivalent(k))) {
        i.setKeyEquivalent(&ns(&k));
        i.setKeyEquivalentModifierMask(m);
    }
    i
}
/// `None` is a separator.
pub fn add(m: &NSMenu, items: &[Option<Action>]) {
    for i in items {
        match i {
            Some(a) => m.addItem(&action_item(*a)),
            None => separator(m),
        }
    }
}
fn dynamic(m: &NSMenu, fixed: usize, fill: impl Fn(&NSMenu) + 'static) {
    let d = MenuMaker::alloc(mtm()).set_ivars(Box::new(move |m| {
        while m.numberOfItems() > fixed as isize {
            m.removeItemAtIndex(m.numberOfItems() - 1);
        }
        fill(m)
    }));
    let d: Retained<MenuMaker> = unsafe { msg_send![super(d), init] };
    m.setDelegate(Some(ProtocolObject::from_ref(&*d)));
    keep(m, &d);
}
/// Menu item leading to a location in the active panel.
fn go_item(m: &NSMenu, title: &str, target: String) {
    m.addItem(&menu_item(title, move |_| {
        if let Some(w) = front().filter(|_| !is_modal()) {
            w.active().go_text(&target)
        }
    }));
}
pub fn bookmark_items(m: &NSMenu) {
    let b = bookmarks();
    if b.is_empty() {
        let i = menu_item(&tr("bookmarks_menu.no_bookmark"), |_| {});
        unsafe { i.setAction(None) };
        m.addItem(&i);
    }
    for b in b {
        // A name of "-" is a separator, as in the Java app.
        if b.name == "-" && b.location.is_empty() { separator(m) } else { go_item(m, &b.name, b.location) }
    }
}
pub fn volume_items(m: &NSMenu) {
    for (n, p) in crate::vfs::local::volumes() {
        go_item(m, &n, p);
    }
}

pub fn build_menu() {
    use Action::*;
    let bar = new_menu("");
    let app = submenu(&bar, "RustCommander");
    add(&app, &[Some(ShowAbout), None, Some(ShowPreferences), None]);
    let services = submenu(&app, "Services");
    let nsapp = NSApplication::sharedApplication(mtm());
    nsapp.setServicesMenu(Some(&services));
    separator(&app);
    for (t, s, k) in [("Hide RustCommander", sel!(hide:), "h"), ("Hide Others", sel!(hideOtherApplications:), ""), ("Show All", sel!(unhideAllApplications:), "")] {
        let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(t), Some(s), &ns(k)) };
        app.addItem(&i);
    }
    separator(&app);
    add(&app, &[Some(Quit)]);

    let m = submenu(&bar, &tr("file_menu"));
    add(&m, &[Some(NewWindow), Some(NewTab), None, Some(Open), Some(OpenNatively)]);
    dynamic(&submenu(&m, &tr("file_menu.open_with")), 0, |m| {
        if let Some(w) = front() {
            acts::open_with_items(&w, m)
        }
    });
    add(&m, &[
        Some(OpenInNewTab), Some(OpenInOtherPanel), Some(OpenInBothPanels), Some(RevealInDesktop), None, Some(View), Some(Edit), Some(Copy), Some(LocalCopy), Some(Move), Some(Rename), Some(Mkdir),
        Some(Mkfile), Some(Delete), Some(PermanentDelete), None, Some(Find), Some(OpenCommandPrompt), Some(Pack), Some(Unpack), Some(Email),
        Some(BatchRename), Some(SplitFile), Some(CombineFiles), None, Some(ShowFileProperties), Some(CalculateChecksum), Some(ChangePermissions),
        Some(ChangeDate), None, Some(OpenTrash), Some(EmptyTrash), None, Some(CloseTab), Some(CloseWindow),
    ]);
    let m = submenu(&bar, &tr("mark_menu"));
    add(&m, &[
        Some(MarkSelectedFile), Some(MarkGroup), Some(UnmarkGroup), Some(MarkAll), Some(UnmarkAll), Some(MarkExtension), Some(InvertSelection), None,
        Some(CopyFilesToClipboard), Some(CopyFileNames), Some(CopyFileBaseNames), Some(CopyFilePaths), Some(PasteClipboardFiles), None, Some(CompareFolders),
    ]);
    let m = submenu(&bar, &tr("view_menu"));
    add(&m, &[
        Some(Refresh), Some(SwapFolders), Some(SetSameFolder), None, Some(ToggleShowFoldersFirst), Some(ToggleHiddenFiles), Some(ToggleShowParentFolder), Some(ToggleTree),
        Some(ToggleUseSinglePanel), None, Some(SortByExtension), Some(SortByName), Some(SortBySize), Some(SortByDate), Some(SortByPermissions),
        Some(SortByOwner), Some(SortByGroup), Some(ReverseSortOrder), None,
    ]);
    add(&submenu(&m, &tr("view_menu.show_hide_columns")), &[
        Some(ToggleExtensionColumn), Some(ToggleSizeColumn), Some(ToggleDateColumn), Some(TogglePermissionsColumn), Some(ToggleOwnerColumn), Some(ToggleGroupColumn),
    ]);
    add(&m, &[Some(ToggleAutoSize), None, Some(ToggleToolBar), Some(ToggleStatusBar), Some(ToggleCommandBar)]);
    let m = submenu(&bar, &tr("go_menu"));
    add(&m, &[
        Some(GoBack), Some(GoForward), None, Some(GoToHome), Some(GoToParent), Some(GoToParentInOtherPanel), Some(GoToParentInBothPanels), Some(GoToRoot), None,
        Some(ChangeLocation), Some(ConnectToServer), Some(ShowServerConnections), None,
    ]);
    add(&submenu(&m, &tr("quick_lists_menu")), &[
        Some(ShowParentFoldersQL), Some(ShowRecentLocationsQL), Some(ShowRecentExecutedFilesQL), Some(ShowBookmarksQL), Some(ShowRootFoldersQL), Some(ShowTabsQL),
    ]);
    separator(&m);
    dynamic(&m, m.numberOfItems() as usize, volume_items);
    let m = submenu(&bar, &tr("bookmarks_menu"));
    add(&m, &[Some(AddBookmark), Some(EditBookmarks), Some(ExploreBookmarks), None, Some(EditCredentials), None]);
    dynamic(&m, m.numberOfItems() as usize, bookmark_items);
    let m = submenu(&bar, &tr("window_menu"));
    add(&m, &[Some(MinimizeWindow), Some(MaximizeWindow), None, Some(SplitEqually), Some(SplitVertically), Some(SplitHorizontally), None]);
    dynamic(&submenu(&m, &tr("prefs_dialog.themes")), 0, |m| {
        let now = prefs(|p| p.theme.clone());
        for t in theme::available() {
            let n = t.clone();
            let i = menu_item(&t, move |_| set_theme(&n));
            i.setState(if t == now { NSControlStateValueOn } else { NSControlStateValueOff });
            m.addItem(&i);
        }
    });
    add(&m, &[
        None, Some(NextTab), Some(PreviousTab), Some(DuplicateTab), Some(CloseOtherTabs), Some(CloseDuplicateTabs), Some(ToggleLockTab), Some(SetTabTitle),
        Some(MoveTabToOtherPanel), Some(CloneTabToOtherPanel), None, Some(RecallPreviousWindow), Some(RecallNextWindow), Some(BringAllToFront), None,
    ]);
    dynamic(&m, m.numberOfItems() as usize, |m| {
        for (i, w) in windows().into_iter().enumerate() {
            let t = format!("{} {}", i + 1, w.window.title());
            let w = Rc::downgrade(&w);
            m.addItem(&menu_item(&t, move |_| {
                if let Some(w) = w.upgrade() {
                    w.window.makeKeyAndOrderFront(None)
                }
            }));
        }
    });
    let m = submenu(&bar, &tr("help_menu"));
    add(&m, &[Some(GoToDocumentation), Some(ShowKeyboardShortcuts), None, Some(GoToWebsite), Some(ReportBug)]);
    nsapp.setMainMenu(Some(&bar));
}

pub fn run() {
    let m = MainThreadMarker::new().expect("main thread");
    let nsapp: Retained<MuApplication> = unsafe { msg_send![<MuApplication as objc2::ClassType>::class(), sharedApplication] };
    nsapp.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let d = Delegate::alloc(m).set_ivars(());
    let d: Retained<Delegate> = unsafe { msg_send![super(d), init] };
    nsapp.setDelegate(Some(ProtocolObject::from_ref(&*d)));
    APP.with(|a| *a.delegate.borrow_mut() = Some(d));
    // A tab bar offered by the system would clash with the panels' own tabs.
    NSWindow::setAllowsAutomaticWindowTabbing(false, m);
    build_menu();
    nsapp.run();
}
