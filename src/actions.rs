//! Every action of the Java app that makes sense on macOS, with its original macOS shortcuts.
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Navigation,
    Selection,
    View,
    Files,
    Window,
    Tab,
    Misc,
}
impl Category {
    pub const ALL: [(Category, &'static str); 7] = [
        (Category::Navigation, "action_categories.navigation"), (Category::Selection, "action_categories.selection"),
        (Category::View, "action_categories.view"), (Category::Files, "action_categories.file_operations"),
        (Category::Window, "action_categories.windows"), (Category::Tab, "action_categories.tabs"), (Category::Misc, "action_categories.misc"),
    ];
}

macro_rules! actions {
    ($($cat:ident { $($id:ident $main:literal $alt:literal;)* })*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Action { $($($id,)*)* }
        impl Action {
            pub const ALL: &'static [Action] = &[$($(Action::$id,)*)*];
            pub fn id(self) -> &'static str { match self { $($(Action::$id => stringify!($id),)*)* } }
            pub fn default_keys(self) -> (&'static str, &'static str) { match self { $($(Action::$id => ($main, $alt),)*)* } }
            pub fn category(self) -> Category { match self { $($(Action::$id => Category::$cat,)*)* } }
        }
    };
}
actions! {
    Navigation {
        Open "ENTER" "RIGHT"; OpenNatively "SHIFT+ENTER" ""; OpenInNewTab "CMD+ENTER" "CTRL+ENTER";
        OpenInOtherPanel "CMD+O" "CTRL+O"; OpenInBothPanels "SHIFT+CMD+O" "CTRL+SHIFT+O"; ShowInEnclosingFolder "" "";
        RevealInDesktop "CMD+L" "CTRL+L"; OpenCommandPrompt "ALT+C" ""; ToggleTerminal "F12" "";
        GoBack "CMD+[" "ALT+LEFT"; GoForward "CMD+]" "ALT+RIGHT"; GoToHome "SHIFT+CMD+H" "";
        GoToParent "BACKSPACE" "LEFT"; GoToParentInOtherPanel "CMD+BACKSPACE" "CTRL+BACKSPACE";
        GoToParentInBothPanels "SHIFT+CMD+BACKSPACE" "CTRL+SHIFT+BACKSPACE"; GoToRoot "SHIFT+BACKSPACE" "CTRL+\\";
        ChangeLocation "CMD+G" "CTRL+G"; ConnectToServer "CMD+K" "CTRL+K"; ShowServerConnections "SHIFT+CMD+K" "CTRL+SHIFT+K";
        PopupLeftDriveButton "ALT+F1" ""; PopupRightDriveButton "ALT+F2" ""; SwitchActiveTable "TAB" "SHIFT+TAB"; Stop "ESCAPE" "";
        AddBookmark "CMD+B" "CTRL+B"; EditBookmarks "" ""; ExploreBookmarks "SHIFT+CMD+B" "CTRL+SHIFT+B"; EditCredentials "ALT+CMD+K" "CTRL+ALT+K";
        ShowParentFoldersQL "ALT+1" ""; ShowRecentLocationsQL "ALT+2" ""; ShowRecentExecutedFilesQL "ALT+3" "";
        ShowBookmarksQL "ALT+4" ""; ShowRootFoldersQL "ALT+5" ""; ShowTabsQL "ALT+6" "";
        ShowFilePopupMenu "CMD+SPACE" "CTRL+SPACE"; OpenTrash "ALT+DELETE" "";
    }
    Selection {
        MarkSelectedFile "SPACE" "INSERT"; MarkGroup "KP+" "CTRL+SHIFT+="; UnmarkGroup "KP-" "CTRL+-";
        MarkAll "CMD+A" "CTRL+A"; UnmarkAll "CMD+D" "CTRL+D"; MarkExtension "SHIFT+KP+" "CTRL+="; InvertSelection "KP*" "CTRL+SHIFT+8";
        MarkNextRow "SHIFT+DOWN" ""; MarkPreviousRow "SHIFT+UP" ""; MarkNextPage "SHIFT+PAGEDOWN" ""; MarkPreviousPage "SHIFT+PAGEUP" "";
        MarkNextBlock "SHIFT+CMD+DOWN" "CTRL+SHIFT+DOWN"; MarkPreviousBlock "SHIFT+CMD+UP" "CTRL+SHIFT+UP";
        MarkToFirstRow "SHIFT+HOME" ""; MarkToLastRow "SHIFT+END" "";
        SelectNextRow "DOWN" ""; SelectPreviousRow "UP" ""; SelectNextPage "PAGEDOWN" ""; SelectPreviousPage "PAGEUP" "";
        SelectNextBlock "CMD+DOWN" "CTRL+DOWN"; SelectPreviousBlock "CMD+UP" "CTRL+UP"; SelectFirstRow "HOME" ""; SelectLastRow "END" "";
        CopyFilesToClipboard "CMD+C" "CTRL+C"; CopyFileNames "SHIFT+CMD+C" "CTRL+SHIFT+C"; CopyFileBaseNames "ALT+CMD+C" "CTRL+ALT+C";
        CopyFilePaths "ALT+SHIFT+C" ""; PasteClipboardFiles "CMD+V" "CTRL+V"; CompareFolders "ALT+CMD+M" "CTRL+M";
    }
    Files {
        View "F3" ""; Edit "F4" ""; Copy "F5" ""; LocalCopy "SHIFT+F5" ""; Move "F6" ""; Rename "SHIFT+F6" ""; Mkdir "F7" "";
        Mkfile "SHIFT+F7" "SHIFT+F4"; Delete "F8" "DELETE"; PermanentDelete "SHIFT+F8" "SHIFT+DELETE"; Pack "CMD+I" "CTRL+I"; Unpack "CMD+P" "CTRL+P";
        Email "CMD+S" "CTRL+S"; BatchRename "ALT+F6" ""; SplitFile "" ""; CombineFiles "" ""; ShowFileProperties "ALT+ENTER" "";
        CalculateChecksum "ALT+SHIFT+K" ""; ChangePermissions "ALT+SHIFT+P" ""; ChangeDate "ALT+SHIFT+D" ""; Find "CMD+F" "CTRL+F"; EmptyTrash "" "";
    }
    View {
        Refresh "F9" "CMD+R"; SwapFolders "CMD+U" "CTRL+U"; SetSameFolder "CMD+E" "CTRL+E"; ToggleShowFoldersFirst "" "";
        ToggleHiddenFiles "ALT+SHIFT+H" ""; ToggleShowParentFolder "" ""; ToggleTree "CMD+J" "CTRL+J"; ToggleUseSinglePanel "" "";
        SortByExtension "CMD+F3" "CTRL+F3"; SortByName "CMD+F4" "CTRL+F4"; SortBySize "CMD+F5" "CTRL+F5"; SortByDate "CMD+F6" "CTRL+F6";
        SortByPermissions "CMD+F7" "CTRL+F7"; SortByOwner "CMD+F8" "CTRL+F8"; SortByGroup "CMD+F9" "CTRL+F9"; ReverseSortOrder "" "";
        ToggleExtensionColumn "" ""; ToggleSizeColumn "" ""; ToggleDateColumn "" ""; TogglePermissionsColumn "" ""; ToggleOwnerColumn "" "";
        ToggleGroupColumn "" ""; ToggleAutoSize "" ""; ToggleToolBar "" ""; ToggleStatusBar "" ""; ToggleCommandBar "" "";
        SplitEqually "" ""; SplitVertically "" ""; SplitHorizontally "" "";
    }
    Tab {
        NewTab "CMD+T" "CTRL+T"; CloseTab "CMD+W" "CTRL+W"; CloseOtherTabs "SHIFT+CMD+W" "CTRL+SHIFT+W"; CloseDuplicateTabs "" "";
        DuplicateTab "ALT+D" ""; NextTab "SHIFT+CMD+]" "CTRL+PAGEDOWN"; PreviousTab "SHIFT+CMD+[" "CTRL+PAGEUP"; ToggleLockTab "" "";
        SetTabTitle "" ""; MoveTabToOtherPanel "" ""; CloneTabToOtherPanel "" "";
    }
    Window {
        NewWindow "CMD+N" "CTRL+N"; CloseWindow "F10" ""; MinimizeWindow "CMD+M" ""; MaximizeWindow "" "";
        RecallPreviousWindow "SHIFT+CMD+LEFT" "CTRL+SHIFT+LEFT"; RecallNextWindow "SHIFT+CMD+RIGHT" "CTRL+SHIFT+RIGHT"; BringAllToFront "" "";
        RecallWindow1 "CMD+1" "CTRL+1"; RecallWindow2 "CMD+2" "CTRL+2"; RecallWindow3 "CMD+3" "CTRL+3"; RecallWindow4 "CMD+4" "CTRL+4";
        RecallWindow5 "CMD+5" "CTRL+5"; RecallWindow6 "CMD+6" "CTRL+6"; RecallWindow7 "CMD+7" "CTRL+7"; RecallWindow8 "CMD+8" "CTRL+8";
        RecallWindow9 "CMD+9" "CTRL+9"; RecallWindow10 "CMD+0" "CTRL+0"; Quit "CMD+Q" "CTRL+Q";
    }
    Misc {
        ShowPreferences "CMD+," ""; ShowKeyboardShortcuts "" ""; GoToDocumentation "" ""; GoToWebsite "" ""; ReportBug "" ""; ShowAbout "" "";
    }
}

impl Action {
    pub fn from_id(s: &str) -> Option<Action> {
        Action::ALL.iter().copied().find(|a| a.id() == s)
    }
    pub fn label(self) -> String {
        use crate::i18n::{tr, try_tr};
        match self {
            Action::OpenCommandPrompt => "Open Terminal here".into(),
            Action::ToggleTerminal => "Terminal".into(),
            Action::ToggleUseSinglePanel => tr("ToggleSinglePanel.label"),
            Action::RevealInDesktop => crate::i18n::fmt("RevealInDesktop.label", &["Finder"]),
            Action::ToggleShowParentFolder => try_tr("ToggleShowParentFolder.label").unwrap_or("Show parent folder".into()),
            Action::ToggleToolBar => tr("ToggleToolBar.show"),
            Action::ToggleStatusBar => tr("ToggleStatusBar.show"),
            Action::ToggleCommandBar => tr("ToggleCommandBar.show"),
            Action::ToggleExtensionColumn => tr("extension"),
            Action::ToggleSizeColumn => tr("size"),
            Action::ToggleDateColumn => tr("date"),
            Action::TogglePermissionsColumn => tr("permissions"),
            Action::ToggleOwnerColumn => tr("owner"),
            Action::ToggleGroupColumn => tr("group"),
            Action::MaximizeWindow => tr("MaximizeWindow.label.mac_os_x"),
            a => {
                let id = a.id();
                if let Some(n) = id.strip_prefix("RecallWindow").filter(|n| n.parse::<u8>().is_ok()) {
                    return crate::i18n::fmt("RecallWindow.label", &[n]);
                }
                try_tr(&format!("{id}.label")).unwrap_or_else(|| words(id))
            }
        }
    }
    pub fn tooltip(self) -> Option<String> {
        crate::i18n::try_tr(&format!("{}.tooltip", self.id()))
    }
}
/// `ShowFileX` → `Show file x`, for the few actions the dictionaries lack.
fn words(id: &str) -> String {
    let mut s = String::new();
    for (i, c) in id.chars().enumerate() {
        if i > 0 && c.is_uppercase() {
            s.push(' ');
            s.extend(c.to_lowercase());
        } else {
            s.push(c);
        }
    }
    s
}

/// Key names are written `CTRL+ALT+SHIFT+CMD+KEY`; this puts the modifiers in that order.
pub fn normalize(k: &str) -> String {
    let u = k.trim().to_uppercase();
    let mut rest = u.as_str();
    let mut on = [false; 4];
    const M: [&str; 4] = ["CTRL+", "ALT+", "SHIFT+", "CMD+"];
    'a: loop {
        for (i, m) in M.iter().enumerate() {
            if rest.len() > m.len() && rest.starts_with(m) {
                on[i] = true;
                rest = &rest[m.len()..];
                continue 'a;
            }
        }
        break;
    }
    M.iter().zip(on).filter(|x| x.1).map(|x| *x.0).collect::<String>() + rest
}

/// Shortcut → action, defaults overlaid with the user's changes.
pub struct Keymap {
    map: HashMap<String, Action>,
    keys: HashMap<Action, [String; 2]>,
}
impl Keymap {
    pub fn new(custom: &std::collections::BTreeMap<String, [String; 2]>) -> Keymap {
        let mut k = Keymap { map: HashMap::new(), keys: HashMap::new() };
        for &a in Action::ALL {
            let (m, n) = a.default_keys();
            let v = custom.get(a.id()).cloned().unwrap_or([m.into(), n.into()]).map(|s| normalize(&s));
            k.keys.insert(a, v);
        }
        // Customised shortcuts win over defaults of other actions.
        for pass in [false, true] {
            for &a in Action::ALL {
                if custom.contains_key(a.id()) == pass {
                    for s in k.keys[&a].iter().filter(|s| !s.is_empty()) {
                        k.map.insert(s.clone(), a);
                    }
                }
            }
        }
        k
    }
    pub fn find(&self, key: &str) -> Option<Action> {
        self.map.get(key).copied()
    }
    /// Main and alternate shortcut, empty when unset or taken by another action.
    pub fn keys(&self, a: Action) -> [&str; 2] {
        let k = &self.keys[&a];
        [0, 1].map(|i| if self.map.get(&k[i]) == Some(&a) { k[i].as_str() } else { "" })
    }
}

/// `⌃⌥⇧⌘K` for display.
pub fn pretty(k: &str) -> String {
    let mut rest = k;
    let mut s = String::new();
    for (m, g) in [("CTRL+", "⌃"), ("ALT+", "⌥"), ("SHIFT+", "⇧"), ("CMD+", "⌘")] {
        if rest.len() > m.len() && rest.starts_with(m) {
            s += g;
            rest = &rest[m.len()..];
        }
    }
    s + match rest {
        "ENTER" => "↩",
        "BACKSPACE" => "⌫",
        "DELETE" => "⌦",
        "ESCAPE" => "⎋",
        "TAB" => "⇥",
        "SPACE" => "␣",
        "LEFT" => "←",
        "RIGHT" => "→",
        "UP" => "↑",
        "DOWN" => "↓",
        "HOME" => "↖",
        "END" => "↘",
        "PAGEUP" => "⇞",
        "PAGEDOWN" => "⇟",
        "KP+" => "+ (keypad)",
        "KP-" => "- (keypad)",
        "KP*" => "* (keypad)",
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_keymap_has_no_conflicts() {
        let k = Keymap::new(&Default::default());
        for &a in Action::ALL {
            let (m, n) = a.default_keys();
            assert_eq!(k.keys(a), [normalize(m).as_str(), normalize(n).as_str()], "{a:?}");
        }
    }
    #[test]
    fn custom_keys() {
        assert_eq!(normalize("cmd+shift+KP+"), "SHIFT+CMD+KP+");
        assert_eq!(normalize("SHIFT++"), "SHIFT++");
        let c = [("Mkdir".to_string(), ["F5".to_string(), String::new()])].into();
        let k = Keymap::new(&c);
        assert_eq!(k.find("F5"), Some(Action::Mkdir));
        assert_eq!(k.find("F7"), None);
        assert_eq!(k.keys(Action::Copy), ["", ""]);
        assert_eq!(pretty("SHIFT+CMD+BACKSPACE"), "⇧⌘⌫");
    }
    #[test]
    fn labels_exist() {
        for &a in Action::ALL {
            assert!(!a.label().is_empty() && !a.label().contains('{') && !a.label().contains("$["), "{a:?} {}", a.label());
        }
    }
}
