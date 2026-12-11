# Install

<p align="center">
  <a href="../README.md">README</a> · <strong>Install</strong> · <a href="USAGE.md">Usage</a> · <a href="CONFIGURATION.md">Configuration</a>
</p>
<p align="center">
  <a href="ARCHITECTURE.md">Architecture</a> · <a href="TROUBLESHOOTING.md">Troubleshooting</a> · <a href="DEVELOPMENT.md">Development</a> · <a href="../CHANGELOG.md">Changelog</a>
</p>

Typst IDE ships for Linux (x86_64) and Windows (x64). Every
[release](https://github.com/gnoooo/typst-ide/releases/latest) is built and
tested by GitHub Actions from the tagged commit. A macOS build may come later.

The Typst compiler and its default fonts are built into the app: there is
nothing else to install. An internet connection is only needed the first time
a document imports a Typst package (`@preview/...`), to list the Typst Universe
packages, and for **Help > Check for updates**. The app never downloads or
installs a new version itself.

## Linux

| Format | File | Install |
|---|---|---|
| Flatpak (recommended) | from [Flathub](https://flathub.org/apps/io.github.gnoooo.typst-ide) | `flatpak install flathub io.github.gnoooo.typst-ide` |
| Debian, Ubuntu | `Typst.IDE_X.Y.Z_amd64.deb` | `sudo apt install ./Typst.IDE_X.Y.Z_amd64.deb` |
| Fedora, openSUSE | `Typst.IDE-X.Y.Z-1.x86_64.rpm` | `sudo dnf install ./Typst.IDE-X.Y.Z-1.x86_64.rpm` |
| Any distribution | `typst-ide-X.Y.Z-x86_64.AppImage` | `chmod +x` it and run it, no install |
| Arch Linux and derivatives | [`PKGBUILD`](../packaging/aur/PKGBUILD) | `makepkg -si` |

Use `apt install ./file.deb` rather than `dpkg -i`, so the dependencies
(`webkit2gtk-4.1` and GTK 3) are installed too.

### Flatpak

The Flatpak has no static file permission. Projects, images and exports are
reached through the file chooser (XDG portals), which grants access to what you
pick and nothing else. Its only other permissions are the display, GPU
rendering and the network (for Typst packages). [Configuration](CONFIGURATION.md#where-files-are-stored)
lists where the sandboxed app keeps its data.

### AppImage

The AppImage is portable: no installation and no root access. It uses the
system `webkit2gtk-4.1` when the host has it (like the `.deb` and `.rpm`), and
falls back to the copy it bundles otherwise.

It supports [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate)
through the `.zsync` file published next to it, so an update only downloads
the parts that changed:

```bash
appimageupdatetool typst-ide-X.Y.Z-x86_64.AppImage
```

If it does not start because FUSE is missing, see
[Troubleshooting](TROUBLESHOOTING.md#the-appimage-does-not-start).

### Arch Linux

The [`PKGBUILD`](../packaging/aur/PKGBUILD) builds the tagged sources. Its
checksum is updated after each release tag. It needs the menu entry
[`packaging/typst-ide.desktop`](../packaging/typst-ide.desktop) next to it:

```bash
mkdir typst-ide && cd typst-ide
curl -LO https://raw.githubusercontent.com/gnoooo/typst-ide/main/packaging/aur/PKGBUILD
curl -LO https://raw.githubusercontent.com/gnoooo/typst-ide/main/packaging/typst-ide.desktop
makepkg -si
```

The build takes a while (the Typst compiler is compiled in release mode).

## Windows

| Format | File | Notes |
|---|---|---|
| Installer | `Typst.IDE_X.Y.Z_x64-setup.exe` | installs the WebView2 Runtime if it is missing |
| Portable | `Typst.IDE_X.Y.Z_x64-portable.exe` | no install, needs the WebView2 Runtime (present on Windows 11 and most Windows 10) |

## Verify the download

Each release has a `SHA256SUMS` file covering every published file:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

## Updating

| Format | How |
|---|---|
| Flatpak | `flatpak update` |
| `.deb`, `.rpm` | install the new file over the old one |
| AppImage | AppImageUpdate, or replace the file |
| Windows | run the new installer, or replace the portable executable |

Your projects, notes, history, templates and themes are kept across updates.
They live outside the application, see
[Configuration](CONFIGURATION.md#where-files-are-stored).

## Building from source

Building the app yourself (Rust, Node.js and the Tauri CLI) is covered in
[Development](DEVELOPMENT.md).
