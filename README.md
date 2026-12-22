# RustCommander

A two-panel file manager for the keyboard: a port of
[muCommander](https://github.com/mucommander/mucommander) from Java to Rust, as a native Mac app.

- Copy, move, rename, pack, split, compare and search, with muCommander's shortcuts, themes and 27 languages
- Archives open like folders: zip, tar and 7z can be changed, rar, iso and others read
- SFTP, FTP(S), WebDAV, S3 and other cloud storage; SMB, NFS and AFP mounted by macOS
- Viewer for text, images, PDF and hex, and a text editor

**Early version.** SFTP, FTP, WebDAV and S3 are tested against local servers. FTPS, SMB, NFS, AFP, Google
Cloud Storage, Azure, Google Drive, Dropbox, OneDrive and WebHDFS are written but have never met a real
server. Try it on copies first.

## Build and run

Needs a current Rust from <https://rustup.rs> (2024 edition) and Xcode's command line tools.

    cargo run
    scripts/bundle.sh         # dist/RustCommander.app

The bundle asks for macOS 13 or later; only macOS 27 on Apple silicon has been tried.

`scripts/bundle.sh "Developer ID Application: …"` signs with your certificate instead of ad hoc. With
`NOTARY_PROFILE=name` (made with `xcrun notarytool store-credentials name`) it also has Apple notarize
the app, which other people's Macs require for downloads.

Settings are in `~/Library/Application Support/RustCommander`. On first start, preferences and bookmarks
of muCommander are read from `~/Library/Preferences/muCommander`; that folder is never written to.
Passwords go to the Keychain.

## Source

| | |
|---|---|
| `src/vfs/` | One `Fs` trait over local files, archives (libarchive) and servers |
| `src/jobs.rs` | Copy, move, delete, pack, split, …; asks through the `JobUi` trait |
| `src/{search,rename,sort}.rs` | Find, batch rename masks, column order |
| `src/{conf,theme,i18n,actions}.rs` | Preferences, themes, translations, actions and shortcuts |
| `src/ui/` | AppKit front end |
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
