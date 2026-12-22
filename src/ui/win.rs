//! Main window: two panels, tool bar, status bar, command bar.
use super::panel::Panel;
use super::*;
use crate::actions::Action;
use crate::i18n::fmt;
use crate::sort::Column;
use crate::util;
use objc2::runtime::ProtocolObject;
use std::cell::Cell;
use std::rc::{Rc, Weak};

pub struct DelegateVars {
    may_close: Box<dyn Fn() -> bool>,
    closed: Box<dyn Fn()>,
    focused: Box<dyn Fn()>,
    resized: Box<dyn Fn()>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateVars]
    #[name = "MuWinDelegate"]
    pub struct WinDelegate;
    unsafe impl NSObjectProtocol for WinDelegate {}
    unsafe impl NSWindowDelegate for WinDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _w: &NSWindow) -> bool {
            (self.ivars().may_close)()
        }
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            (self.ivars().closed)()
        }
        #[unsafe(method(windowDidBecomeKey:))]
        fn did_focus(&self, _n: &NSNotification) {
            (self.ivars().focused)()
        }
        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _n: &NSNotification) {
            (self.ivars().resized)()
        }
    }
);
impl WinDelegate {
    pub fn new(may_close: impl Fn() -> bool + 'static, closed: impl Fn() + 'static, focused: impl Fn() + 'static, resized: impl Fn() + 'static) -> Retained<Self> {
        let v = DelegateVars { may_close: Box::new(may_close), closed: Box::new(closed), focused: Box::new(focused), resized: Box::new(resized) };
        let d = WinDelegate::alloc(mtm()).set_ivars(v);
        unsafe { msg_send![super(d), init] }
    }
}

pub struct Win {
    pub window: Retained<NSWindow>,
    pub panels: [Rc<Panel>; 2],
    pub active: Cell<usize>,
    /// When it last had the focus, as a counter.
    pub used: Cell<u64>,
    split: Retained<NSSplitView>,
    root: Retained<Area>,
    tools: Retained<Area>,
    commands: Retained<Area>,
    status: Retained<Area>,
    left_text: Retained<NSTextField>,
    right_text: Retained<NSTextField>,
    ratio: Cell<f64>,
}

const TOOLBAR: &[Option<Action>] = {
    use Action::*;
    &[
        Some(NewWindow), Some(NewTab), None, Some(GoBack), Some(GoForward), None, Some(GoToParent), Some(GoToHome), None, Some(Stop), None, Some(MarkGroup),
        Some(UnmarkGroup), None, Some(SwapFolders), Some(SetSameFolder), None, Some(Pack), Some(Unpack), None, Some(Find), None, Some(AddBookmark), Some(EditBookmarks),
        Some(EditCredentials), None, Some(ConnectToServer), Some(ShowServerConnections), Some(OpenCommandPrompt), Some(Email), None, Some(RevealInDesktop),
        Some(ShowFileProperties), None, Some(ShowPreferences),
    ]
};
const COMMANDS: [(Action, Option<Action>); 8] = {
    use Action::*;
    [
        (View, None), (Edit, None), (Copy, Some(LocalCopy)), (Move, Some(Rename)), (Mkdir, Some(Mkfile)), (Delete, Some(PermanentDelete)), (Refresh, None), (CloseWindow, None),
    ]
};
fn icon(a: Action) -> &'static str {
    use Action::*;
    match a {
        NewWindow => "macwindow.badge.plus",
        NewTab => "plus.rectangle.on.rectangle",
        GoBack => "chevron.left",
        GoForward => "chevron.right",
        GoToParent => "arrow.up",
        GoToHome => "house",
        Stop => "xmark",
        MarkGroup => "plus.circle",
        UnmarkGroup => "minus.circle",
        SwapFolders => "arrow.left.arrow.right",
        SetSameFolder => "equal",
        Pack => "archivebox",
        Unpack => "shippingbox",
        Find => "magnifyingglass",
        AddBookmark => "bookmark",
        EditBookmarks => "book",
        EditCredentials => "key",
        ConnectToServer => "network",
        ShowServerConnections => "server.rack",
        OpenCommandPrompt => "terminal",
        Email => "envelope",
        RevealInDesktop => "macwindow",
        ShowFileProperties => "info.circle",
        ShowPreferences => "gearshape",
        _ => "questionmark",
    }
}
fn hint(a: Action) -> String {
    let k = app::keymap(|m| m.keys(a).iter().find(|k| !k.is_empty()).map(|k| crate::actions::pretty(k)));
    match k {
        Some(k) => format!("{} [{k}]", a.label()),
        None => a.label(),
    }
}

thread_local!(static CLOCK: Cell<u64> = const { Cell::new(1) });

impl Win {
    /// `at`: folders for left and right; otherwise as configured.
    pub fn open(at: Option<[String; 2]>) -> Rc<Win> {
        let win = Rc::new_cyclic(|me: &Weak<Win>| {
            let panels = [0, 1].map(|i| Panel::new(i, me.clone()));
            let split = NSSplitView::initWithFrame(NSSplitView::alloc(mtm()), rect(0.0, 0.0, 900.0, 500.0));
            split.setVertical(!app::prefs(|p| p.split_horizontal));
            split.setDividerStyle(NSSplitViewDividerStyle::PaneSplitter);
            panels.iter().for_each(|p| split.addSubview(&p.root));
            let [tools, commands, status] = [0, 1, 2].map(|_| Area::new(|_| {}));
            let root = Area::new(|_| {});
            for v in [&*tools as &NSView, &split, &status, &commands] {
                root.addSubview(v);
            }
            let (left_text, right_text) = (label(""), label(""));
            left_text.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            right_text.setAlignment(NSTextAlignment::Right);
            status.addSubview(&left_text);
            status.addSubview(&right_text);
            let window = window("RustCommander", 1100.0, 700.0, &root);
            window.setMinSize(NSSize::new(480.0, 300.0));
            Win { window, panels, active: Cell::new(0), used: Cell::new(0), split, root, tools, commands, status, left_text, right_text, ratio: Cell::new(0.5) }
        });
        let w = Rc::downgrade(&win);
        win.root.set_layout(move |s| {
            if let Some(w) = w.upgrade() {
                w.layout(s)
            }
        });
        let (a, b) = (win.left_text.clone(), win.right_text.clone());
        win.status.set_layout(move |s| {
            let r = 280f64.min(s.width / 2.0);
            a.setFrame(rect(8.0, 3.0, s.width - r - 20.0, 17.0));
            b.setFrame(rect(s.width - r - 8.0, 3.0, r, 17.0));
        });
        let [c, f] = [0, 1].map(|_| Rc::downgrade(&win));
        let d = WinDelegate::new(|| true, move || {
            if let Some(w) = c.upgrade() {
                w.save_state();
                w.panels.iter().for_each(|p| p.stop());
                after(0.0, move || app::remove_window(&w.window));
            }
        }, move || {
            if let Some(w) = f.upgrade() {
                w.used.set(CLOCK.with(|c| c.replace(c.get() + 1)));
                w.panels.iter().for_each(|p| p.refresh_if_changed());
            }
        }, || {});
        win.window.setDelegate(Some(ProtocolObject::from_ref(&*d)));
        keep(&win.window, &d);
        win.used.set(CLOCK.with(|c| c.replace(c.get() + 1)));
        app::add_window(win.clone());
        if let Some([x, y, w, h]) = app::prefs(|p| p.window) {
            // Only if it is still on a screen.
            let on = NSScreen::screens(mtm()).iter().any(|s| {
                let f = s.visibleFrame();
                x + w > f.origin.x + 50.0 && x < f.origin.x + f.size.width - 50.0 && y + h > f.origin.y + 50.0 && y + h <= f.origin.y + f.size.height + 40.0
            });
            if on {
                let o = if app::windows().len() > 1 { 25.0 } else { 0.0 };
                win.window.setFrame_display(rect(x + o, y - o, w, h), true);
            }
        }
        win.rebuild_bars();
        win.restyle();
        win.root.relayout();
        win.set_ratio(0.5);
        win.show_single();
        win.panels.iter().enumerate().for_each(|(i, p)| p.restore(at.as_ref().map(|a| a[i].as_str())));
        win.focus(0);
        win.window.makeKeyAndOrderFront(None);
        let t = Rc::downgrade(&win);
        let period = app::prefs(|p| p.refresh_period);
        if period > 0 {
            let timer = every(period as f64, move || {
                if let Some(w) = t.upgrade().filter(|w| w.window.isKeyWindow() && !app::is_modal()) {
                    w.panels.iter().for_each(|p| p.refresh_if_changed());
                }
            });
            let _ = Retained::into_raw(timer); // stays scheduled; does nothing once the window is gone
        }
        win
    }

    fn layout(&self, s: NSSize) {
        let (t, st, c) = app::prefs(|p| (p.toolbar, p.status_bar, p.command_bar));
        let mut y = 0.0;
        self.tools.setHidden(!t);
        if t {
            self.tools.setFrame(rect(0.0, 0.0, s.width, 34.0));
            y = 34.0;
        }
        let mut bottom = s.height;
        self.commands.setHidden(!c);
        if c {
            bottom -= 32.0;
            self.commands.setFrame(rect(0.0, bottom, s.width, 32.0));
        }
        self.status.setHidden(!st);
        if st {
            bottom -= 22.0;
            self.status.setFrame(rect(0.0, bottom, s.width, 22.0));
        }
        self.split.setFrame(rect(0.0, y, s.width, bottom - y));
    }
    pub fn relayout(&self) {
        self.root.relayout();
        self.commands.relayout();
    }
    pub fn rebuild_bars(self: &Rc<Self>) {
        for a in [&self.tools, &self.commands] {
            a.subviews().to_vec().iter().for_each(|v| v.removeFromSuperview());
        }
        let mut x = 6.0;
        for a in TOOLBAR {
            let Some(a) = *a else {
                x += 8.0;
                continue;
            };
            let img = symbol(icon(a), &a.label()).unwrap_or_else(|| symbol("questionmark", "").unwrap());
            let b = unsafe { NSButton::buttonWithImage_target_action(&img, None, None, mtm()) };
            b.setBordered(false);
            b.setToolTip(Some(&ns(&hint(a))));
            b.setAccessibilityLabel(Some(&ns(&a.label())));
            b.setFrame(rect(x, 4.0, 28.0, 26.0));
            b.setRefusesFirstResponder(true);
            let w = Rc::downgrade(self);
            on_click(&b, move |_| {
                if let Some(w) = w.upgrade() {
                    acts::perform(&w, a)
                }
            });
            self.tools.addSubview(&b);
            x += 29.0;
        }
        let mut bs = vec![];
        for (a, shifted) in COMMANDS {
            let k = app::keymap(|m| crate::actions::pretty(m.keys(a)[0]));
            let w = Rc::downgrade(self);
            let b = button(format!("{k} {}", a.label().trim_end_matches("...")).trim(), move |_| {
                let shift = NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift);
                if let Some(w) = w.upgrade() {
                    acts::perform(&w, shifted.filter(|_| shift).unwrap_or(a))
                }
            });
            let tip = shifted.map_or(hint(a), |s| format!("{}\n⇧ {}", hint(a), hint(s)));
            b.setToolTip(Some(&ns(&tip)));
            b.setRefusesFirstResponder(true);
            if let Some(c) = b.cell() {
                c.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            }
            self.commands.addSubview(&b);
            bs.push(b);
        }
        self.commands.set_layout(move |s| {
            let w = (s.width - 8.0) / bs.len() as f64;
            bs.iter().enumerate().for_each(|(i, b)| b.setFrame(rect(4.0 + i as f64 * w, 2.0, w - 2.0, 28.0)));
        });
        self.commands.relayout();
    }
    pub fn restyle(&self) {
        // Toolbar, tabs and buttons are drawn by the system, only in light or dark.
        self.window.setAppearance(fitting_appearance("file_table/normal/background").as_deref());
        let (c, bg) = themed_pair("status_bar", NSColor::labelColor, NSColor::windowBackgroundColor);
        self.status.fill(Some(bg));
        for t in [&self.left_text, &self.right_text] {
            t.setTextColor(Some(&c));
        }
        self.panels.iter().for_each(|p| p.restyle());
    }

    pub fn active(&self) -> Rc<Panel> {
        self.panels[self.active.get()].clone()
    }
    pub fn other(&self) -> Rc<Panel> {
        self.panels[1 - self.active.get()].clone()
    }
    pub fn focus(&self, i: usize) {
        self.window.makeFirstResponder(Some(&self.panels[i].table));
    }
    /// Called by a panel that got the keyboard focus.
    pub fn activated(&self, i: usize) {
        self.active.set(i);
        self.panels.iter().for_each(|p| p.repaint());
        self.show_single();
        self.update_status();
    }
    fn show_single(&self) {
        let single = app::prefs(|p| p.single_panel);
        for (i, p) in self.panels.iter().enumerate() {
            let hide = single && i != self.active.get();
            if p.root.isHidden() != hide {
                p.root.setHidden(hide);
                self.split.adjustSubviews();
            }
        }
    }
    pub fn toggle_single(&self) {
        app::set_prefs(|p| p.single_panel ^= true);
        self.show_single();
        if !app::prefs(|p| p.single_panel) {
            self.set_ratio(0.5);
        }
    }
    pub fn set_ratio(&self, r: f64) {
        self.ratio.set(r);
        let s = self.split.bounds().size;
        let len = if self.split.isVertical() { s.width } else { s.height };
        self.split.setPosition_ofDividerAtIndex((len - self.split.dividerThickness()) * r, 0);
    }
    pub fn set_split(&self, horizontal: bool) {
        app::set_prefs(|p| p.split_horizontal = horizontal);
        self.split.setVertical(!horizontal);
        self.split.adjustSubviews();
        self.set_ratio(0.5);
    }

    pub fn update_title(&self) {
        self.window.setTitle(&ns(&self.active().loc().display()));
    }
    pub fn update_status(&self) {
        let p = self.active();
        self.update_title();
        if let Some(s) = p.message() {
            self.left_text.setStringValue(&ns(&s));
        } else {
            let (n, size, total) = p.marked_stats();
            let s = match (n, p.current()) {
                (0, Some(e)) => {
                    let size = if e.dir { String::new() } else { e.size.map(|s| format!(" - {}", util::size_column(s, app::prefs(|p| p.compact_size)))).unwrap_or_default() };
                    let link = p.link_target().map(|t| format!(" → {t}")).unwrap_or_default();
                    format!("{}{link}{size}", e.name)
                }
                (0, None) => fmt("status_bar.selected_files", &["0", &total.to_string()]),
                _ => format!("{} - {}", fmt("status_bar.selected_files", &[&n.to_string(), &total.to_string()]), util::size_short(size)),
            };
            self.left_text.setStringValue(&ns(&s));
        }
        let space = p.space().map(|(free, total)| {
            format!("{}, {}", fmt("status_bar.volume_free", &[&util::size_short(free)]), fmt("status_bar.volume_capacity", &[&util::size_short(total)]))
        });
        self.right_text.setStringValue(&ns(&space.unwrap_or_default()));
    }

    /// Check marks in the menus.
    pub fn is_on(&self, a: Action) -> bool {
        use Action::*;
        let p = self.active();
        let col = |c: Column| p.columns.borrow().contains(&c);
        let by = |c: Column| p.sort.get().by == c;
        match a {
            ToggleShowFoldersFirst => app::prefs(|p| p.folders_first),
            ToggleHiddenFiles => app::prefs(|p| p.show_hidden),
            ToggleShowParentFolder => app::prefs(|p| p.show_parent),
            ToggleTree => p.tree_shown(),
            ToggleUseSinglePanel => app::prefs(|p| p.single_panel),
            ToggleAutoSize => app::prefs(|p| p.auto_size_columns),
            ToggleToolBar => app::prefs(|p| p.toolbar),
            ToggleStatusBar => app::prefs(|p| p.status_bar),
            ToggleCommandBar => app::prefs(|p| p.command_bar),
            ToggleLockTab => p.locked(),
            SplitVertically => !app::prefs(|p| p.split_horizontal),
            SplitHorizontally => app::prefs(|p| p.split_horizontal),
            ReverseSortOrder => !p.sort.get().asc,
            ToggleExtensionColumn => col(Column::Extension),
            ToggleSizeColumn => col(Column::Size),
            ToggleDateColumn => col(Column::Date),
            TogglePermissionsColumn => col(Column::Permissions),
            ToggleOwnerColumn => col(Column::Owner),
            ToggleGroupColumn => col(Column::Group),
            SortByExtension => by(Column::Extension),
            SortByName => by(Column::Name),
            SortBySize => by(Column::Size),
            SortByDate => by(Column::Date),
            SortByPermissions => by(Column::Permissions),
            SortByOwner => by(Column::Owner),
            SortByGroup => by(Column::Group),
            _ => false,
        }
    }

    /// A key press in this window that no text field wants. True when used.
    pub fn key(self: &Rc<Self>, k: &str, e: &NSEvent) -> bool {
        let i = self.window.firstResponder().and_then(|r| self.panels.iter().position(|p| same(&p.table, &r)));
        if let Some(i) = i
            && self.panels[i].quick_key(k, e)
        {
            return true;
        }
        match app::keymap(|m| m.find(k)) {
            // Tab & co. must keep working in the tree, on buttons etc.
            Some(a) if i.is_some() || k.contains("CMD+") || (k.starts_with('F') && k.len() > 1) => {
                acts::perform(self, a);
                true
            }
            _ => i.is_some() && self.panels[i.unwrap()].start_quick_search(k, e),
        }
    }

    pub fn save_state(&self) {
        let f = self.window.frame();
        app::set_prefs(|p| {
            p.window = Some([f.origin.x, f.origin.y, f.size.width, f.size.height]);
            p.left = self.panels[0].state();
            p.right = self.panels[1].state();
        });
    }
    pub fn reload_all(&self) {
        self.panels.iter().for_each(|p| p.reload());
    }
}
