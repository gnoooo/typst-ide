<p align="center">
  <strong>README</strong> · <a href="docs/INSTALL.md">Install</a> · <a href="docs/USAGE.md">Usage</a> · <a href="docs/CONFIGURATION.md">Configuration</a>
</p>
<p align="center">
  <a href="docs/ARCHITECTURE.md">Architecture</a> · <a href="docs/TROUBLESHOOTING.md">Troubleshooting</a> · <a href="docs/DEVELOPMENT.md">Development</a> · <a href="CHANGELOG.md">Changelog</a>
</p>

<h1 align="center">Typst IDE</h1>

<p align="center"><em>A local Typst editor with a live preview. Harder. Better. Faster. Stronger.</em></p>

<p align="center">
  <a href="https://github.com/gnoooo/typst-ide/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/gnoooo/typst-ide/ci.yml?branch=main&style=flat-square&label=CI"></a>
  <a href="https://github.com/gnoooo/typst-ide/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/gnoooo/typst-ide?style=flat-square"></a>
  <a href="https://flathub.org/apps/io.github.gnoooo.typst-ide"><img alt="Flathub" src="https://img.shields.io/flathub/v/io.github.gnoooo.typst-ide?style=flat-square&label=flathub"></a>
  <a href="https://aur.archlinux.org/packages/typst-ide"><img alt="AUR" src="https://img.shields.io/aur/version/typst-ide?style=flat-square&label=aur"></a>
  <img alt="Typst 0.15" src="https://img.shields.io/badge/typst-0.15-239dad?style=flat-square">
  <img alt="Tauri 2" src="https://img.shields.io/badge/tauri-2-24c8db?style=flat-square">
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-22c55e?style=flat-square"></a>
</p>

![Typst IDE](docs/images/banner.png)

Typst IDE is a desktop editor for [Typst](https://typst.app) documents that
runs entirely on your machine. It is [Typst Studio](https://gitlab.com/gnoooo/typst_studio)
rebuilt with Tauri and Rust: the Typst compiler is linked in as a library, so
the preview compiles in-process, follows your cursor and stays fluid on long
documents. Your files stay plain `.typ` files in a folder of your choice, fully
compatible with the Typst CLI and Typst.app.

## Why Typst IDE?

- **Local first**: no account, no cloud, no telemetry, no internet needed to write. The network is only used to download the Typst packages a document imports, to list the Typst Universe packages, and to check for a new version (Help menu, can be turned off). Projects are ordinary folders.
- **A live preview that follows you**: it compiles as you type, keeps the edited line around the middle of the preview, and a click in the preview moves the cursor to the matching source. Only the pages on screen are rendered, so a 300-page document stays fluid.
- **Multi-file projects**: edit any `.typ` file of the project (`Ctrl+P`) while the preview keeps compiling the main file, or preview the open file on its own.
- **Writing helpers**: Typst autocompletion and documentation on hover, a document outline, search and replace across the project, spell checking in French and English, bold/italic/underline shortcuts, table, grid, rectangle and figure builders, a bibliography manager, and a project file manager.
- **Packages and exports**: browse the Typst Universe packages and insert their import, export to PDF or to one SVG or PNG image per page.
- **Notepad and markers**: reusable snippets per project or global, and `// TODO:`-style markers collected in a marker book.
- **Make it yours**: JSON themes with light and dark variants (Catppuccin, Dracula, Gruvbox, Kanagawa, Nord, Solarized and Tokyo Night included), editor font, English and French interface, exportable configuration.
- **Native packages**: Flatpak on Flathub, AppImage, `.deb`, `.rpm`, an Arch `PKGBUILD`, and a Windows installer and portable executable, all built in CI.

## Quick start

Install from Flathub:

```bash
flatpak install flathub io.github.gnoooo.typst-ide
```

Or pick the file for your system on the
[latest release](https://github.com/gnoooo/typst-ide/releases/latest):

```bash
sudo apt install ./Typst.IDE_X.Y.Z_amd64.deb      # Debian, Ubuntu
sudo dnf install ./Typst.IDE-X.Y.Z-1.x86_64.rpm   # Fedora
chmod +x typst-ide-X.Y.Z-x86_64.AppImage          # any distribution, no install
```

On Windows, run `Typst.IDE_X.Y.Z_x64-setup.exe`, or the portable executable.
Arch users can build from the [PKGBUILD](packaging/aur/PKGBUILD). Every option,
and how to verify a download, is in [Install](docs/INSTALL.md).

Then open the app, start typing, and create a project (the blinking blue
button) so that the autosave has somewhere to write. [Usage](docs/USAGE.md)
walks through a first session.

![Typst IDE editor and preview](docs/images/preview.png)

## Documentation

| Guide | Start here if… |
|---|---|
| [Install](docs/INSTALL.md) | you want a package, want to verify a download, or want to know where files go. |
| [Usage](docs/USAGE.md) | you want the projects, preview, multi-file, notepad, markers and keyboard shortcuts. |
| [Configuration](docs/CONFIGURATION.md) | you want to change the theme, font, language, or move your configuration. |
| [Architecture](docs/ARCHITECTURE.md) | you want to know how the editor, the compiler and the preview fit together. |
| [Troubleshooting](docs/TROUBLESHOOTING.md) | the app does not start, the preview stays empty, or a file cannot be opened. |
| [Development](docs/DEVELOPMENT.md) | you are building from source, running tests or cutting a release. |
| [Changelog](CHANGELOG.md) | you want to see what changed between versions. |

## How it fits together

```
frontend (Monaco editor, preview, dialogs)
   │  Tauri IPC (invoke)
   ▼
crates/app (Tauri commands, compile worker, sandboxed file access)
   │
   ▼
crates/core (compile, preview pages, click/cursor mapping, notes and history DB)
   │
   ▼
crates/typst-as-library (Typst World: files, fonts, packages)
```

The editor sends the main file, plus the unsaved content of the file being
edited, to a compile worker. The compiler returns the page layout, and the
preview only asks for the SVG of the pages on screen. Read
[Architecture](docs/ARCHITECTURE.md) for the details.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `Ctrl+P` | open a project file |
| `Ctrl+S` | export the PDF |
| `Ctrl+R` | compile now |
| `Ctrl+E` | show or hide the console |
| `Ctrl+B` / `Ctrl+I` / `Ctrl+U` | bold, italic, underline |
| `Ctrl+/` | comment the line |
| `Ctrl+Shift+M` / `Ctrl+Alt+M` | add a marker, open the marker book |
| `Ctrl+Shift+N` / `Ctrl+Shift+O` | new project, open a project |
| `F1` | Monaco command palette |

The full list, zoom included, is in [Usage](docs/USAGE.md#keyboard-shortcuts).

## Development

```bash
./manage.sh dev     # run the app with hot reload
./manage.sh test    # Rust and frontend test suites
./manage.sh check   # versions, fmt, clippy, audits
```

Setup, builds, packaging and the release process are described in
[Development](docs/DEVELOPMENT.md).

## Philosophy

In the next paragraphs, I will refer to the official online Typst platform as "**Typst.app**".

### Why an editor?

The main reason is that I think some people prefer to have a local editor that
runs as an app on their PC, even though [Typst.app](https://typst.app) is
extremely powerful. The official editor allows users to create or edit
documents, collaboratively or not, with files stored online.

However, some people feel more comfortable keeping their data in their hands,
which is sometimes my case as well. But beyond that, sometimes there are
situations where we just want to create small documents that don't need to be
stored in the cloud. A local editor running directly on a PC, without requiring
internet access, becomes a very practical solution.

### Why starting again?

First of all: I was **wrong**.

Between the beginning of this project and now, both my mindset and goal for
this project have changed.

At the beginning, I simply wanted to create a local editor with features that
Typst.app doesn't provide, such as:

- Template creation
- Advanced LaTeX implementation (with SVG image)
- Mermaid.js support (also with SVG image inserted)
- And more

At the time, Electron seemed like the best choice, and all of those features
were useful initially. However, as I kept adding more and more functionality,
the project gradually became heavy and difficult to understand (even for me,
its creator).

I made many structural changes, splitting the code into more and more files. I
wanted to make everything perfect, but I just made it even worse.

Then one day, a friend saw the app and thought it looked cool. When he asked me
what I had used to build it and I answered "**Electron**", he made a rather
disgusted face and told me about Tauri. And I must admit it: I was tempted.

The idea of restarting the project using Rust slowly became more and more
appealing.

And you know what? It makes much more sense to build this kind of application
in Rust. Previously, I was simply calling the Typst compiler through its CLI,
which prevented me from tweaking it or using it fully. But Typst itself is
written in Rust, which is perfect: it means we can directly use its crates and
access the compilation functions.

As I'm writing this (2026-03-05), I'm **not** an expert in Rust, and in fact,
this is my first time using it. I will sometimes rely on AI to help me,
probably breaking things, rebuilding them, and iterating until I fully
understand the code and call it my own.

I'm not here to propose a professional-grade app, just here to learn a new
programming language. So if things are not perfect, please forgive me (I'm
open to suggestions though!).

### Guidelines of the project

To avoid losing focus again, I'm defining a few guidelines for the project.

1. **Fully compatible.** Typst IDE stays compatible with projects created with
   Typst.app (which is simple since it uses the same compiler). This differs
   from Typst Studio, which initially aimed for cross-platform compatibility but
   eventually diverged and became non-reversible.
2. **Technical simplicity.** Previously, I thought simplicity meant small,
   split files, but I only made the project more and more complicated by
   introducing too much configurability. Configuration is now kept to what is
   strictly necessary.
3. **Simple features, but useful ones.** Useful and powerful features, without
   making them overly complicated. The notepad is an example: it saves reusable
   elements within a project (or globally), such as an `@import` used
   regularly, a function shared between projects, or a document template.

### Special thanks

A special thanks to the **[Typst team](https://github.com/typst/typst)** for
providing such a wonderful tool! Perfect for people like me who are
intimidated by complex (but powerful) languages like LaTeX for writing
academic and professional documents.

Thanks as well to **[tfachmann](https://github.com/tfachmann/typst-as-library)**
for his examples and implementation of Typst's crates, which this project
started from.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). The licences of the bundled
libraries, dictionaries and fonts are listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

---

<p align="center"><sub>Typst IDE: your Typst documents, on your machine.</sub></p>
