//! A plain table driven by closures; used by every secondary window.
use super::*;
use objc2::runtime::ProtocolObject;
use std::cell::Cell;
use std::rc::Rc;

type Cells = Box<dyn Fn(usize, usize) -> String>;
type Edited = Box<dyn Fn(usize, usize, String)>;
pub struct ListVars {
    count: Cell<usize>,
    cells: Cells,
    edited: RefCell<Option<(usize, Edited)>>,
    selected: RefCell<Option<Box<dyn Fn(Option<usize>)>>>,
    tint: RefCell<Option<Box<dyn Fn(usize, usize) -> Option<Retained<NSColor>>>>>,
    mono: Cell<bool>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ListVars]
    #[name = "MuListSource"]
    pub struct ListSource;
    unsafe impl NSObjectProtocol for ListSource {}
    unsafe impl NSTableViewDataSource for ListSource {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, _t: &NSTableView) -> isize {
            self.ivars().count.get() as isize
        }
    }
    unsafe impl NSControlTextEditingDelegate for ListSource {
        #[unsafe(method(controlTextDidEndEditing:))]
        fn ended(&self, n: &NSNotification) {
            let Some(f) = n.object().and_then(|o| o.downcast::<NSTextField>().ok()) else { return };
            let (tag, s) = (f.tag(), f.stringValue().to_string());
            if let Some((_, e)) = &*self.ivars().edited.borrow() {
                e((tag >> 8) as usize, (tag & 0xff) as usize, s);
            }
        }
    }
    unsafe impl NSTextFieldDelegate for ListSource {}
    unsafe impl NSTableViewDelegate for ListSource {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view(&self, t: &NSTableView, c: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            c.and_then(|c| self.cell(t, c, row))
        }
        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection(&self, n: &NSNotification) {
            let Some(t) = n.object().and_then(|o| o.downcast::<NSTableView>().ok()) else { return };
            if let Some(f) = &*self.ivars().selected.borrow() {
                f(usize::try_from(t.selectedRow()).ok());
            }
        }
    }
);
impl ListSource {
    fn cell(&self, t: &NSTableView, c: &NSTableColumn, row: isize) -> Option<Retained<NSView>> {
        let id = c.identifier();
        let col: usize = id.to_string().parse().ok()?;
        let v = self.ivars();
        let f = match unsafe { t.makeViewWithIdentifier_owner(&id, None) }.and_then(|v| v.downcast::<NSTextField>().ok()) {
            Some(f) => f,
            None => {
                let f = label("");
                f.setIdentifier(Some(&id));
                f.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                if v.mono.get() {
                    f.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular })));
                }
                if v.edited.borrow().as_ref().is_some_and(|e| e.0 == col) {
                    f.setEditable(true);
                    unsafe { f.setDelegate(Some(ProtocolObject::from_ref(self))) };
                }
                f
            }
        };
        f.setTag(row << 8 | col as isize);
        f.setStringValue(&ns(&(v.cells)(row as usize, col)));
        let tint = v.tint.borrow().as_ref().and_then(|t| t(row as usize, col));
        f.setTextColor(Some(&tint.unwrap_or_else(NSColor::controlTextColor)));
        Some(Retained::into_super(Retained::into_super(f)))
    }
}

#[derive(Clone)]
pub struct List {
    pub scroll: Retained<NSScrollView>,
    pub table: Retained<NSTableView>,
    src: Retained<ListSource>,
}
impl List {
    /// `columns`: title and width; the last one takes the remaining space.
    pub fn new(columns: &[(&str, f64)], mono: bool, cells: impl Fn(usize, usize) -> String + 'static) -> List {
        let vars = ListVars {
            count: Cell::new(0), cells: Box::new(cells), edited: RefCell::new(None), selected: RefCell::new(None), tint: RefCell::new(None), mono: Cell::new(mono),
        };
        let src = ListSource::alloc(mtm()).set_ivars(vars);
        let src: Retained<ListSource> = unsafe { msg_send![super(src), init] };
        let table = NSTableView::initWithFrame(NSTableView::alloc(mtm()), rect(0.0, 0.0, 400.0, 300.0));
        for (i, (t, w)) in columns.iter().enumerate() {
            let c = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm()), &ns(&i.to_string()));
            c.setTitle(&ns(t));
            c.setWidth(*w);
            table.addTableColumn(&c);
        }
        if columns.iter().all(|c| c.0.is_empty()) {
            table.setHeaderView(None);
        }
        table.setStyle(NSTableViewStyle::Plain);
        table.setUsesAlternatingRowBackgroundColors(!mono);
        table.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*src)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*src)));
        }
        keep(&table, &src);
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm()), rect(0.0, 0.0, 400.0, 300.0));
        scroll.setDocumentView(Some(&table));
        scroll.setHasVerticalScroller(true);
        scroll.setBorderType(NSBorderType::BezelBorder);
        List { scroll, table, src }
    }
    pub fn reload(&self, count: usize) {
        self.src.ivars().count.set(count);
        self.table.reloadData();
    }
    pub fn selected(&self) -> Option<usize> {
        usize::try_from(self.table.selectedRow()).ok()
    }
    pub fn select(&self, row: usize) {
        self.table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        self.table.scrollRowToVisible(row as isize);
    }
    pub fn on_select(&self, f: impl Fn(Option<usize>) + 'static) {
        *self.src.ivars().selected.borrow_mut() = Some(Box::new(f));
    }
    pub fn on_edit(&self, column: usize, f: impl Fn(usize, usize, String) + 'static) {
        *self.src.ivars().edited.borrow_mut() = Some((column, Box::new(f)));
    }
    pub fn tint(&self, f: impl Fn(usize, usize) -> Option<Retained<NSColor>> + 'static) {
        *self.src.ivars().tint.borrow_mut() = Some(Box::new(f));
    }
    pub fn on_double(&self, f: impl Fn(usize) + 'static) {
        let me = Rc::new(self.table.clone());
        let t = Target::new(move |_| {
            if let Ok(r) = usize::try_from(me.clickedRow()) {
                f(r)
            }
        });
        unsafe {
            self.table.setTarget(Some(&t));
            self.table.setDoubleAction(Some(sel!(fire:)));
        }
        // Owned by the scroll view: the table must not own a closure that owns the table.
        keep(&self.scroll, &t);
    }
}
