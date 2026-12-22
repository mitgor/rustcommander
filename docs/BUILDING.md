# Building RustCommander

| System | Front end | Script | Result in `dist/` |
|---|---|---|---|
| macOS 13 or later | Mac app, and the terminal version with `--tui` | `scripts/build-macos.sh` | `RustCommander.app`, `.zip` |
| Linux | Terminal | `scripts/build-unix.sh` | `.tar.gz` |
| FreeBSD | Terminal | `scripts/build-unix.sh` | `.tar.gz` |
| Windows 10 or later, x64 | Terminal | `scripts\build-windows.ps1` | `.zip` |

All need a current stable Rust, from <https://rustup.rs> or the system's packages. Every pull request is
built and tested on these systems, see `.github/workflows/ci.yml`; the results can be downloaded there.
Only 64-bit systems are supported.

## macOS

    xcode-select --install
    scripts/build-macos.sh

This signs ad hoc, which is enough for your own Mac. To pass the app on you need a certificate from Apple's
developer program and Apple's notarization:

    security find-identity -v -p codesigning
    xcrun notarytool store-credentials rustcommander       # once; asks for the Apple ID
    NOTARY_PROFILE=rustcommander scripts/build-macos.sh "Developer ID Application: …"

Two certificates with the same name: use the long number in front of the name instead.

The app is for the kind of processor it was built on. For the other kind, add the target with `rustup target add`
and use `cargo build --target`; the script does not do this.

## Linux

    # Debian, Ubuntu
    sudo apt install build-essential pkg-config libarchive-dev libssl-dev
    # Fedora
    sudo dnf install gcc pkgconf-pkg-config libarchive-devel openssl-devel
    # Arch
    sudo pacman -S --needed base-devel libarchive openssl
    # openSUSE
    sudo zypper install gcc pkg-config libarchive-devel libopenssl-devel

    scripts/build-unix.sh

Running it needs libarchive and OpenSSL 3, and a system no older than the one it was built on. The trash needs `gio`
from GLib, which nearly every desktop has.

## FreeBSD

    sudo pkg install rust pkgconf
    scripts/build-unix.sh

libarchive and OpenSSL are part of the system. `pkg install glib` for the trash.

## Windows

1. Rust, with the *C++ build tools* of Visual Studio that its installer offers.
2. vcpkg, for libarchive:

       git clone https://github.com/microsoft/vcpkg C:\vcpkg
       C:\vcpkg\bootstrap-vcpkg.bat

3. In PowerShell:

       powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1

vcpkg elsewhere: set `VCPKG_ROOT` or pass `-Vcpkg`. Keep the DLLs next to `rustcommander.exe`. Windows Terminal shows
it best.

## Tests

    cargo test                          # macOS, Linux, FreeBSD; needs zip and unzip
    scripts\build-windows.ps1 -Test     # Windows
