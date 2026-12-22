//! Drives the running app from a text file and takes pictures of its own windows. Debug builds only:
//! `MUC_SCRIPT=file`, one command per line:
//!   key SHIFT+F7 | text abc | act Copy | wait 300 | shot name.png | dump | quit
use super::*;
use crate::actions::Action;

pub fn start() {
    let Some(f) = std::env::var_os("MUC_SCRIPT") else { return };
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm()).activateIgnoringOtherApps(true);
    std::thread::spawn(move || {
        let s = std::fs::read_to_string(&f).expect("script");
        for l in s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (c, a) = l.split_once(' ').unwrap_or((l, ""));
            let (c, a) = (c.to_string(), a.to_string());
            println!("> {l}");
            if c == "wait" {
                std::thread::sleep(std::time::Duration::from_millis(a.parse().unwrap()));
                continue;
            }
            // Not waited for: a key may open a dialog that stays until a later line closes it.
            on_main(move || step(&c, &a));
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        std::process::exit(0);
    });
}
fn step(c: &str, a: &str) {
    let nsapp = NSApplication::sharedApplication(mtm());
    match c {
        "act" => {
            let a = Action::from_id(a).expect("action");
            app::dispatch(a)
        }
        "key" => press(a),
        "text" => a.chars().for_each(|c| {
            let up = c.is_uppercase();
            let k = c.to_uppercase().to_string();
            send(keys::code(&k).unwrap_or(0), &c.to_string(), if up { NSEventModifierFlags::Shift } else { NSEventModifierFlags::empty() });
        }),
        "shot" => {
            for (i, w) in nsapp.windows().iter().filter(|w| w.isVisible()).enumerate() {
                let Some(v) = w.contentView().and_then(|v| unsafe { v.superview() }) else { continue };
                let b = v.bounds();
                let Some(r) = v.bitmapImageRepForCachingDisplayInRect(b) else { continue };
                v.cacheDisplayInRect_toBitmapImageRep(b, &r);
                let d = unsafe { r.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) };
                let name = a.replace(".png", &if i == 0 { ".png".into() } else { format!("-{i}.png") });
                std::fs::write(&name, d.unwrap().to_vec()).unwrap();
                println!("  {name}: {}", w.title());
            }
        }
        "dump" => {
            for (i, p) in app::front().unwrap().panels.iter().enumerate() {
                let names: Vec<_> = p.entries().iter().map(|e| if p.marked(&e.name) { format!("*{}", e.name) } else { e.name.clone() }).collect();
                println!("  {i} {} cur={:?} {names:?}", p.loc().display(), p.current().map(|e| e.name));
            }
        }
        "wintitles" => nsapp.windows().iter().filter(|w| w.isVisible()).for_each(|w| println!("  window {:?} key={}", w.title(), w.isKeyWindow())),
        // What drag & drop and copy & paste do, on a pasteboard of our own.
        "drop" => {
            let w = app::front().unwrap();
            let pb = NSPasteboard::pasteboardWithUniqueName();
            panel::put_files(&pb, w.active().selected());
            if a == "urls" {
                pb.setString_forType(&ns("0"), &ns("io.github.mitgor.rustcommander.files"));
            }
            acts::drop_files(&w, panel::get_files(&pb), w.other().loc(), false);
        }
        "theme" => app::set_theme(a),
        "fds" => println!("  {} files open", std::fs::read_dir("/dev/fd").unwrap().count()),
        // Two pasteboards at once, like copying first and dragging something else afterwards.
        "boards" => {
            let w = app::front().unwrap();
            let (x, y) = (NSPasteboard::pasteboardWithUniqueName(), NSPasteboard::pasteboardWithUniqueName());
            panel::put_files(&x, w.active().selected());
            w.active().set_row(w.active().row() + 1);
            panel::put_files(&y, w.active().selected());
            for b in [x, y] {
                if let panel::Files::Items(v) = panel::get_files(&b) {
                    println!("  board {:?}", v.iter().map(|i| &i.1.name).collect::<Vec<_>>());
                }
            }
        }
        "tab" => {
            let v = key_window().and_then(|w| w.contentView()).unwrap();
            for t in v.subviews().iter().filter_map(|v| v.downcast::<NSTabView>().ok()) {
                t.selectTabViewItemAtIndex(a.parse().unwrap());
                println!("  tabs {:?}", t.tabViewItems().iter().map(|i| i.label().to_string()).collect::<Vec<_>>());
            }
        }
        "focus" => {
            let w = key_window();
            let t = w.as_ref().and_then(|w| w.firstResponder()).and_then(|r| r.downcast::<NSText>().ok()).map(|t| t.string().to_string());
            println!("  modal {} text {t:?}", nsapp.modalWindow().is_some());
            println!("  key window {:?}, focus {:?}", w.as_ref().map(|w| w.title()), w.as_ref().and_then(|w| w.firstResponder()).map(|r| r.class().to_string()))
        }
        // Presses the button with this title in the front dialog.
        "press" => {
            fn find(v: &NSView, t: &str) -> Option<Retained<NSButton>> {
                v.subviews().iter().find_map(|v| match v.downcast_ref::<NSButton>() {
                    Some(b) if b.title().to_string() == t => Some(b.retain()),
                    _ => find(&v, t),
                })
            }
            match key_window().and_then(|w| w.contentView()).and_then(|v| find(&v, a)) {
                Some(b) => unsafe { b.performClick(None) },
                None => println!("  NO BUTTON {a}"),
            }
        }
        // Chooses an item of the last menu button in the front dialog.
        "pick" => {
            let v = key_window().and_then(|w| w.contentView()).unwrap();
            let p = v.subviews().iter().filter_map(|v| v.downcast::<NSPopUpButton>().ok()).last().unwrap();
            println!("  {:?}", p.itemTitles().iter().map(|t| t.to_string()).collect::<Vec<_>>());
            p.menu().unwrap().performActionForItemAtIndex(a.parse().unwrap());
        }
        c => println!("  unknown command {c}"),
    }
}
/// There is none while another app is in use; then the one that would be it.
fn key_window() -> Option<Retained<NSWindow>> {
    let nsapp = NSApplication::sharedApplication(mtm());
    #[allow(deprecated)]
    nsapp.keyWindow().or_else(|| nsapp.modalWindow()).or_else(|| nsapp.orderedWindows().iter().find(|w| w.isVisible() && w.canBecomeKeyWindow()))
}
fn press(k: &str) {
    let mut m = NSEventModifierFlags::empty();
    let mut rest = k;
    for (n, f) in [("CTRL+", NSEventModifierFlags::Control), ("ALT+", NSEventModifierFlags::Option), ("SHIFT+", NSEventModifierFlags::Shift), ("CMD+", NSEventModifierFlags::Command)] {
        if rest.len() > n.len() && rest.starts_with(n) {
            m |= f;
            rest = &rest[n.len()..];
        }
    }
    let ch = match rest {
        "ENTER" => "\r".into(),
        "ESCAPE" => "\u{1b}".into(),
        "TAB" => "\t".into(),
        "SPACE" => " ".into(),
        "BACKSPACE" => "\u{7f}".into(),
        "UP" => "\u{f700}".into(),
        "DOWN" => "\u{f701}".into(),
        "LEFT" => "\u{f702}".into(),
        "RIGHT" => "\u{f703}".into(),
        r if r.len() > 1 => "\u{f704}".into(),
        r => r.to_lowercase(),
    };
    send(keys::code(rest).expect("key"), &ch, m);
}
fn send(code: u16, s: &str, m: NSEventModifierFlags) {
    let nsapp = NSApplication::sharedApplication(mtm());
    let win = key_window();
    let n = win.as_ref().map_or(0, |w| w.windowNumber());
    let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, NSPoint::new(0.0, 0.0), m, NSProcessInfo::processInfo().systemUptime(), n, None, &ns(s), &ns(s), false, code,
    ).expect("event");
    // Alerts ignore made-up Return and Esc presses, but not the button shortcut behind them.
    if nsapp.modalWindow().is_some() && matches!(s, "\r" | "\u{1b}") && win.is_some_and(|w| w.performKeyEquivalent(&e)) {
        return;
    }
    nsapp.postEvent_atStart(&e, false);
}
