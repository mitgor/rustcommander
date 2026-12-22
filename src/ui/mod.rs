//! AppKit front end. Everything here runs on the main thread; slow work goes through `spawn`.
pub mod acts;
pub mod app;
pub mod dialog;
pub mod form;
pub mod job;
pub mod keys;
pub mod list;
pub mod panel;
pub mod prefs;
#[cfg(debug_assertions)]
pub mod script;
pub mod tools;
pub mod viewer;
pub mod win;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CFRunLoop, kCFRunLoopCommonModes};
use objc2_foundation::*;
use std::cell::RefCell;

pub fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("main thread")
}
/// The very same object, whatever type each side is known as.
pub fn same(a: &AnyObject, b: &AnyObject) -> bool {
    std::ptr::eq(a, b)
}
pub fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}
pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(0.0), h.max(0.0)))
}

/// Runs `f` on the main thread, also while a dialog is open. (A GCD block would not: the main queue
/// stops while one of its blocks is running a modal dialog.)
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    let f = std::cell::Cell::new(Some(f));
    let b = block2::RcBlock::new(move || {
        if let Some(f) = f.take() {
            f()
        }
    });
    let rl = CFRunLoop::main().expect("main run loop");
    unsafe { rl.perform_block(kCFRunLoopCommonModes.map(|m| m.as_ref()), Some(&b)) };
    rl.wake_up();
}

/// Carries main-thread-only values through a worker thread that never touches them.
struct Parcel<T>(Option<T>);
unsafe impl<T> Send for Parcel<T> {}
impl<T> Parcel<T> {
    fn open(mut self) -> T {
        debug_assert!(MainThreadMarker::new().is_some());
        self.0.take().unwrap()
    }
}
impl<T> Drop for Parcel<T> {
    fn drop(&mut self) {
        // Only reached off the main thread if the worker panicked; leaking is then the safe choice.
        if let Some(v) = self.0.take() {
            std::mem::forget(v)
        }
    }
}
/// `work` on a new thread, then `done` with its result on the main thread.
pub fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let done = Parcel(Some(done));
    std::thread::spawn(move || {
        let r = work();
        on_main(move || (done.open())(r));
    });
}
/// Runs `f` on the main thread after `secs`.
pub fn after(secs: f64, f: impl FnOnce() + 'static) {
    let p = std::cell::Cell::new(Some(f));
    let b = block2::RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| {
        if let Some(f) = p.take() {
            f()
        }
    });
    unsafe {
        let t = NSTimer::timerWithTimeInterval_repeats_block(secs, false, &b);
        NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
    }
}
pub fn every(secs: f64, f: impl Fn() + 'static) -> Retained<NSTimer> {
    let b = block2::RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| f());
    unsafe {
        let t = NSTimer::timerWithTimeInterval_repeats_block(secs, true, &b);
        NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
        t
    }
}

type Call = RefCell<Option<std::rc::Rc<dyn Fn(&AnyObject)>>>;
define_class!(
    /// Target for controls and menu items that runs a closure.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Call]
    #[name = "MuTarget"]
    pub struct Target;
    unsafe impl NSObjectProtocol for Target {}
    impl Target {
        #[unsafe(method(fire:))]
        fn fire(&self, sender: &AnyObject) {
            // A copy, as handlers may close the window owning this target.
            let f = self.ivars().borrow().clone();
            if let Some(f) = f {
                f(sender)
            }
        }
    }
);
impl Target {
    pub fn new(f: impl Fn(&AnyObject) + 'static) -> Retained<Target> {
        let t = Target::alloc(mtm()).set_ivars(RefCell::new(Some(std::rc::Rc::new(f))));
        unsafe { msg_send![super(t), init] }
    }
}
/// Drops the closures of all controls below `v`. They tend to hold the very controls they belong to,
/// which would keep a closed window and everything in it alive.
pub fn release(v: &NSView) {
    if let Some(t) = v.downcast_ref::<NSControl>().and_then(|c| c.target()).and_then(|t| t.downcast::<Target>().ok()) {
        drop(t.ivars().take());
    }
    if let Some(f) = v.downcast_ref::<NSTextField>() {
        tools::unwatch(f);
    }
    v.subviews().iter().for_each(|s| release(&s));
}
/// Ties the lifetime of `value` to `owner` (targets and delegates are weak references in AppKit).
pub fn keep(owner: &AnyObject, value: &AnyObject) {
    // A fresh key per value; the allocation is never read, only its address matters.
    let key = Box::leak(Box::new(0u8)) as *const u8;
    unsafe {
        objc2::ffi::objc_setAssociatedObject(
            (owner as *const AnyObject).cast_mut(), key.cast(), (value as *const AnyObject).cast_mut(), objc2::ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
        )
    }
}
pub fn on_click(c: &NSControl, f: impl Fn(&AnyObject) + 'static) {
    let t = Target::new(f);
    unsafe {
        c.setTarget(Some(&t));
        c.setAction(Some(sel!(fire:)));
    }
    keep(c, &t);
}
pub fn menu_item(title: &str, f: impl Fn(&AnyObject) + 'static) -> Retained<NSMenuItem> {
    let t = Target::new(f);
    let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(title), Some(sel!(fire:)), &ns("")) };
    unsafe { i.setTarget(Some(&t)) };
    keep(&i, &t);
    i
}

type Lay = Box<dyn Fn(NSSize)>;
#[derive(Default)]
pub struct AreaVars {
    lay: RefCell<Option<Lay>>,
    fill: RefCell<Option<Retained<NSColor>>>,
}
define_class!(
    /// Plain container: top-left origin, layout done by a closure, optional background.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AreaVars]
    #[name = "MuArea"]
    pub struct Area;
    unsafe impl NSObjectProtocol for Area {}
    impl Area {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
        #[unsafe(method(resizeSubviewsWithOldSize:))]
        fn resized(&self, _old: NSSize) {
            self.relayout();
        }
        #[unsafe(method(drawRect:))]
        fn draw(&self, _r: NSRect) {
            if let Some(c) = &*self.ivars().fill.borrow() {
                c.setFill();
                // Views are not clipped: the given rectangle may be larger than this one.
                NSRectFill(self.bounds());
            }
        }
    }
);
impl Area {
    pub fn new(lay: impl Fn(NSSize) + 'static) -> Retained<Area> {
        let a = Area::alloc(mtm()).set_ivars(AreaVars::default());
        let a: Retained<Area> = unsafe { msg_send![super(a), initWithFrame: rect(0.0, 0.0, 100.0, 100.0)] };
        a.set_layout(lay);
        a
    }
    pub fn set_layout(&self, lay: impl Fn(NSSize) + 'static) {
        *self.ivars().lay.borrow_mut() = Some(Box::new(lay));
    }
    pub fn relayout(&self) {
        if let Some(l) = &*self.ivars().lay.borrow() {
            l(self.bounds().size)
        }
    }
    pub fn fill(&self, c: Option<Retained<NSColor>>) {
        *self.ivars().fill.borrow_mut() = c;
        self.setNeedsDisplay(true);
    }
}

pub fn label(s: &str) -> Retained<NSTextField> {
    NSTextField::labelWithString(&ns(s), mtm())
}
pub fn text_field(s: &str) -> Retained<NSTextField> {
    let f = NSTextField::textFieldWithString(&ns(s), mtm());
    if let Some(c) = f.cell() {
        c.setScrollable(true);
        c.setWraps(false);
    }
    f
}
pub fn check_box(s: &str, on: bool) -> Retained<NSButton> {
    let b = unsafe { NSButton::checkboxWithTitle_target_action(&ns(s), None, None, mtm()) };
    b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    b
}
pub fn popup<S: AsRef<str>>(items: &[S], sel: usize) -> Retained<NSPopUpButton> {
    let p = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm()), rect(0.0, 0.0, 200.0, 26.0), false);
    let m = p.menu().unwrap();
    for i in items {
        // Not addItemWithTitle: that one merges equal titles.
        let it = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(i.as_ref()), None, &ns("")) };
        m.addItem(&it);
    }
    p.selectItemAtIndex(sel as isize);
    p
}
pub fn button(s: &str, f: impl Fn(&AnyObject) + 'static) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(s), None, None, mtm()) };
    on_click(&b, f);
    b
}
pub fn symbol(name: &str, desc: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), Some(&ns(desc)))
}
pub fn color(rgba: u32) -> Retained<NSColor> {
    let c = |s: u32| (rgba >> s & 0xff) as f64 / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(c(24), c(16), c(8), c(0))
}
pub fn themed(path: &str, native: fn() -> Retained<NSColor>) -> Retained<NSColor> {
    app::theme(|t| t.color(path)).map(color).unwrap_or_else(native)
}
/// Text and background colour. Themes made for the Java app may set only one of them and count on a
/// light system; then the system's own pair is the readable choice.
pub fn themed_pair(path: &str, fg: fn() -> Retained<NSColor>, bg: fn() -> Retained<NSColor>) -> (Retained<NSColor>, Retained<NSColor>) {
    let get = |k: &str| app::theme(|t| t.color(&format!("{path}/{k}"))).map(color);
    match (get("foreground"), get("background")) {
        (Some(f), Some(b)) => (f, b),
        _ => (fg(), bg()),
    }
}
/// Makes system-drawn parts (headers, scrollers) fit the theme's background.
pub fn match_appearance(v: &NSView, path: &str) {
    v.setAppearance(fitting_appearance(path).as_deref());
}
/// Light or dark, whichever suits the theme's colour; nothing (the system's choice) if it sets none.
pub fn fitting_appearance(path: &str) -> Option<Retained<NSAppearance>> {
    app::theme(|t| t.color(path)).and_then(|c| {
        let light = 0.3 * (c >> 24 & 0xff) as f64 + 0.59 * (c >> 16 & 0xff) as f64 + 0.11 * (c >> 8 & 0xff) as f64 > 128.0;
        NSAppearance::appearanceNamed(unsafe { if light { NSAppearanceNameAqua } else { NSAppearanceNameDarkAqua } })
    })
}
pub fn themed_font(section: &str, mono: bool) -> Retained<NSFont> {
    let f = app::theme(|t| t.font(section).cloned());
    let size = f.as_ref().map_or(13.0, |f| f.1);
    f.iter().flat_map(|f| &f.0).find_map(|n| NSFont::fontWithName_size(&ns(n), size)).unwrap_or_else(|| {
        if mono { NSFont::monospacedSystemFontOfSize_weight(size.min(12.0), unsafe { NSFontWeightRegular }) } else { NSFont::systemFontOfSize(size) }
    })
}

/// A titled, resizable window that is kept alive until it closes.
pub fn window(title: &str, w: f64, h: f64, content: &NSView) -> Retained<NSWindow> {
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
    let win = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm()), rect(0.0, 0.0, w, h), style, NSBackingStoreType::Buffered, false) };
    unsafe { win.setReleasedWhenClosed(false) };
    win.setTitle(&ns(title));
    win.setContentView(Some(content));
    win.center();
    win
}

pub fn copy_text(s: &str) {
    let p = NSPasteboard::generalPasteboard();
    p.clearContents();
    p.setString_forType(&ns(s), unsafe { NSPasteboardTypeString });
}
pub fn open_url(u: &str) {
    if let Some(u) = NSURL::URLWithString(&ns(u)) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}
pub fn file_url(p: &std::path::Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&ns(&p.to_string_lossy()))
}
pub fn beep() {
    NSBeep();
}
