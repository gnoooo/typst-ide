# Troubleshooting

<p align="center">
  <a href="../README.md">README</a> · <a href="INSTALL.md">Install</a> · <a href="USAGE.md">Usage</a> · <a href="CONFIGURATION.md">Configuration</a>
</p>
<p align="center">
  <a href="ARCHITECTURE.md">Architecture</a> · <strong>Troubleshooting</strong> · <a href="DEVELOPMENT.md">Development</a> · <a href="../CHANGELOG.md">Changelog</a>
</p>

Start with these in every case:

- Open the compilation console (`Ctrl+E`). Compile errors, package downloads
  and backend errors are reported there.
- Run the app from a terminal (`typst-ide`, `flatpak run io.github.gnoooo.typst-ide`
  or the AppImage) to see its log.

## The preview stays empty or shows an error

- A compile error stops the preview from updating: the console and the red
  underlines in the editor say where it is. In a multi-file project, the error
  may be in another file, which the file list (`Ctrl+P`) marks with a red icon.
- If **View > Auto-compile** is off, compile with `Ctrl+R`.
- If "preview the open file alone" is on, the chapter is compiled without what
  `main.typ` defines and can fail on its own. Uncheck it in the file list.
- A message saying Typst crashed means the compiler panicked. The preview was
  reset: edit the document to compile again, and report the document if it
  happens every time.

## A package does not download

Typst packages (`@preview/...`) are downloaded the first time they are used,
which needs the network. A download gives up when the server cannot be reached
within 15 s, does not answer within 30 s, or takes more than 5 minutes. A
failed download is tried again a minute later, at the next compile, so that
each keystroke does not wait for the network again. Packages go to Typst's
package cache, shared with the Typst CLI, so a package fetched with
`typst compile` is reused.

The certificates of the system are used, like the Typst CLI does, so a company
or school network whose proxy has its own certificate authority works as it
does in the browser. A proxy set in the usual environment variables
(`HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`) is used. Local packages (`@local/...`) must be in Typst's data
directory, see [Configuration](CONFIGURATION.md#where-files-are-stored).

## What I type is not saved

The autosave only writes inside a project. As long as the blue and orange
buttons blink, no project is open: create one (blue) or open one (orange), and
what you typed is kept. If a save fails (disk full, folder removed, no
permission), an error toast says so and the editor stays on its file.

## A project from the history cannot be opened

The folder was moved, renamed or is on a drive that is not mounted. The history
offers to pick the folder again. Under Flatpak, folders outside your home
directory (external drives) have to be picked again after a restart, as the
sandbox only keeps access to what the file chooser granted.

## An image or file cannot be found

Typst resolves relative paths from the file they are written in. In a chapter
inside a subfolder, `image("images/a.png")` looks in `chapters/images/`. Use a
root-absolute path, `image("/images/a.png")`. Images inserted from the app
already use that form.

## The AppImage does not start

Most often FUSE 2 is missing. Install `libfuse2` (`fuse2` on Arch,
`fuse-libs` on Fedora), or run the AppImage without FUSE:

```bash
APPIMAGE_EXTRACT_AND_RUN=1 ./typst-ide-X.Y.Z-x86_64.AppImage
```

If the window opens but clicks in the preview do nothing, the AppImage is
using its bundled WebKit. Installing `webkit2gtk-4.1` on the system makes it
use the system one, like the `.deb` and `.rpm`.

## The window is blank on Linux

This is usually the GPU path of WebKitGTK. Try disabling DMA-BUF rendering:

```bash
WEBKIT_DISABLE_DMABUF_RENDERER=1 typst-ide
```

## Windows: the portable executable does not start

The portable executable needs the Microsoft WebView2 Runtime. It is part of
Windows 11 and most Windows 10 installations. Otherwise use the installer,
which installs it, or get it from Microsoft.

## Keyboard shortcuts do nothing

Some shortcuts are caught by the desktop or the input method before the app
sees them (`Ctrl+Alt+M` is `AltGr+M` on some layouts, the app handles both).
The menus show every action with its shortcut, and `F1` lists the editor
commands.

## Reporting a bug

Open an [issue](https://github.com/gnoooo/typst-ide/issues) with the version
you installed, the package format, your
distribution or Windows version, and the console or terminal output. A small
document that reproduces the problem helps a lot.
