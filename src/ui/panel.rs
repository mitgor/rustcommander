//! One side of the window: location bar, tabs, file table, optional folder tree.
use super::list::List;
use super::win::Win;
use super::*;
use crate::actions::Action;
use crate::conf::{PanelState, TabState};
use crate::i18n::tr;
use crate::jobs::Item;
use crate::sort::{Column, Sort};
use crate::util;
use crate::vfs::{self, Entry, Loc, Need};
use objc2::ClassType;
use objc2::runtime::ProtocolObject;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::rc::{Rc, Weak};
use std::time::Instant;

/// Marks drags that start in this app; the files themselves are in `app::parcel`.
const PARCEL: &str = "io.github.mitgor.rustcommander.files";

#[derive(Clone)]
pub enum To {
    Loc(Loc),
    Text(String),
}
impl To {
    pub fn text(&self) -> String {
        match self {
            To::Loc(l) => l.display(),
            To::Text(s) => s.clone(),
        }
    }
}

#[derive(Clone)]
struct Tab {
    at: To,
    locked: bool,
    title: String,
    back: Vec<To>,
    fwd: Vec<To>,
    sel: Option<String>,
}
impl Tab {
    fn new(at: To) -> Tab {
        Tab { at, locked: false, title: String::new(), back: vec![], fwd: vec![], sel: None }
    }
    fn label(&self) -> String {
        let n = if self.title.is_empty() { self.at.text().trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string() } else { self.title.clone() };
        let n = if n.is_empty() { "/".into() } else { n };
        if self.locked { format!("🔒 {n}") } else { n }
    }
}

/// How a navigation changes the tab's history.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    New,
    Back,
    Forward,
    /// Same folder again, or a tab being shown.
    Stay,
}
struct Listing {
    loc: Loc,
    entries: Vec<Entry>,
    select: Option<String>,
    space: Option<(u64, u64)>,
    stamp: Option<i64>,
}
struct Quick {
    text: String,
    /// Restarts the time-out with every key.
    serial: u64,
    miss: bool,
}

pub struct TableVars {
    panel: RefCell<Weak<Panel>>,
}
define_class!(
    #[unsafe(super(NSTableView, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TableVars]
    #[name = "MuFileTable"]
    pub struct FileTable;
    impl FileTable {
        #[unsafe(method(becomeFirstResponder))]
        fn focused(&self) -> bool {
            let r: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if let Some(p) = self.panel() {
                p.got_focus();
            }
            r
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _e: &NSEvent) {
            // Every key with a meaning was handled before it got here.
            beep();
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let row = self.rowAtPoint(self.convertPoint_fromView(e.locationInWindow(), None));
            let m = e.modifierFlags();
            if let (Ok(row), Some(p)) = (usize::try_from(row), self.panel())
                && m.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Shift)
            {
                if let Some(w) = self.window() {
                    w.makeFirstResponder(Some(self));
                }
                p.quick_end();
                if m.contains(NSEventModifierFlags::Shift) { p.mark_range(p.row(), row) } else { p.toggle_mark(row) }
                p.set_row(row);
                return;
            }
            if let Some(p) = self.panel() {
                p.quick_end();
                if row < 0 {
                    // AppKit would take the cursor away, and there always has to be one.
                    p.take_focus();
                    return;
                }
            }
            unsafe { msg_send![super(self), mouseDown: e] }
        }
        #[unsafe(method_id(menuForEvent:))]
        fn context_menu(&self, e: &NSEvent) -> Option<Retained<NSMenu>> {
            self.popup(e)
        }
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn drag_mask(&self, _s: &NSDraggingSession, _c: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Generic
        }
    }
);
impl FileTable {
    fn popup(&self, e: &NSEvent) -> Option<Retained<NSMenu>> {
        let p = self.panel()?;
        let row = self.rowAtPoint(self.convertPoint_fromView(e.locationInWindow(), None));
        if let Some(w) = self.window() {
            w.makeFirstResponder(Some(self));
        }
        if row >= 0 {
            p.set_row(row as usize);
        }
        Some(acts::context_menu(&p.win()?, row >= 0))
    }
    fn panel(&self) -> Option<Rc<Panel>> {
        self.ivars().panel.borrow().upgrade()
    }
}

#[derive(Default)]
struct RowVars {
    back: RefCell<Option<Retained<NSColor>>>,
    selected: RefCell<Option<Retained<NSColor>>>,
    outline: RefCell<Option<Retained<NSColor>>>,
}
define_class!(
    /// Paints a row in the theme's colours.
    #[unsafe(super(NSTableRowView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RowVars]
    #[name = "MuRowView"]
    struct RowView;
    impl RowView {
        #[unsafe(method(drawBackgroundInRect:))]
        fn back(&self, _r: NSRect) {
            if let Some(c) = &*self.ivars().back.borrow() {
                c.setFill();
                // Some of the system's colours are translucent.
                NSRectFillUsingOperation(self.bounds(), NSCompositingOperation::SourceOver);
            }
        }
        #[unsafe(method(drawSelectionInRect:))]
        fn sel(&self, _r: NSRect) {
            if let Some(c) = &*self.ivars().selected.borrow() {
                c.setFill();
                NSRectFill(self.bounds());
            }
            if let Some(c) = &*self.ivars().outline.borrow() {
                c.setFill();
                NSFrameRect(self.bounds());
            }
        }
    }
);

pub struct SourceVars {
    panel: Weak<Panel>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SourceVars]
    #[name = "MuPanelSource"]
    pub struct Source;
    unsafe impl NSObjectProtocol for Source {}
    unsafe impl NSControlTextEditingDelegate for Source {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, c: &NSControl, _t: &NSTextView, s: objc2::runtime::Sel) -> bool {
            self.finish(c, s)
        }
        #[unsafe(method(controlTextDidEndEditing:))]
        fn ended(&self, n: &NSNotification) {
            // Focus went elsewhere: same as Esc.
            if let (Some(p), Some(o)) = (self.ivars().panel.upgrade(), n.object()) {
                if same(&o, &p.location) { p.show_location() } else { p.rename_done(End::Lost) }
            }
        }
    }
    unsafe impl NSTextFieldDelegate for Source {}
    unsafe impl NSTableViewDataSource for Source {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, _t: &NSTableView) -> isize {
            self.ivars().panel.upgrade().map_or(0, |p| p.rows.borrow().len() as isize)
        }
        #[unsafe(method(tableView:writeRowsWithIndexes:toPasteboard:))]
        fn drag(&self, _t: &NSTableView, rows: &NSIndexSet, pb: &NSPasteboard) -> bool {
            self.start_drag(rows, pb)
        }
        #[unsafe(method(tableView:validateDrop:proposedRow:proposedDropOperation:))]
        fn validate(&self, t: &NSTableView, info: &ProtocolObject<dyn NSDraggingInfo>, row: isize, _op: NSTableViewDropOperation) -> NSDragOperation {
            self.may_drop(t, info, row)
        }
        #[unsafe(method(tableView:acceptDrop:row:dropOperation:))]
        fn accept(&self, _t: &NSTableView, info: &ProtocolObject<dyn NSDraggingInfo>, row: isize, _op: NSTableViewDropOperation) -> bool {
            self.dropped(info, row)
        }
    }
    unsafe impl NSTableViewDelegate for Source {
        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view(&self, _t: &NSTableView, row: isize) -> Option<Retained<NSTableRowView>> {
            let v = RowView::alloc(mtm()).set_ivars(RowVars::default());
            let v: Retained<RowView> = unsafe { msg_send![super(v), initWithFrame: rect(0.0, 0.0, 10.0, 10.0)] };
            if let Some(p) = self.ivars().panel.upgrade() {
                p.style_row(&v, row as usize);
            }
            Some(Retained::into_super(v))
        }
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn cell(&self, t: &NSTableView, c: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            self.ivars().panel.upgrade().and_then(|p| p.cell(t, c?, row as usize))
        }
        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection(&self, _n: &NSNotification) {
            if let Some(p) = self.ivars().panel.upgrade() {
                p.moved();
            }
        }
        #[unsafe(method(tableView:didClickTableColumn:))]
        fn header(&self, _t: &NSTableView, c: &NSTableColumn) {
            if let (Some(p), Some(c)) = (self.ivars().panel.upgrade(), column(c)) {
                p.sort_by(c);
            }
        }
        #[unsafe(method(tableView:shouldEditTableColumn:row:))]
        fn edit(&self, _t: &NSTableView, _c: Option<&NSTableColumn>, _row: isize) -> bool {
            false
        }
        #[unsafe(method_id(tableView:typeSelectStringForTableColumn:row:))]
        fn type_select(&self, _t: &NSTableView, _c: Option<&NSTableColumn>, _row: isize) -> Option<Retained<NSString>> {
            None
        }
    }
);

impl Source {
    fn finish(&self, c: &NSControl, s: objc2::runtime::Sel) -> bool {
        let Some(p) = self.ivars().panel.upgrade() else { return false };
        let end = [(sel!(insertNewline:), End::Accept), (sel!(insertTab:), End::Next), (sel!(cancelOperation:), End::Cancel)].into_iter().find(|x| x.0 == s);
        let Some((_, end)) = end else { return false };
        if same(c, &p.location) { p.location_done(end) } else { p.rename_done(end) }
        true
    }
    fn start_drag(&self, rows: &NSIndexSet, pb: &NSPasteboard) -> bool {
        let Some(p) = self.ivars().panel.upgrade() else { return false };
        let row = rows.firstIndex();
        if p.is_parent_row(row) {
            return false;
        }
        p.set_row(row);
        // Dragging a marked file drags all of them.
        let on_mark = p.current().is_some_and(|e| p.marks.borrow().contains(&e.name));
        let items = if on_mark { p.selected() } else { p.current_item().into_iter().collect() };
        put_files(pb, items)
    }
    fn may_drop(&self, t: &NSTableView, info: &ProtocolObject<dyn NSDraggingInfo>, row: isize) -> NSDragOperation {
        let Some(p) = self.ivars().panel.upgrade() else { return NSDragOperation::None };
        let on = usize::try_from(row).ok().filter(|r| p.rows.borrow().get(*r).is_some_and(|e| e.dir));
        t.setDropRow_dropOperation(on.map_or(-1, |r| r as isize), NSTableViewDropOperation::On);
        let own = info.draggingSource().is_some_and(|s| same(&s, &p.table));
        if own && on.is_none() {
            return NSDragOperation::None;
        }
        if info.draggingSourceOperationMask() == NSDragOperation::Move || info.draggingSourceOperationMask() == NSDragOperation::Generic { NSDragOperation::Move } else { NSDragOperation::Copy }
    }
    fn dropped(&self, info: &ProtocolObject<dyn NSDraggingInfo>, row: isize) -> bool {
        let Some(p) = self.ivars().panel.upgrade() else { return false };
        let dir = match usize::try_from(row).ok().and_then(|r| p.target_of(r)) {
            Some(l) => l,
            None => p.loc(),
        };
        // Holding Cmd means move, as in Finder.
        let mv = matches!(info.draggingSourceOperationMask(), NSDragOperation::Move | NSDragOperation::Generic);
        let files = get_files(&info.draggingPasteboard());
        let Some(w) = p.win() else { return false };
        // The drag has to finish before a dialog can come up.
        after(0.0, move || acts::drop_files(&w, files, dir, mv));
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Accept,
    Next,
    Cancel,
    Lost,
}

/// Puts files on a pasteboard: as URLs for other apps where possible, and always for ourselves.
pub fn put_files(pb: &NSPasteboard, items: Vec<Item>) -> bool {
    if items.is_empty() {
        return false;
    }
    pb.clearContents();
    let urls: Vec<_> = items.iter().filter_map(|(l, _)| l.local_path()).map(|p| ProtocolObject::from_retained(file_url(&p))).collect();
    if !urls.is_empty() {
        pb.writeObjects(&NSArray::from_retained_slice(&urls));
    }
    // Lets us tell later whether the pasteboard still holds what we put there.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mark = format!("{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let t = ns(PARCEL);
    unsafe { pb.addTypes_owner(&NSArray::from_slice(&[&*t]), None) };
    pb.setString_forType(&ns(&mark), &t);
    app::set_parcel(pb.name().to_string(), mark, items);
    true
}
pub enum Files {
    Items(Vec<Item>),
    Paths(Vec<String>),
}
pub fn get_files(pb: &NSPasteboard) -> Files {
    if let Some(v) = pb.stringForType(&ns(PARCEL)).and_then(|s| app::parcel(&pb.name().to_string(), &s.to_string())) {
        return Files::Items(v);
    }
    let v = unsafe { pb.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), None) };
    let v = v.iter().flat_map(|a| a.iter()).filter_map(|o| o.downcast::<NSURL>().ok()).filter(|u| u.isFileURL());
    Files::Paths(v.filter_map(|u| u.path()).map(|s| s.to_string()).collect())
}

fn column(c: &NSTableColumn) -> Option<Column> {
    let id = c.identifier().to_string();
    Column::ALL.into_iter().find(|c| c.key() == id)
}

pub fn icon(e: &Entry, l: Option<std::path::PathBuf>) -> Retained<NSImage> {
    thread_local!(static CACHE: RefCell<HashMap<String, Retained<NSImage>>> = Default::default());
    let ws = NSWorkspace::sharedWorkspace();
    let ext = e.ext().to_lowercase();
    // Apps and the like have their own icons; everything else goes by type.
    if e.dir && !ext.is_empty() && matches!(ext.as_str(), "app" | "prefpane" | "photoslibrary" | "bundle")
        && let Some(p) = l
    {
        let i = ws.iconForFile(&ns(&p.to_string_lossy()));
        i.setSize(NSSize::new(16.0, 16.0));
        return i;
    }
    let key = if e.dir { "/".into() } else { ext };
    CACHE.with(|c| {
        c.borrow_mut().entry(key.clone()).or_insert_with(|| {
            #[allow(deprecated)]
            let i = if key == "/" { ws.iconForFile(&ns("/usr")) } else { ws.iconForFileType(&ns(if key.is_empty() { "public.data" } else { &key })) };
            i.setSize(NSSize::new(16.0, 16.0));
            i
        }).clone()
    })
}

struct Tree {
    list: List,
    nodes: Rc<RefCell<Vec<(Loc, usize, bool)>>>,
}

pub struct Panel {
    side: usize,
    win: Weak<Win>,
    pub root: Retained<Area>,
    pub table: Retained<FileTable>,
    pub location: Retained<NSTextField>,
    drive: Retained<NSButton>,
    tabs_bar: Retained<NSSegmentedControl>,
    scroll: Retained<NSScrollView>,
    source: Retained<Source>,
    loc: RefCell<Loc>,
    rows: RefCell<Vec<Entry>>,
    all: RefCell<Vec<Entry>>,
    /// The first row is "..".
    has_parent: Cell<bool>,
    marks: RefCell<HashSet<String>>,
    tabs: RefCell<Vec<Tab>>,
    tab: Cell<usize>,
    pub sort: Cell<Sort>,
    pub columns: RefCell<Vec<Column>>,
    quick: RefCell<Option<Quick>>,
    /// Number of the latest navigation; results of older ones are dropped.
    serial: Cell<u64>,
    loading: Cell<Option<Instant>>,
    space: Cell<Option<(u64, u64)>>,
    stamp: Cell<Option<i64>>,
    checking: Cell<bool>,
    renaming: RefCell<Option<(usize, String, Retained<NSTextField>)>>,
    /// What is being loaded is another folder.
    leaving: Cell<bool>,
    /// The tab whose files are shown while another one is being loaded.
    tab_from: Cell<Option<usize>>,
    tree: RefCell<Option<Tree>>,
    font: RefCell<Retained<NSFont>>,
}

impl Panel {
    pub fn new(side: usize, win: Weak<Win>) -> Rc<Panel> {
        let st = app::prefs(|p| if side == 0 { p.left.clone() } else { p.right.clone() });
        let p = Rc::new_cyclic(|me: &Weak<Panel>| {
            let table = FileTable::alloc(mtm()).set_ivars(TableVars { panel: RefCell::new(me.clone()) });
            let table: Retained<FileTable> = unsafe { msg_send![super(table), initWithFrame: rect(0.0, 0.0, 400.0, 300.0)] };
            let source = Source::alloc(mtm()).set_ivars(SourceVars { panel: me.clone() });
            let source: Retained<Source> = unsafe { msg_send![super(source), init] };
            let w = me.clone();
            let drive = button("", move |b| {
                if let (Some(p), Some(b)) = (w.upgrade(), b.downcast_ref::<NSView>()) {
                    p.drive_menu(b)
                }
            });
            drive.setImage(symbol("internaldrive", "Drives and bookmarks").as_deref());
            drive.setImagePosition(NSCellImagePosition::ImageOnly);
            drive.setRefusesFirstResponder(true);
            Panel {
                side, win, root: Area::new(|_| {}), table, location: text_field(""), drive, tabs_bar: NSSegmentedControl::new(mtm()),
                scroll: NSScrollView::initWithFrame(NSScrollView::alloc(mtm()), rect(0.0, 0.0, 400.0, 300.0)), source,
                loc: RefCell::new(Loc::local(vfs::home())), rows: Default::default(), all: Default::default(), has_parent: Cell::new(false),
                marks: Default::default(), tabs: RefCell::new(vec![Tab::new(To::Loc(Loc::local(vfs::home())))]), tab: Cell::new(0),
                sort: Cell::new(st.sort), columns: RefCell::new(st.columns), quick: Default::default(), serial: Cell::new(0), loading: Cell::new(None),
                space: Cell::new(None), stamp: Cell::new(None), checking: Cell::new(false), renaming: Default::default(), leaving: Default::default(), tab_from: Default::default(), tree: Default::default(),
                font: RefCell::new(NSFont::systemFontOfSize(13.0)),
            }
        });
        p.build();
        if st.tree {
            p.toggle_tree();
        }
        p
    }
    fn build(self: &Rc<Self>) {
        let t = &self.table;
        t.setStyle(NSTableViewStyle::Plain);
        t.setAllowsEmptySelection(true);
        t.setAllowsMultipleSelection(false);
        t.setAllowsColumnReordering(false);
        t.setIntercellSpacing(NSSize::new(4.0, 0.0));
        t.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::NoColumnAutoresizing);
        t.setAccessibilityLabel(Some(&ns(if self.side == 0 { "Left panel files" } else { "Right panel files" })));
        unsafe {
            t.setDataSource(Some(ProtocolObject::from_ref(&*self.source)));
            t.setDelegate(Some(ProtocolObject::from_ref(&*self.source)));
            t.registerForDraggedTypes(&NSArray::from_slice(&[NSPasteboardTypeFileURL, &*ns(PARCEL)]));
        }
        let me = Rc::downgrade(self);
        let dbl = Target::new(move |_| {
            if let Some(p) = me.upgrade()
                && p.table.clickedRow() >= 0
                && let Some(w) = p.win()
            {
                acts::perform(&w, Action::Open)
            }
        });
        unsafe {
            t.setTarget(Some(&dbl));
            t.setDoubleAction(Some(sel!(fire:)));
        }
        keep(t, &dbl);
        self.scroll.setDocumentView(Some(t));
        self.scroll.setHasVerticalScroller(true);
        self.scroll.setHasHorizontalScroller(false);
        self.location.setAccessibilityLabel(Some(&ns(&tr("location"))));
        unsafe { self.location.setDelegate(Some(ProtocolObject::from_ref(&*self.source))) };
        self.tabs_bar.setSegmentStyle(NSSegmentStyle::Rounded);
        self.tabs_bar.setRefusesFirstResponder(true);
        let me = Rc::downgrade(self);
        on_click(&self.tabs_bar, move |_| {
            if let Some(p) = me.upgrade() {
                p.show_tab(p.tabs_bar.selectedSegment().max(0) as usize);
                p.take_focus();
            }
        });
        if let Some(h) = t.headerView() {
            let m = app::new_menu("");
            use Action::*;
            app::add(&m, &[
                Some(ToggleExtensionColumn), Some(ToggleSizeColumn), Some(ToggleDateColumn), Some(TogglePermissionsColumn), Some(ToggleOwnerColumn),
                Some(ToggleGroupColumn), None, Some(ToggleAutoSize),
            ]);
            unsafe { h.setMenu(Some(&m)) };
        }
        for v in [&*self.drive as &NSView, &self.location, &self.tabs_bar, &self.scroll] {
            self.root.addSubview(v);
        }
        let me = Rc::downgrade(self);
        self.root.set_layout(move |s| {
            let Some(p) = me.upgrade() else { return };
            p.drive.setFrame(rect(2.0, 2.0, 34.0, 26.0));
            p.location.setFrame(rect(40.0, 4.0, s.width - 44.0, 22.0));
            let mut y = 30.0;
            let tabs = p.tabs.borrow().len() > 1 || app::prefs(|p| p.always_show_tabs);
            p.tabs_bar.setHidden(!tabs);
            if tabs {
                let n = p.tabs_bar.segmentCount().max(1) as f64;
                let w = ((s.width - 8.0) / n - 4.0).min(180.0);
                (0..n as isize).for_each(|i| p.tabs_bar.setWidth_forSegment(w, i));
                p.tabs_bar.setFrame(rect(4.0, y, s.width - 8.0, 24.0));
                y += 27.0;
            }
            let mut x = 0.0;
            if let Some(t) = &*p.tree.borrow() {
                x = (s.width * 0.35).min(260.0);
                t.list.scroll.setFrame(rect(0.0, y, x, s.height - y));
            }
            p.scroll.setFrame(rect(x, y, s.width - x, s.height - y));
            p.fit_columns();
        });
        self.build_columns();
    }
    /// Shows the tabs of the last session, or `at`.
    pub fn restore(self: &Rc<Self>, at: Option<&str>) {
        let st = app::prefs(|p| {
            let mut s = if self.side == 0 { p.left.clone() } else { p.right.clone() };
            let start = if self.side == 0 { &p.startup_left } else { &p.startup_right };
            if p.startup == "custom" && !start.is_empty() {
                s.tabs = vec![TabState { path: start.clone(), locked: false, title: String::new() }];
            }
            s
        });
        let mut tabs: Vec<Tab> = st.tabs.iter().map(|t| Tab { locked: t.locked, title: t.title.clone(), ..Tab::new(To::Text(t.path.clone())) }).collect();
        if let Some(a) = at {
            tabs = vec![Tab::new(To::Text(a.into()))];
        }
        if tabs.is_empty() {
            tabs.push(Tab::new(To::Text(vfs::home())));
        }
        let i = st.current.min(tabs.len() - 1);
        let to = tabs[i].at.clone();
        *self.tabs.borrow_mut() = tabs;
        self.tab.set(i);
        self.update_tabs();
        self.go(to, None, Step::Stay);
    }
    pub fn state(&self) -> PanelState {
        let tabs = self.tabs.borrow().iter().map(|t| {
            // Never writes passwords: locations are shown without them.
            TabState { path: t.at.text(), locked: t.locked, title: t.title.clone() }
        }).collect();
        PanelState { tabs, current: self.tab.get(), sort: self.sort.get(), columns: self.columns.borrow().clone(), tree: self.tree_shown() }
    }
    pub fn win(&self) -> Option<Rc<Win>> {
        self.win.upgrade()
    }
    pub fn loc(&self) -> Loc {
        self.loc.borrow().clone()
    }
    pub fn space(&self) -> Option<(u64, u64)> {
        self.space.get()
    }
    fn is_active(&self) -> bool {
        self.win().is_none_or(|w| w.active.get() == self.side)
    }
    fn got_focus(&self) {
        if let Some(w) = self.win() {
            w.activated(self.side);
        }
    }
    pub fn take_focus(&self) {
        if let Some(w) = self.win() {
            w.focus(self.side);
        }
    }

    // ---- navigation ----

    pub fn go_text(self: &Rc<Self>, s: &str) {
        self.go(To::Text(s.into()), None, Step::New);
    }
    pub fn go_loc(self: &Rc<Self>, l: Loc) {
        self.go(To::Loc(l), None, Step::New);
    }
    pub fn go_select(self: &Rc<Self>, l: Loc, name: &str) {
        self.go(To::Loc(l), Some(name.into()), Step::New);
    }
    pub fn go_parent(self: &Rc<Self>) {
        let l = self.loc();
        if let Some(p) = l.parent() {
            self.go(To::Loc(p), Some(l.name()), Step::New);
        }
    }
    pub fn go_history(self: &Rc<Self>, back: bool) {
        let to = {
            let t = self.tabs.borrow();
            let t = &t[self.tab.get()];
            if back { t.back.last().cloned() } else { t.fwd.last().cloned() }
        };
        if let Some(to) = to {
            let here = self.loc();
            self.go(to, Some(here.name()), if back { Step::Back } else { Step::Forward });
        }
    }
    pub fn reload(self: &Rc<Self>) {
        self.reload_with(None);
    }
    pub fn reload_select(self: &Rc<Self>, name: &str) {
        self.reload_with(Some(name.into()));
    }
    fn reload_with(self: &Rc<Self>, select: Option<String>) {
        // Whoever is on the way to another folder or tab gets there; this one is no longer of interest.
        if self.loading.get().is_some() && (self.leaving.get() || self.tab_from.get().is_some()) {
            return;
        }
        self.go(To::Loc(self.loc()), select, Step::Stay);
    }
    /// After a tab could not be shown: back to the one whose files are still on screen.
    fn tab_back(&self) {
        if let Some(i) = self.tab_from.take().filter(|i| *i < self.tabs.borrow().len()) {
            self.tab.set(i);
            self.update_tabs();
        }
    }
    pub fn stop(&self) {
        self.serial.set(self.serial.get() + 1);
        self.loading.set(None);
        self.tab_back();
        self.quick_end();
        self.show_location();
    }

    fn go(self: &Rc<Self>, to: To, select: Option<String>, step: Step) {
        self.quick_end();
        let n = self.serial.get() + 1;
        self.serial.set(n);
        self.loading.set(Some(Instant::now()));
        self.leaving.set(step != Step::Stay);
        let me = Rc::downgrade(self);
        after(0.4, move || {
            if let Some(p) = me.upgrade().filter(|p| p.serial.get() == n && p.loading.get().is_some())
                && let Some(w) = p.win()
            {
                w.update_status()
            }
        });
        let (t, me) = (to.clone(), Rc::downgrade(self));
        spawn(move || load(&t, select), move |r| {
            let Some(p) = me.upgrade().filter(|p| p.serial.get() == n) else { return };
            p.loading.set(None);
            match r {
                Ok(l) => p.arrived(l, step),
                Err(e) => p.failed(to, e, step),
            }
        });
    }
    fn failed(self: &Rc<Self>, to: To, e: io::Error, step: Step) {
        self.show_location();
        if let Some(n) = Need::of(&e) {
            if let Need::Password { archive } = n {
                if let Some(pw) = form::archive_password(archive) {
                    crate::vfs::archive::set_password(archive, &pw);
                    return self.go(to, None, step);
                }
            } else if let Some(url) = form::satisfy(n) {
                return self.go(if url.is_empty() { to } else { To::Text(url) }, None, step);
            }
        } else if step == Step::Stay {
            // A folder that is gone (or a server that is not there at start): go to what is left of it.
            let me = Rc::downgrade(self);
            let l = match &to {
                To::Loc(l) => Some(l.clone()),
                To::Text(t) if t.starts_with('/') => Some(Loc::local(t)),
                _ => None,
            };
            return spawn(move || nearest(l), move |l| {
                if let Some(p) = me.upgrade() {
                    p.go(To::Loc(l), None, Step::New)
                }
            });
        } else {
            form::error(&tr("table.folder_access_error_title"), &format!("{}\n\n{e}", to.text()));
        }
        self.tab_back();
        if let Some(w) = self.win() {
            w.update_status();
        }
    }
    fn arrived(self: &Rc<Self>, l: Listing, step: Step) {
        let old = self.loc();
        let same = old.display() == l.loc.display();
        let switched = self.tab_from.take().is_some();
        let stay = same && step == Step::Stay && !switched;
        if stay && self.renaming.borrow().is_some() {
            return;
        }
        // The cursor may have moved since loading began.
        let select = l.select.or_else(|| self.current().filter(|_| stay).map(|e| e.name));
        {
            let mut tabs = self.tabs.borrow_mut();
            let mut i = self.tab.get();
            if tabs[i].locked && !same && step != Step::Stay {
                // A locked tab keeps its folder.
                tabs.insert(i + 1, Tab::new(To::Loc(l.loc.clone())));
                i += 1;
                self.tab.set(i);
            } else {
                let t = &mut tabs[i];
                match step {
                    Step::New if !same => {
                        t.back.push(To::Loc(old.clone()));
                        t.fwd.clear();
                    }
                    Step::Back => {
                        t.back.pop();
                        t.fwd.push(To::Loc(old.clone()));
                    }
                    Step::Forward => {
                        t.fwd.pop();
                        t.back.push(To::Loc(old.clone()));
                    }
                    _ => {}
                }
                if t.back.len() > 200 {
                    t.back.remove(0);
                }
                t.at = To::Loc(l.loc.clone());
            }
        }
        if !same {
            self.marks.borrow_mut().clear();
            let d = l.loc.display();
            app::remember(&d);
        }
        self.space.set(l.space);
        self.stamp.set(l.stamp);
        *self.loc.borrow_mut() = l.loc;
        *self.all.borrow_mut() = l.entries;
        if !stay || self.location.currentEditor().is_none() {
            self.show_location();
        }
        self.update_tabs();
        self.arrange(select, if same { self.row() } else { 0 });
        self.update_tree();
    }

    /// Filters, sorts and shows what was listed. The cursor goes to `select`, else to `row`.
    pub fn arrange(&self, select: Option<String>, row: usize) {
        self.end_rename_quietly();
        let sort = self.sort.get();
        let root = self.loc.borrow().path == "/" && self.loc.borrow().local_path().is_some();
        let (mut v, parent) = app::prefs(|p| {
            let mut v: Vec<Entry> = self.all.borrow().iter().filter(|e| {
                (p.show_hidden || !e.hidden) && (p.show_ds_store || e.name != ".DS_Store")
                    && (p.show_system_folders || !root || !SYSTEM.contains(&e.name.as_str()))
            }).cloned().collect();
            crate::sizes::fill(&self.loc.borrow(), &mut v);
            v.sort_by(|a, b| crate::sort::compare(a, b, sort, p.folders_first, p.natural_sort));
            (v, p.show_parent && self.loc.borrow().parent().is_some())
        });
        self.has_parent.set(parent);
        if parent {
            v.insert(0, Entry::new("..", true));
        }
        {
            let names: HashSet<&str> = v.iter().map(|e| e.name.as_str()).collect();
            self.marks.borrow_mut().retain(|m| names.contains(m.as_str()));
        }
        let row = select.and_then(|s| v.iter().position(|e| e.name == s)).unwrap_or(row.min(v.len().saturating_sub(1)));
        *self.rows.borrow_mut() = v;
        self.table.reloadData();
        self.fit_columns();
        self.set_row(row);
        if let Some(w) = self.win() {
            w.update_status();
        }
    }
    /// Counts the folder under the cursor. False if it is a file.
    pub fn count_folder(&self) -> bool {
        let Some((l, e)) = self.current_item().filter(|i| i.1.dir) else { return false };
        let all = |done: bool| app::windows().iter().flat_map(|w| w.panels.to_vec()).for_each(|p| p.show_sizes(done));
        let timer = every(0.2, move || all(false));
        spawn(move || crate::sizes::count(&l, &e), move |_| {
            timer.invalidate();
            all(true)
        });
        true
    }
    fn show_sizes(&self, done: bool) {
        // Sorting would take the name being typed away.
        if done && self.sort.get().by == Column::Size && self.renaming.borrow().is_none() && self.quick.borrow().is_none() {
            return self.rearrange();
        }
        crate::sizes::fill(&self.loc.borrow(), &mut self.rows.borrow_mut());
        self.fit_columns();
        if let Some(c) = (0..self.table.numberOfColumns()).find(|i| column(&self.table.tableColumns().objectAtIndex(*i as usize)) == Some(Column::Size)) {
            let r = self.table.rowsInRect(self.table.visibleRect());
            self.table.reloadDataForRowIndexes_columnIndexes(&NSIndexSet::indexSetWithIndexesInRange(r), &NSIndexSet::indexSetWithIndex(c as usize));
        }
        self.status();
    }
    pub fn rearrange(&self) {
        self.arrange(self.current().map(|e| e.name), 0);
    }
    /// Cheap check whether the folder on disk has changed. Only for local folders, like the Java app's.
    pub fn refresh_if_changed(self: &Rc<Self>) {
        let l = self.loc();
        if self.checking.get() || self.loading.get().is_some() || self.renaming.borrow().is_some() || self.quick.borrow().is_some() || l.local_path().is_none() {
            return;
        }
        self.checking.set(true);
        let (me, was) = (Rc::downgrade(self), self.stamp.get());
        let n = self.serial.get();
        spawn(move || l.stat().ok().and_then(|e| e.mtime), move |now| {
            let Some(p) = me.upgrade() else { return };
            p.checking.set(false);
            if now != was && p.serial.get() == n {
                p.reload();
            }
        });
    }

    // ---- rows ----

    pub fn row(&self) -> usize {
        self.table.selectedRow().max(0) as usize
    }
    pub fn count(&self) -> usize {
        self.rows.borrow().len()
    }
    pub fn set_row(&self, r: usize) {
        let n = self.count();
        if n == 0 {
            return;
        }
        let r = r.min(n - 1);
        self.table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(r), false);
        self.table.scrollRowToVisible(r as isize);
    }
    pub fn page(&self) -> usize {
        ((self.scroll.contentView().bounds().size.height / self.table.rowHeight()) as usize).saturating_sub(2).max(1)
    }
    fn is_parent_row(&self, r: usize) -> bool {
        r == 0 && self.has_parent.get()
    }
    /// The file under the cursor; `None` on "..".
    pub fn current(&self) -> Option<Entry> {
        let r = self.row();
        if self.is_parent_row(r) { None } else { self.rows.borrow().get(r).cloned() }
    }
    pub fn on_parent(&self) -> bool {
        self.is_parent_row(self.row())
    }
    pub fn current_item(&self) -> Option<Item> {
        let e = self.current()?;
        Some((self.loc().join(&e.name), e))
    }
    /// Folder shown in a row.
    fn target_of(&self, r: usize) -> Option<Loc> {
        if self.is_parent_row(r) {
            return self.loc().parent();
        }
        self.rows.borrow().get(r).filter(|e| e.dir).map(|e| self.loc().join(&e.name))
    }
    pub fn entries(&self) -> Vec<Entry> {
        self.rows.borrow().iter().skip(self.has_parent.get() as usize).cloned().collect()
    }
    /// Marked files, or the one under the cursor.
    pub fn selected(&self) -> Vec<Item> {
        let l = self.loc();
        let m = self.marks.borrow();
        if m.is_empty() {
            return self.current_item().into_iter().collect();
        }
        self.entries().into_iter().filter(|e| m.contains(&e.name)).map(|e| (l.join(&e.name), e)).collect()
    }
    pub fn marked(&self, name: &str) -> bool {
        self.marks.borrow().contains(name)
    }
    pub fn mark_where(&self, on: bool, f: impl Fn(&Entry) -> bool) {
        for e in self.entries().iter().filter(|e| f(e)) {
            let mut m = self.marks.borrow_mut();
            if on {
                m.insert(e.name.clone());
            } else {
                m.remove(&e.name);
            }
        }
        self.repaint();
        self.status();
    }
    pub fn invert_marks(&self) {
        let m = self.marks.borrow().clone();
        // Like the Java app: folders are left alone.
        *self.marks.borrow_mut() = self.entries().into_iter().filter(|e| if e.dir { m.contains(&e.name) } else { !m.contains(&e.name) }).map(|e| e.name).collect();
        self.repaint();
        self.status();
    }
    pub fn toggle_mark(&self, r: usize) {
        if self.is_parent_row(r) {
            return;
        }
        if let Some(e) = self.rows.borrow().get(r) {
            let mut m = self.marks.borrow_mut();
            if !m.remove(&e.name) {
                m.insert(e.name.clone());
            }
        }
        self.repaint();
        self.status();
    }
    /// Marks or unmarks from `a` to `b`, whichever the first one was not.
    pub fn mark_range(&self, a: usize, b: usize) {
        let on = self.rows.borrow().get(a).is_none_or(|e| !self.marked(&e.name));
        for r in a.min(b)..=a.max(b) {
            if self.is_parent_row(r) {
                continue;
            }
            if let Some(e) = self.rows.borrow().get(r) {
                if on { self.marks.borrow_mut().insert(e.name.clone()) } else { self.marks.borrow_mut().remove(&e.name) };
            }
        }
        self.repaint();
        self.status();
    }
    /// (marked files, their size, all files)
    pub fn marked_stats(&self) -> (usize, u64, usize) {
        let m = self.marks.borrow();
        let v = self.entries();
        let size = v.iter().filter(|e| m.contains(&e.name)).filter_map(|e| e.size).sum();
        (m.len(), size, v.len())
    }
    pub fn link_target(&self) -> Option<String> {
        // Reading a link on a server would block; local links are instant.
        let (l, e) = self.current_item()?;
        (e.link && l.local_path().is_some()).then(|| l.fs.read_link(&l.path).ok()).flatten()
    }
    fn status(&self) {
        if let Some(w) = self.win().filter(|_| self.is_active()) {
            w.update_status()
        }
    }
    fn moved(&self) {
        self.repaint();
        self.status();
    }
    pub fn message(&self) -> Option<String> {
        if let Some(q) = &*self.quick.borrow() {
            return Some(format!("{}: {}{}", tr("quick_search"), q.text, if q.miss { "  ✗" } else { "" }));
        }
        self.loading.get().filter(|t| t.elapsed().as_millis() >= 390).map(|_| tr("status_bar.connecting_to_folder"))
    }

    // ---- sorting and columns ----

    pub fn sort_by(&self, c: Column) {
        let s = self.sort.get();
        self.sort.set(Sort { by: c, asc: if s.by == c { !s.asc } else { true } });
        self.sort_arrow();
        self.rearrange();
    }
    pub fn reverse(&self) {
        self.sort_by(self.sort.get().by);
    }
    pub fn toggle_column(&self, c: Column) {
        {
            let mut v = self.columns.borrow_mut();
            if v.contains(&c) { v.retain(|x| *x != c) } else { v.push(c) }
        }
        let row = self.row();
        self.build_columns();
        self.table.reloadData();
        self.set_row(row);
    }
    fn build_columns(&self) {
        let row = self.row();
        for c in self.table.tableColumns().to_vec() {
            self.table.removeTableColumn(&c);
        }
        for c in Column::ALL {
            if c != Column::Name && !self.columns.borrow().contains(&c) {
                continue;
            }
            let t = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm()), &ns(c.key()));
            t.setTitle(&ns(&if c == Column::Extension { String::new() } else { tr(c.key()) }));
            t.setHeaderToolTip(Some(&ns(&tr(c.key()))));
            t.setMinWidth(20.0);
            t.setWidth(match c {
                Column::Extension => 22.0,
                Column::Size => 70.0,
                Column::Date => 130.0,
                _ => 80.0,
            });
            if c == Column::Size {
                t.headerCell().setAlignment(NSTextAlignment::Right);
            }
            self.table.addTableColumn(&t);
        }
        self.sort_arrow();
        self.fit_columns();
        self.set_row(row);
    }
    fn sort_arrow(&self) {
        let s = self.sort.get();
        for c in self.table.tableColumns().iter() {
            let on = column(&c) == Some(s.by);
            let img = on.then(|| NSImage::imageNamed(&ns(if s.asc { "NSAscendingSortIndicator" } else { "NSDescendingSortIndicator" }))).flatten();
            self.table.setIndicatorImage_inTableColumn(img.as_deref(), &c);
        }
    }
    /// The name column takes whatever the others leave.
    fn fit_columns(&self) {
        let auto = app::prefs(|p| p.auto_size_columns);
        let mut rest = self.scroll.contentSize().width;
        let mut name = None;
        for c in self.table.tableColumns().iter() {
            let Some(id) = column(&c) else { continue };
            if id == Column::Name {
                name = Some(c);
                continue;
            }
            if auto && id != Column::Extension {
                // Digits have equal widths, so the longest text is the widest, give or take.
                let rows = self.rows.borrow();
                let long = rows.iter().take(2000).map(|e| self.text(e, id)).max_by_key(|s| s.chars().count()).unwrap_or_default();
                let head = c.headerCell().cellSize().width + 14.0;
                let l = label(&long);
                l.setFont(Some(&self.font.borrow()));
                c.setWidth((l.fittingSize().width.ceil() + 6.0).max(head));
            }
            rest -= c.width();
        }
        if let Some(c) = name {
            let gaps = self.table.intercellSpacing().width * self.table.numberOfColumns() as f64;
            c.setWidth((rest - gaps).max(80.0));
        }
    }

    // ---- looks ----

    fn text(&self, e: &Entry, c: Column) -> String {
        match c {
            Column::Extension => e.ext().into(),
            Column::Name => e.name.clone(),
            Column::Size if e.name == ".." => String::new(),
            Column::Size if e.dir && let Some(n) = crate::sizes::counting(&self.loc.borrow().join(&e.name)) => format!("{}…", util::size_short(n)),
            Column::Size if e.dir && e.size.is_none() => "<DIR>".into(),
            Column::Size => e.size.map(|s| util::size_column(s, app::prefs(|p| p.compact_size))).unwrap_or_default(),
            Column::Date => e.mtime.map(|d| util::format_date(d, &app::prefs(|p| p.date_format.clone()))).unwrap_or_default(),
            Column::Permissions if e.name == ".." => String::new(),
            Column::Permissions => e.perm_string(),
            Column::Owner => e.owner.as_deref().unwrap_or("").into(),
            Column::Group => e.group.as_deref().unwrap_or("").into(),
        }
    }
    fn foreground(&self, e: &Entry, selected: bool) -> Retained<NSColor> {
        let kind = if self.marked(&e.name) {
            "marked"
        } else if e.link {
            "symlink"
        } else if e.hidden && e.name != ".." {
            "hidden"
        } else if e.dir {
            "folder"
        } else if e.is_archive() {
            "archive"
        } else {
            "file"
        };
        let active = self.is_active();
        let (state, fg) = (if selected { "selected" } else { "normal" }, if active { "foreground" } else { "inactive_foreground" });
        let found = app::theme(|t| {
            t.color(&format!("file_table/{kind}/{state}/{fg}")).or_else(|| t.color(&format!("file_table/{kind}/{state}/foreground")))
                // Something the theme colours only when not selected, or not at all.
                .or_else(|| t.color(&format!("file_table/file/{state}/foreground")).filter(|_| kind != "marked"))
        });
        if let Some(c) = found {
            return color(c);
        }
        match kind {
            "marked" if selected && active => NSColor::systemYellowColor(),
            "marked" => NSColor::systemRedColor(),
            _ if selected && active => NSColor::alternateSelectedControlTextColor(),
            "hidden" => NSColor::secondaryLabelColor(),
            _ => NSColor::labelColor(),
        }
    }
    fn style_row(&self, v: &RowView, r: usize) {
        let active = self.is_active();
        let get = |state: &str| {
            app::theme(|t| {
                let on = t.color(&format!("file_table/{state}/background"));
                if active { on } else { t.color(&format!("file_table/{state}/inactive_background")).or(on) }
            }).map(color)
        };
        let normal = get("normal");
        let odd = r % 2 == 1;
        let back = if odd { get("alternate").or_else(|| normal.clone()) } else { normal };
        let back = back.or_else(|| odd.then(|| NSColor::alternatingContentBackgroundColors().lastObject()).flatten());
        let selected = get("selected").or_else(|| Some(if active { NSColor::selectedContentBackgroundColor() } else { NSColor::unemphasizedSelectedContentBackgroundColor() }));
        let outline = app::theme(|t| t.color(if active { "file_table/outline" } else { "file_table/inactive_outline" })).map(color);
        let i = v.ivars();
        *i.back.borrow_mut() = back;
        *i.selected.borrow_mut() = selected;
        *i.outline.borrow_mut() = outline;
        v.setNeedsDisplay(true);
    }
    fn cell(&self, t: &NSTableView, c: &NSTableColumn, row: usize) -> Option<Retained<NSView>> {
        let rows = self.rows.borrow();
        let e = rows.get(row)?;
        let col = column(c)?;
        let id = c.identifier();
        let old = unsafe { t.makeViewWithIdentifier_owner(&id, None) };
        if col == Column::Extension {
            let v = old.and_then(|v| v.downcast::<NSImageView>().ok()).unwrap_or_else(|| {
                let v = NSImageView::new(mtm());
                v.setIdentifier(Some(&id));
                v.setAccessibilityElement(false);
                v
            });
            v.setImage(Some(&icon(e, self.loc.borrow().join(&e.name).local_path())));
            return Some(Retained::into_super(Retained::into_super(v)));
        }
        let v = old.and_then(|v| v.downcast::<NSTextField>().ok()).unwrap_or_else(|| {
            let v = label("");
            v.setIdentifier(Some(&id));
            v.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            if col == Column::Size {
                v.setAlignment(NSTextAlignment::Right);
            }
            unsafe { v.setDelegate(Some(ProtocolObject::from_ref(&*self.source))) };
            v
        });
        v.setFont(Some(&self.font.borrow()));
        v.setStringValue(&ns(&self.text(e, col)));
        v.setTextColor(Some(&self.foreground(e, t.isRowSelected(row as isize))));
        Some(Retained::into_super(Retained::into_super(v)))
    }
    /// Colours of the visible rows after cursor, marks or focus changed.
    pub fn repaint(&self) {
        // Without a colour of its own, the active panel's tab gets the system's accent colour.
        let (key, plain) = if self.is_active() { ("background", None) } else { ("inactive_background", Some(NSColor::unemphasizedSelectedContentBackgroundColor())) };
        let tab = app::theme(|t| t.color(&format!("tabs/selected/{key}")).or_else(|| t.color(&format!("file_table/selected/{key}"))));
        self.tabs_bar.setSelectedSegmentBezelColor(tab.map(color).or(plain).as_deref());
        let r = self.table.rowsInRect(self.table.visibleRect());
        let rows = self.rows.borrow();
        let edited = self.renaming.borrow().as_ref().map(|r| r.0);
        for i in r.location..r.location + r.length {
            let Some(e) = rows.get(i) else { break };
            if let Some(v) = self.table.rowViewAtRow_makeIfNecessary(i as isize, false).and_then(|v| v.downcast::<RowView>().ok()) {
                self.style_row(&v, i);
            }
            if edited == Some(i) {
                continue;
            }
            let c = self.foreground(e, self.table.isRowSelected(i as isize));
            for n in 0..self.table.numberOfColumns() {
                if let Some(f) = self.table.viewAtColumn_row_makeIfNecessary(n, i as isize, false).and_then(|v| v.downcast::<NSTextField>().ok()) {
                    f.setTextColor(Some(&c));
                }
            }
        }
    }
    pub fn restyle(&self) {
        let f = themed_font("file_table", false);
        self.table.setRowHeight((f.ascender() - f.descender() + f.leading()).ceil() + 3.0);
        *self.font.borrow_mut() = f;
        let back = themed("file_table/normal/background", NSColor::controlBackgroundColor);
        self.table.setBackgroundColor(&back);
        self.scroll.setBackgroundColor(&back);
        self.location.setFont(Some(&themed_font("location_bar", false)));
        match_appearance(&self.scroll, "file_table/normal/background");
        // The field's bezel is drawn by the system, only in light or dark.
        match_appearance(&self.location, "location_bar/normal/background");
        let (fg, bg) = themed_pair("location_bar/normal", NSColor::controlTextColor, NSColor::textBackgroundColor);
        self.location.setTextColor(Some(&fg));
        self.location.setBackgroundColor(Some(&bg));
        let row = self.row();
        self.table.reloadData();
        self.set_row(row);
        self.repaint();
        self.root.relayout();
    }

    // ---- location bar and drive menu ----

    fn show_location(&self) {
        self.location.setStringValue(&ns(&self.loc().display()));
    }
    pub fn edit_location(&self) {
        if let Some(w) = self.win() {
            w.window.makeFirstResponder(Some(&self.location));
        }
        unsafe { self.location.selectText(None) };
    }
    fn location_done(self: &Rc<Self>, end: End) {
        let s = self.location.stringValue().to_string();
        self.take_focus();
        if end == End::Accept && !s.trim().is_empty() && s != self.loc().display() {
            self.go_text(&s);
        } else {
            self.show_location();
        }
    }
    pub fn popup_drives(&self) {
        self.drive_menu(&self.drive);
    }
    fn drive_menu(&self, at: &NSView) {
        self.take_focus();
        let m = app::new_menu("");
        app::volume_items(&m);
        app::separator(&m);
        app::bookmark_items(&m);
        app::separator(&m);
        for c in vfs::connections() {
            let me = self.win.clone();
            let i = self.side;
            m.addItem(&menu_item(&c.clone(), move |_| {
                if let Some(w) = me.upgrade() {
                    w.panels[i].go_text(&c)
                }
            }));
        }
        m.addItem(&app::action_item(Action::ConnectToServer));
        self.popup(&m, at);
    }
    fn popup(&self, m: &NSMenu, at: &NSView) {
        m.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, at.bounds().size.height + 2.0), Some(at));
    }
    /// A list to choose from, in the middle of the panel ("quick lists").
    pub fn quick_list(self: &Rc<Self>, title: &str, items: Vec<(String, Box<dyn Fn(&Rc<Panel>)>)>) {
        if items.is_empty() {
            return beep();
        }
        let m = app::new_menu(title);
        let h = menu_item(title, |_| {});
        unsafe { h.setAction(None) };
        m.addItem(&h);
        app::separator(&m);
        for (t, f) in items {
            let me = Rc::downgrade(self);
            m.addItem(&menu_item(&t, move |_| {
                if let Some(p) = me.upgrade() {
                    f(&p)
                }
            }));
        }
        let b = self.scroll.bounds().size;
        let s = m.size();
        m.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(((b.width - s.width) / 2.0).max(0.0), (b.height - s.height).max(0.0) / 3.0), Some(&self.scroll));
    }

    // ---- tabs ----

    fn update_tabs(&self) {
        let t = self.tabs.borrow();
        self.tabs_bar.setSegmentCount(t.len() as isize);
        for (i, t) in t.iter().enumerate() {
            self.tabs_bar.setLabel_forSegment(&ns(&t.label()), i as isize);
            self.tabs_bar.setToolTip_forSegment(Some(&ns(&t.at.text())), i as isize);
        }
        self.tabs_bar.setSelectedSegment(self.tab.get() as isize);
        drop(t);
        self.root.relayout();
    }
    pub fn locked(&self) -> bool {
        self.tabs.borrow()[self.tab.get()].locked
    }
    pub fn toggle_lock(&self) {
        self.tabs.borrow_mut()[self.tab.get()].locked ^= true;
        self.update_tabs();
    }
    pub fn tab_title(&self) -> String {
        self.tabs.borrow()[self.tab.get()].title.clone()
    }
    pub fn set_tab_title(&self, s: &str) {
        self.tabs.borrow_mut()[self.tab.get()].title = s.into();
        self.update_tabs();
    }
    pub fn tab_labels(&self) -> Vec<String> {
        self.tabs.borrow().iter().map(|t| t.at.text()).collect()
    }
    pub fn show_tab(self: &Rc<Self>, i: usize) {
        let to = {
            let mut t = self.tabs.borrow_mut();
            if i >= t.len() || i == self.tab.get() {
                return;
            }
            // Still on the way to another tab: what is on screen belongs to the one before.
            if self.tab_from.get().is_none() || self.tab.get() == usize::MAX {
                let sel = self.current().map(|e| e.name);
                if let Some(t) = t.get_mut(self.tab.get()) {
                    t.sel = sel;
                }
                self.tab_from.set(Some(self.tab.get()));
            }
            (t[i].at.clone(), t[i].sel.clone())
        };
        self.tab.set(i);
        self.marks.borrow_mut().clear();
        self.update_tabs();
        self.go(to.0, to.1, Step::Stay);
    }
    pub fn step_tab(self: &Rc<Self>, d: isize) {
        let n = self.tabs.borrow().len() as isize;
        self.show_tab((self.tab.get() as isize + d).rem_euclid(n) as usize);
    }
    pub fn open_tab(self: &Rc<Self>, l: Loc) {
        let i = self.tab.get() + 1;
        self.tabs.borrow_mut().insert(i, Tab::new(To::Loc(l)));
        self.show_tab(i);
    }
    /// False if it was the only one.
    pub fn close_tab(self: &Rc<Self>) -> bool {
        let i = self.tab.get();
        let n = self.tabs.borrow().len();
        if n == 1 {
            return false;
        }
        self.tabs.borrow_mut().remove(i);
        let i = i.min(n - 2);
        self.tab.set(usize::MAX);
        self.show_tab(i);
        true
    }
    pub fn keep_tabs(self: &Rc<Self>, only_current: bool) {
        let cur = self.tab.get();
        let mut seen = HashSet::new();
        let old = self.tabs.borrow().clone();
        seen.insert(old[cur].at.text());
        let mut new = vec![];
        for (i, t) in old.into_iter().enumerate() {
            if i == cur {
                self.tab.set(new.len());
                new.push(t);
            } else if t.locked || (!only_current && seen.insert(t.at.text())) {
                new.push(t);
            }
        }
        *self.tabs.borrow_mut() = new;
        self.update_tabs();
    }

    // ---- quick search ----

    pub fn quick_end(&self) {
        if self.quick.borrow_mut().take().is_some() {
            self.status();
        }
    }
    /// Starts with the first typed character no action wants.
    pub fn start_quick_search(self: &Rc<Self>, k: &str, e: &NSEvent) -> bool {
        if k.contains("CMD+") || k.contains("CTRL+") {
            return false;
        }
        let s = e.characters().map(|s| s.to_string()).unwrap_or_default();
        if s.is_empty() || s.chars().any(|c| c.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&c)) {
            return false;
        }
        *self.quick.borrow_mut() = Some(Quick { text: String::new(), serial: 0, miss: false });
        self.quick_type(&s);
        true
    }
    fn quick_type(self: &Rc<Self>, s: &str) {
        if let Some(q) = &mut *self.quick.borrow_mut() {
            q.text += s;
        }
        self.quick_find(self.row(), 1);
        self.quick_touch();
    }
    fn quick_touch(self: &Rc<Self>) {
        let n = {
            let mut q = self.quick.borrow_mut();
            let Some(q) = &mut *q else { return };
            q.serial += 1;
            q.serial
        };
        self.status();
        let t = app::prefs(|p| p.quick_search_timeout);
        if t > 0 {
            let me = Rc::downgrade(self);
            after(t as f64, move || {
                if let Some(p) = me.upgrade().filter(|p| p.quick.borrow().as_ref().is_some_and(|q| q.serial == n)) {
                    p.quick_end()
                }
            });
        }
    }
    /// Next name containing the text, looking from `from` (included) in direction `d`.
    fn quick_find(&self, from: usize, d: isize) {
        let hit = {
            let mut q = self.quick.borrow_mut();
            let Some(q) = &mut *q else { return };
            let want = q.text.to_lowercase();
            let rows = self.rows.borrow();
            let n = rows.len() as isize;
            let hit = (0..n).map(|i| (from as isize + i * d).rem_euclid(n) as usize).find(|i| !self.is_parent_row(*i) && rows[*i].name.to_lowercase().contains(&want));
            q.miss = hit.is_none();
            hit
        };
        if let Some(r) = hit {
            self.set_row(r);
        }
    }
    /// Keys with a special meaning while searching. True when used.
    pub fn quick_key(self: &Rc<Self>, k: &str, e: &NSEvent) -> bool {
        if self.quick.borrow().is_none() {
            return false;
        }
        let mark = app::keymap(|m| m.keys(Action::MarkSelectedFile).contains(&k));
        let n = self.count();
        match k {
            "ESCAPE" => self.quick_end(),
            "BACKSPACE" => {
                let empty = self.quick.borrow_mut().as_mut().is_none_or(|q| {
                    q.text.pop();
                    q.text.is_empty()
                });
                if empty {
                    self.quick_end()
                } else {
                    self.quick_find(self.row(), 1);
                    self.quick_touch();
                }
            }
            "DOWN" | "UP" => {
                let d = if k == "DOWN" { 1 } else { -1 };
                self.quick_find((self.row() as isize + d).rem_euclid(n.max(1) as isize) as usize, d);
                self.quick_touch();
            }
            _ if mark => {
                self.toggle_mark(self.row());
                self.quick_find((self.row() + 1) % n.max(1), 1);
                self.quick_touch();
            }
            _ => {
                let s = e.characters().map(|s| s.to_string()).unwrap_or_default();
                let action = app::keymap(|m| m.find(k)).is_some();
                let plain = !s.is_empty() && !k.contains("CMD+") && !k.contains("CTRL+") && !s.chars().any(|c| c.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&c));
                if plain && !action {
                    self.quick_type(&s);
                    return true;
                }
                // Any other command ends the search and runs.
                self.quick_end();
                return false;
            }
        }
        true
    }

    // ---- renaming in place ----

    /// Follows a rename on disk without listing the folder again.
    pub fn renamed(&self, old: &str, new: &str) {
        for e in self.all.borrow_mut().iter_mut().filter(|e| e.name == old) {
            e.name = new.into();
            e.hidden = new.starts_with('.');
        }
        if self.marks.borrow_mut().remove(old) {
            self.marks.borrow_mut().insert(new.into());
        }
        self.arrange(Some(new.into()), self.row());
    }

    pub fn rename(self: &Rc<Self>) {
        let Some(e) = self.current() else { return };
        if !self.loc().fs.writable() {
            return beep();
        }
        let row = self.row();
        let Some(col) = self.table.tableColumns().iter().position(|c| column(&c) == Some(Column::Name)) else { return };
        let Some(f) = self.table.viewAtColumn_row_makeIfNecessary(col as isize, row as isize, true).and_then(|v| v.downcast::<NSTextField>().ok()) else { return };
        f.setEditable(true);
        f.setDrawsBackground(true);
        f.setBackgroundColor(Some(&NSColor::textBackgroundColor()));
        f.setTextColor(Some(&NSColor::controlTextColor()));
        *self.renaming.borrow_mut() = Some((row, e.name.clone(), f.clone()));
        if let Some(w) = self.win() {
            w.window.makeFirstResponder(Some(&f));
        }
        if let Some(ed) = f.currentEditor() {
            ed.setSelectedRange(NSRange::new(0, form::stem_len(&e.name, e.dir)));
        }
    }
    fn close_editor(&self) -> Option<(usize, String, String)> {
        let (row, old, f) = self.renaming.borrow_mut().take()?;
        let new = f.stringValue().to_string();
        f.setEditable(false);
        f.setDrawsBackground(false);
        f.setStringValue(&ns(&old));
        Some((row, old, new))
    }
    fn end_rename_quietly(&self) {
        if self.close_editor().is_some() {
            self.take_focus();
        }
    }
    fn rename_done(self: &Rc<Self>, end: End) {
        let Some((row, old, new)) = self.close_editor() else { return };
        if end != End::Lost {
            self.take_focus();
        }
        self.repaint();
        let next = self.rows.borrow().get(row + 1).map(|e| e.name.clone()).filter(|_| end == End::Next);
        if matches!(end, End::Accept | End::Next) && new != old && !new.trim().is_empty() {
            if let Some(w) = self.win() {
                acts::rename_to(&w, self, &old, &new, next);
            }
        } else if next.is_some() {
            self.set_row(row + 1);
            self.rename();
        }
    }
    pub fn rename_at(self: &Rc<Self>, name: &str) {
        let r = self.rows.borrow().iter().position(|e| e.name == name);
        if let Some(r) = r {
            self.set_row(r);
            self.rename();
        }
    }

    // ---- tree ----

    pub fn tree_shown(&self) -> bool {
        self.tree.borrow().is_some()
    }
    pub fn toggle_tree(self: &Rc<Self>) {
        let old = self.tree.borrow_mut().take();
        if let Some(t) = old {
            t.list.scroll.removeFromSuperview();
        } else {
            let nodes: Rc<RefCell<Vec<(Loc, usize, bool)>>> = Default::default();
            let n = nodes.clone();
            let list = List::new(&[("", 200.0)], false, move |r, _| {
                n.borrow().get(r).map(|(l, d, open)| format!("{}{} {}", "    ".repeat(*d), if *open { "▾" } else { "▸" }, l.name())).unwrap_or_default()
            });
            list.table.setUsesAlternatingRowBackgroundColors(false);
            list.table.setAccessibilityLabel(Some(&ns("Folder tree")));
            let (n, me) = (nodes.clone(), Rc::downgrade(self));
            list.on_select(move |r| {
                let l = r.and_then(|r| n.borrow().get(r).map(|n| n.0.clone()));
                let Some(p) = me.upgrade() else { return };
                // By hand, not by following the panel.
                let mine = p.tree.borrow().as_ref().map(|t| t.list.table.clone());
                if let (Some(t), Some(f)) = (mine, p.win().and_then(|w| w.window.firstResponder()))
                    && same(&t, &f)
                {
                    p.got_focus();
                }
                if let Some(l) = l
                    && l.display() != p.loc().display()
                {
                    p.go_loc(l)
                }
            });
            self.root.addSubview(&list.scroll);
            *self.tree.borrow_mut() = Some(Tree { list, nodes });
            self.update_tree();
        }
        self.root.relayout();
    }
    // ponytail: shows the path to the current folder with everything next to it, not arbitrary open
    // branches; use NSOutlineView if people want to keep several branches open.
    fn update_tree(self: &Rc<Self>) {
        if !self.tree_shown() {
            return;
        }
        let here = self.loc();
        let hidden = app::prefs(|p| p.show_hidden);
        let me = Rc::downgrade(self);
        let l = here.clone();
        spawn(move || {
            let mut chain = vec![l.clone()];
            while let Some(p) = chain.last().unwrap().parent() {
                chain.push(p);
            }
            chain.reverse();
            fn add(l: Loc, depth: usize, chain: &[Loc], hidden: bool, out: &mut Vec<(Loc, usize, bool)>) {
                let open = chain.first().is_some_and(|c| c.display() == l.display());
                out.push((l.clone(), depth, open));
                if open {
                    let mut v: Vec<Entry> = l.list().unwrap_or_default().into_iter().filter(|e| e.dir && (hidden || !e.hidden)).collect();
                    // The way into an archive is a file, not a folder.
                    if let Some(c) = chain.get(1)
                        && !v.iter().any(|e| e.name == c.name())
                    {
                        v.push(Entry::new(c.name(), true));
                    }
                    v.sort_by(|a, b| crate::sort::names(&a.name, &b.name, true));
                    for e in v {
                        let k = match chain.get(1).filter(|c| c.name() == e.name) {
                            Some(c) => c.clone(),
                            None => l.join(&e.name),
                        };
                        add(k, depth + 1, &chain[1..], hidden, out);
                    }
                }
            }
            let mut out = vec![];
            add(chain[0].clone(), 0, &chain, hidden, &mut out);
            out
        }, move |v| {
            let Some(p) = me.upgrade().filter(|p| p.loc().display() == here.display()) else { return };
            if let Some(t) = &*p.tree.borrow() {
                let row = v.iter().position(|n| n.0.display() == here.display());
                *t.nodes.borrow_mut() = v;
                t.list.reload(t.nodes.borrow().len());
                if let Some(r) = row {
                    t.list.select(r);
                }
            }
        });
    }
}

const SYSTEM: [&str; 13] = ["bin", "cores", "dev", "etc", "home", "opt", "private", "sbin", "tmp", "usr", "var", "System", "Library"];

/// Off the main thread: finds the folder and lists it. A file leads to its folder, an archive into it.
fn load(to: &To, mut select: Option<String>) -> io::Result<Listing> {
    let mut loc = match to {
        To::Loc(l) => l.clone(),
        To::Text(s) => vfs::resolve(s)?,
    };
    if loc.path != "/" {
        let e = loc.stat()?;
        if !e.dir {
            if e.is_archive() {
                loc = loc.open_archive()?;
            } else {
                select = Some(loc.name());
                loc = loc.parent().unwrap_or(loc);
            }
        }
    }
    // The time stamp first: a change during listing then shows up at the next check.
    let stamp = loc.local_path().and_then(|_| loc.stat().ok()).and_then(|e| e.mtime);
    let entries = loc.list()?;
    let space = loc.fs.space(&loc.path);
    Ok(Listing { entries, select, space, stamp, loc })
}
fn nearest(l: Option<Loc>) -> Loc {
    let mut l = l;
    while let Some(x) = l {
        if x.lookup().ok().flatten().is_some_and(|e| e.dir) && x.list().is_ok() {
            return x;
        }
        l = x.parent();
    }
    Loc::local(vfs::home())
}
