# RustCommander

A two-panel file manager for the keyboard: a port of
[muCommander](https://github.com/mucommander/mucommander) from Java to Rust. A native Mac app, and a
terminal program on Linux, FreeBSD and Windows.

- Copy, move, rename, pack, split, compare and search, with muCommander's shortcuts, themes and 27 languages
- Archives open like folders: zip, tar and 7z can be changed, rar, iso and others read
- SFTP, FTP(S), WebDAV, S3 and other cloud storage; SMB, NFS and AFP mounted by macOS (elsewhere: mount them yourself)
- Viewer for text, images, PDF and hex, and a text editor
- F3 on a folder shows its size in the list, and the sizes of all folders inside are known from then on

**Early version.** SFTP, FTP, WebDAV and S3 are tested against local servers. FTPS, SMB, NFS, AFP, Google
Cloud Storage, Azure, Google Drive, Dropbox, OneDrive and WebHDFS are written but have never met a real
server. Try it on copies first.

## Systems

| | |
|---|---|
| macOS | A native Mac app |
| Linux, FreeBSD, Windows | Two panels in the terminal: browse, view, edit, copy, move, rename, pack, delete, archives and servers. `rustcommander --tui` on a Mac |

Search, split, compare, batch rename and the other tools are only in the Mac app so far. Shortcuts are the same,
with Ctrl for Cmd; F1 lists them.

## Install

On an Apple silicon Mac, with [Homebrew](https://brew.sh):

    brew install --cask mitgor/tap/rustcommander

Downloads for macOS, Windows, Linux and FreeBSD are under
[Releases](https://github.com/mitgor/rustcommander/releases/latest).

## Build and run

    cargo run
    scripts/build-macos.sh        # macOS: dist/RustCommander.app
    scripts/build-unix.sh         # Linux, FreeBSD
    scripts\build-windows.ps1     # Windows

What each system needs, signing and notarization: [docs/BUILDING.md](docs/BUILDING.md). The Mac app asks for macOS 13
or later; only macOS 27 on Apple silicon has been used in earnest.

Settings are in `~/Library/Application Support/RustCommander`, `~/.config/rustcommander` or `%APPDATA%\RustCommander`.
On first start, preferences and bookmarks of muCommander are read from its own folder, which is never written to.
On macOS passwords can go to the Keychain; elsewhere they are asked for each time.

## Source

| | |
|---|---|
| `src/vfs/` | One `Fs` trait over local files, archives (libarchive) and servers |
| `src/jobs.rs` | Copy, move, delete, pack, split, …; asks through the `JobUi` trait |
| `src/{search,rename,sort}.rs` | Find, batch rename masks, column order |
| `src/{conf,theme,i18n,actions}.rs` | Preferences, themes, translations, actions and shortcuts |
| `src/ui/` | AppKit front end |
| `src/tui.rs` | Terminal front end |
| `docs/design.md` | Why it is built this way |

    cargo test                          # logic and file operations in temporary folders
    scripts/test-remote.sh [rclone]     # SFTP, FTP, WebDAV and S3 against throw-away local servers
    scripts/ui.sh script.txt [out]      # drives the real app, see src/ui/script.rs

Not ported: embedded terminal (F12 opens Terminal), vSphere, oVirt, Docker registry, Android and libguestfs
browsing, plug-ins, theme editor, update check, browser sign-in for cloud drives (tokens have to be entered).

## Licence

Copyright (C) 2026 mitgor. Based on [muCommander](https://github.com/mucommander/mucommander), Copyright (C)
the muCommander authors and contributors. GNU General Public License version 3 or later, like muCommander
itself: see [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md). An independent project, not endorsed by muCommander.
