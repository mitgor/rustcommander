//! Preferences window. Every change applies at once.
use super::*;
use crate::conf::Prefs;
use crate::i18n::{LANGUAGES, tr};
use crate::theme;

type Flag = fn(&mut Prefs) -> &mut bool;

fn get<T>(f: impl FnOnce(&mut Prefs) -> T) -> T {
    f(&mut app::prefs(|p| p.clone()))
}
fn check(key: &str, f: Flag) -> Row {
    let b = check_box(&tr(key), get(|p| *f(p)));
    on_click(&b, move |b| {
        let on = b.downcast_ref::<NSButton>().is_some_and(|b| b.state() == NSControlStateValueOn);
        app::set_prefs(|p| *f(p) = on);
        acts::refresh_views();
        app::windows().iter().for_each(|w| {
            w.relayout();
            w.panels.iter().for_each(|p| p.root.relayout())
        });
    });
    (String::new(), Retained::into_super(b))
}
fn field(title: String, f: fn(&mut Prefs) -> &mut String) -> Row {
    let t = text_field(&get(|p| f(p).clone()));
    let me = t.clone();
    tools::on_change(&t, move || {
        let s = me.stringValue().to_string();
        app::set_prefs(|p| *f(p) = s);
        acts::refresh_views();
    });
    (title, Retained::into_super(t))
}
fn choice(title: String, names: &[String], now: usize, set: impl Fn(usize) + 'static) -> Row {
    let p = popup(names, now);
    on_click(&p, move |b| set(b.downcast_ref::<NSPopUpButton>().map_or(0, |b| b.indexOfSelectedItem().max(0) as usize)));
    (title, Retained::into_super(Retained::into_super(p)))
}
type Row = (String, Retained<NSControl>);

fn page(tabs: &NSTabView, title: &str, rows: Vec<Row>) {
    let area = Area::new(|_| {});
    let lw = rows.iter().filter(|r| !r.0.is_empty()).map(|r| label(&r.0).fittingSize().width.ceil()).fold(0.0, f64::max);
    let mut y = 14.0;
    for (t, c) in rows {
        if !t.is_empty() {
            let l = label(&t);
            l.setFrame(rect(14.0, y + 4.0, lw + 4.0, 18.0));
            area.addSubview(&l);
            c.setAccessibilityLabel(Some(&ns(&t)));
        }
        let x = if t.is_empty() { 14.0 } else { 22.0 + lw };
        c.setFrame(rect(x, y, 560.0 - x - 14.0, 24.0));
        area.addSubview(&c);
        y += 30.0;
    }
    let i = NSTabViewItem::new();
    i.setLabel(&ns(title));
    i.setView(Some(&area));
    tabs.addTabViewItem(&i);
}

pub fn show() {
    let k = |s: &str| tr(&format!("prefs_dialog.{s}"));
    let tabs = NSTabView::initWithFrame(NSTabView::alloc(mtm()), rect(0.0, 0.0, 580.0, 460.0));

    let mut langs = vec!["(macOS)".to_string()];
    langs.extend(LANGUAGES.iter().map(|l| l.1.to_string()));
    let now = LANGUAGES.iter().position(|l| l.0 == get(|p| p.language.clone())).map_or(0, |i| i + 1);
    const DATES: [&str; 8] = ["%m/%d/%y %I:%M %p", "%m/%d/%Y %I:%M %p", "%m/%d/%Y %H:%M", "%d/%m/%Y %H:%M", "%d.%m.%Y %H:%M", "%d.%m.%Y %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%d %H:%M:%S"];
    let mut dates: Vec<String> = DATES.iter().map(|d| d.to_string()).collect();
    let mine = get(|p| p.date_format.clone());
    if !dates.contains(&mine) {
        dates.push(mine.clone());
    }
    let shown: Vec<String> = dates.iter().map(|d| crate::util::format_date(crate::util::now_ms(), d)).collect();
    let at = dates.iter().position(|d| *d == mine).unwrap_or(0);
    page(&tabs, &k("general_tab"), vec![
        choice(k("language"), &langs, now, |i| app::set_prefs(|p| p.language = if i == 0 { String::new() } else { LANGUAGES[i - 1].0.into() })),
        choice(k("date_time"), &shown, at, move |i| {
            app::set_prefs(|p| p.date_format = dates[i].clone());
            acts::refresh_views();
        }),
        check("prefs_dialog.confirm_on_quit", |p| &mut p.confirm_quit),
        field(tr("terminal"), |p| &mut p.terminal),
    ]);
    let start = ["last", "custom"];
    let now = start.iter().position(|s| *s == get(|p| p.startup.clone())).unwrap_or(0);
    page(&tabs, &k("folders_tab"), vec![
        choice(k("startup_folders"), &[k("last_folder"), k("custom_folder")], now, move |i| app::set_prefs(|p| p.startup = start[i].into())),
        field(k("left_folder"), |p| &mut p.startup_left),
        field(k("right_folder"), |p| &mut p.startup_right),
        check("prefs_dialog.show_hidden_files", |p| &mut p.show_hidden),
        check("prefs_dialog.show_ds_store_files", |p| &mut p.show_ds_store),
        check("prefs_dialog.show_system_folders", |p| &mut p.show_system_folders),
        check("prefs_dialog.show_parent", |p| &mut p.show_parent),
        check("prefs_dialog.compact_file_size", |p| &mut p.compact_size),
        check("prefs_dialog.follow_symlinks_when_cd", |p| &mut p.cd_follows_symlinks),
        check("prefs_dialog.show_tab_header", |p| &mut p.always_show_tabs),
        {
            let b = check_box(&k("lexicographic_order_of_files"), !get(|p| p.natural_sort));
            on_click(&b, |b| {
                let on = b.downcast_ref::<NSButton>().is_some_and(|b| b.state() == NSControlStateValueOn);
                app::set_prefs(|p| p.natural_sort = !on);
                acts::refresh_views();
            });
            (String::new(), Retained::into_super(b))
        },
        {
            let secs = [0u32, 1, 2, 3, 5, 10];
            let names = secs.map(|s| if s == 0 { k("no_quick_search_timeout") } else { s.to_string() });
            let now = secs.iter().position(|s| *s == get(|p| p.quick_search_timeout)).unwrap_or(2);
            choice(k("quick_search_timeout_sec"), &names, now, move |i| app::set_prefs(|p| p.quick_search_timeout = secs[i]))
        },
    ]);
    let themes = theme::available();
    let now = themes.iter().position(|t| *t == get(|p| p.theme.clone())).unwrap_or(0);
    let import = button(&k("import_theme"), |_| {
        let Some(f) = form::choose_file() else { return };
        let name = crate::vfs::stem_of(f.rsplit('/').next().unwrap_or("")).to_string();
        let r = std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|x| theme::Theme::parse(&name, &x).map(|_| x));
        let r = r.and_then(|x| {
            if theme::available().contains(&name) {
                return Err(crate::i18n::fmt("directory_already_exists", &[&name]));
            }
            std::fs::create_dir_all(theme::dir()).and_then(|_| std::fs::write(theme::dir().join(format!("{name}.xml")), x)).map_err(|e| e.to_string())
        });
        match r {
            Ok(()) => app::set_theme(&name),
            Err(e) => form::error(&tr("error"), &e),
        }
    });
    page(&tabs, &k("appearance_tab"), vec![
        choice(k("themes"), &themes.clone(), now, move |i| app::set_theme(&themes[i])),
        (String::new(), Retained::into_super(import)),
        check("ToggleToolBar.show", |p| &mut p.toolbar),
        check("ToggleStatusBar.show", |p| &mut p.status_bar),
        check("ToggleCommandBar.show", |p| &mut p.command_bar),
        check("ToggleAutoSize.label", |p| &mut p.auto_size_columns),
    ]);
    let root = Area::new(|_| {});
    root.addSubview(&tabs);
    let t = tabs.clone();
    root.set_layout(move |s| t.setFrame(rect(8.0, 8.0, s.width - 16.0, s.height - 16.0)));
    let w = window(&k("title"), 600.0, 470.0, &root);
    root.relayout();
    app::show(&w, |_| false, || true, || {});
}
