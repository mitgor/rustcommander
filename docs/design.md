# Design

A port of the Java muCommander to Rust that a muCommander user can pick up without relearning.

## Goals
- Same behaviour a muCommander user has in their fingers: two panels, tabs, marks, quick search,
  original macOS keymap, command bar, themes, translations, job collision/error semantics.
- One VFS under everything: local, archives (nested too), remote servers.
- Never lose data: overwrite and archive edits go through a temp file + rename; a move only
  deletes the source after the destination is safely committed.

## Non-goals
Java look & feels, OSGi plug-ins; vSphere, oVirt, Docker registry, ADB and libguestfs back-ends (each needs a
proprietary server or an external tool).

## Approaches considered
| UI | Trade-off |
|---|---|
| **AppKit through `objc2` (chosen)** | Native tables, menus, Quick Look, dark mode, accessibility. More verbose. |
| egui / Slint | Faster to write, but not a Mac app: own text, own menus, own focus rules. |
| Tauri / web | A browser engine for two lists. |

| Archives | Trade-off |
|---|---|
| **macOS's own `libarchive` (chosen)** | zip, tar.*, 7z, rar, iso, cpio, ar/deb, rpm, xar, cab with one small FFI file. |
| One crate per format | ~10 dependencies, uneven quality, no rar. |

| Remote | Trade-off |
|---|---|
| SFTP `russh`, FTP(S) `suppaftp`, object/cloud stores `opendal`, SMB/NFS/AFP mounted by macOS (NetFS) | Each is the least code for full behaviour. OpenDAL's own sftp has no password login and its ftp no rename. |

## Shape
- `src/vfs/` `Fs` trait + `Loc` (file system + path); `local`, `archive`, `sftp`, `ftp`, `dal`.
- `src/jobs.rs` copy/move/delete/pack/split/combine/... UI-free; questions go through `JobUi`.
- `src/{search,rename,sort,...}.rs` pure logic, unit-tested against the Java semantics.
- `src/ui/` AppKit only. Slow work is on threads, results come back via the main run loop.
- Settings: `~/Library/Application Support/RustCommander/`. The Java app's folder is only ever
  **read** (bookmarks, user themes, keymap-compatible defaults). Passwords live in the Keychain.

## Details
- Whole files are written through `Loc::store` (temp name, then rename) wherever a write is visible
  while it runs; object stores commit on finish and abort otherwise.
- One thread walks the tree, makes folders and asks questions. Files up to 1 MB, local or on SFTP, FTP, WebDAV or S3, are put aside and copied eight at
  a time; what fails there is repeated alone, where it can ask. 20,000 small files: 2.5 times as fast as one by one.
  With 40 ms to the server, 100 small files: 4 to 20 times as fast. Large files: over SFTP up to 32 reads or 64 writes
  are on their way at once, to S3 eight parts.
- FTP keeps its connections for the next file. When a server refuses another one, `at_once` falls to what is open.
- Ten or more files for one folder on a server: it is listed once (`Taken`), instead of looking up every name. A name
  that might be there, in any spelling of upper and lower case, is still looked up.
- Within one WebDAV server or S3 bucket the server makes the copy itself (`Fs::copy`); if it can't, the contents go
  through here as before.
- `sizes` remembers what counting a tree found, for every folder in it. An entry is dropped when the app changes
  something below it, and not shown when the folder has another date. Deeper changes by other programs need another F3.
- One lock (`jobs::hold`) covers every change inside archives.
- The terminal is Terminal.app, not an embedded one. The folder tree shows the branch of the current folder only.
- Default keys that differ from Java: Compare folders Alt+Cmd+M, Close tab Cmd+W, Home Shift+Cmd+H.
- Never run against a real server: FTPS, SMB/NFS/AFP, GCS, Azure, Google Drive, Dropbox, OneDrive, WebHDFS.

## Other systems
Everything but `src/ui/` builds on Linux, FreeBSD and Windows. What differs is behind `cfg` where it is used: copying
(`copyfile` or a plain copy), the trash, hidden files, owners, Keychain, network mounts.

| Front end there | Trade-off |
|---|---|
| **Terminal, `ratatui` (chosen)** | One file, the same keys, works over ssh. No pictures, no mouse. |
| GTK or Qt | At home on Linux only; a second and third user interface the size of the Mac one. |
| egui / Slint everywhere | Would replace the Mac app with something less like a Mac. |

Inside the program `C:\dir` is `/C:/dir`, and `/` lists the drives. `vfs::local::native` turns that into `\\?\C:\dir` and
refuses names that Windows would read as something else (`..\x`, `a:b`), since they may come from an archive or a server.
