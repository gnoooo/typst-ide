# Typst IDE

[Typst Studio](https://gitlab.com/gnoooo/typst_studio), rebuilt with Tauri and Rust.
Harder. Better. Faster. Stronger.

![banner](./docs/images/banner.png)

A modern local Typst editor (not a lie anymore, since Electron has been replaced with Tauri), with an intuitive writing experience.

# Preview
![preview](./docs/images/preview.png)

# Installation
## Users
Check out the [releases](https://github.com/gnoooo/typst-ide/releases) page for the latest version.

Available versions:
- **Linux** : [Flatpak](https://flathub.org/apps/io.github.gnoooo.typst-ide) (`flatpak install flathub io.github.gnoooo.typst-ide`), AppImage (`typst-ide-<version>-x86_64.AppImage`), `.deb`, `.rpm`, and the [PKGBUILD](./packaging/aur/PKGBUILD) for Arch.
  The AppImage is portable (no installation): it uses the system `webkit2gtk-4.1` when available (like the `.deb`/`.rpm`) and falls back to the bundled copy otherwise. It supports AppImageUpdate through the published `.zsync` : see [docs/appimage.md](./docs/appimage.md).
- **Windows** : setup executable, plus a portable executable.
- Maybe MacOS in the future?

## Developers
### Prerequisites
- Rust + Cargo
- Node.js + npm
- Tauri CLI: `npm install -g @tauri-apps/cli@2.12.0` (or `cargo install tauri-cli`)

### Setup
Clone this repository:
```sh
git clone https://github.com/gnoooo/typst-ide
cd typst-ide
```

Install the git hooks (pre-commit / pre-push checks), once per clone:
```sh
./dev/hooks/install.sh
```

Install the frontend dependencies (only needed once):
```bash
cd frontend && npm install
```

Build the frontend once (Tauri embeds `frontend/dist` at compile time, so plain `cargo check|test` fail without it) :
```bash
npm run build
```

### Build the app
The `manage.sh` wrapper drives every build:

```bash
./manage.sh build                          # native bundles, plus Windows if the cross toolchain is present
./manage.sh build appimage                 # a single bundle (AppImage is post-processed, see docs/appimage.md)
./manage.sh build windows                  # NSIS installer + portable .exe (MinGW, cross-compiled from Linux)
./manage.sh build windows --container      # same but MSVC via cargo-xwin, CI-like and self-contained
./manage.sh build all --container          # everything (Linux + Windows) in the release container
./manage.sh build rust                     # frontend + cargo release only
./manage.sh build appimage --quick         # much faster local build (no LTO, parallel + incremental codegen)
./manage.sh clean --dry-run                # inspect what a cleanup would remove
./manage.sh clean build --yes              # reclaim cargo intermediates (keeps target/dist)
```

Flatpak packaging (see [docs/flatpak.md](./docs/flatpak.md)):

```bash
./manage.sh flatpak-sources                # regenerate packaging/flatpak/cargo-sources.json + node-sources.json
./manage.sh flatpak-build                  # install runtimes if needed, build + install + lints
./manage.sh flatpak-run                    # run the sandboxed app
./manage.sh flatpak-bump vX.Y.Z            # pin tag/commit in the Flatpak manifest (after a release tag)
```

`target/` grows fast (debug builds, cargo intermediates, container caches). `./manage.sh clean [build|cache|dist|image|all]` removes them safely, keeps the published `dist/` artifacts by default and never runs `cargo clean`. See [docs/appimage.md](./docs/appimage.md#nettoyage) for details.

Artifacts are collected by `dev/scripts/publish-artifacts.sh` into a single tree per build workspace, organized by OS: `target/dist/{linux,windows}/` for host builds and `target/container/dist/{linux,windows}/` for `--container` builds.
The AppImage is named `typst-ide-<version>-x86_64.AppImage`, the Windows installer and portable executable are named like the CI ones.

There is no Windows container on Linux (containers share the host kernel), but the release container cross-compiles Windows with `cargo-xwin` (no Windows machine and no host toolchain required). Without `--container`, `build all` uses MinGW and includes Windows only when `mingw64-gcc`, the Rust `x86_64-pc-windows-gnu` standard library and the NSIS stubs are available.

Otherwise it skips Windows with a hint:
```bash
# Fedora
sudo dnf install mingw64-gcc mingw64-gcc-c++ rust-std-static-x86_64-pc-windows-gnu mingw32-nsis
```

MinGW produces a portable `Typst IDE_<version>_x64-portable.exe` that needs `WebView2Loader.dll` next to it (both are published in `target/dist/windows/`). The container (MSVC) and the CI build a self-contained portable instead. Any portable executable requires the WebView2 Runtime on the target Windows machine, the NSIS installer installs it automatically if missing.

For reference, the underlying Tauri commands are:
- Windows (MinGW): 
  ```bash 
  cd crates/app && cargo tauri build --bundles nsis --target x86_64-pc-windows-gnu
  ```
- Windows (MSVC, container): 
  ```bash 
  tauri build --bundles nsis --runner cargo-xwin --target x86_64-pc-windows-msvc
  ```
- Linux: 
  ```bash 
  cd crates/app && NO_STRIP=1 cargo tauri build --target x86_64-unknown-linux-gnu
  ```
  (`NO_STRIP=1` avoids the `failed to bundle project 'failed to run linuxdeploy'` error)

See [docs/appimage.md](./docs/appimage.md) for the AppImage pipeline and [docs/windows-build.md](./docs/windows-build.md) for the Windows builds (MinGW vs container MSVC vs VM, troubleshooting).

Release builds are optimized for speed (`opt-level = 3`, thin LTO, one codegen unit), which takes long on a modest machine (tens of minutes on 2 cores). `--quick` (any target, `--container` included) overrides the profile through `CARGO_PROFILE_RELEASE_*` variables for local builds only; published builds keep the full profile.

The CI runs the same commands with the same pinned tools (Rust 1.98.1, Node 20.20.2, Tauri CLI 2.12.0) and publishes the same `dist/` layout. The only difference is that Windows is compiled natively (MSVC, windows-latest) in CI while the local container uses `cargo-xwin`.

# Usage
## Typical workflow
When you first open the app, you'll see two windows:
![First open](https://raw.githubusercontent.com/gnoooo/typst-ide/refs/heads/main/docs/images/walkthrought1.gif)

On the left, you'll find the editor, where you can write your Typst documents.
On the right, you'll find the preview, where you can see how your document looks like. You can now start typing your document, and the preview will update automatically as you type. It follows your cursor: the part of the document you are editing (or move the cursor to) stays around the middle of the preview, and clicking in the preview moves the cursor to the matching source. Only the pages on screen are rendered, so long documents stay fluid.

![Typing](https://raw.githubusercontent.com/gnoooo/typst-ide/refs/heads/main/docs/images/walkthrought2.gif)

But as you can see, on the top left, there are two buttons blinking:
- The blue one on the left, will prompt you to create a new project, by entering a name and a path. No worries, what you have typed so far will be saved in the created project.
- The orange one on the right, will prompt you to open an existing project. 


When a project is opened, or saved, the buttons will stop blinking (and the project creation button will be hidden), it's just a reminder so you open or create your project, so the auto-save feature works correctly.

As you may have noticed, another button is also visible: the notepad button. This button will open a notepad windows, where you can write snippets of text that you can reuse in your Typst documents.


## Notepad

The notepad is a simple text editor where you can write snippets of text that you can reuse in your Typst documents.

The notes have to scopes:
- **Global**: notes that are available across all projects.
- **Project**: notes that are only available in the current project.

You can delete, edit and preview a entire note using the buttons on the right side of each note.


## Markers

Typst IDE recognizes special comments (**markers**) like `// TODO: fix this` or `/* FIXME: … */`. Each marker has a keyword, a label and a color you can fully customize (menu **Edit** > **Manage markers**: five come by default: TODO, NOTE, COMMENT, FIXME, WARNING).

Marker lines are highlighted in the editor (with the tag in bold), a colored dot appears in the gutter and a stripe in the scrollbar. The **marker book** (toolbar button or `Ctrl + Alt + M`) lists all markers of the current document: search, filter, click to jump to the line, and `Ctrl + Shift + M` inserts a marker at the cursor. Only real comments are detected, so `//` inside strings or URLs never triggers a marker.


## Themes (`themes/`)

Themes are JSON files stored in `~/.config/io.github.gnoooo.typst-ide/themes/` (under Flatpak: `~/.var/app/io.github.gnoooo.typst-ide/config/io.github.gnoooo.typst-ide/themes/`). The app ships `default.json` with both light and dark palettes.

The active theme is stored as a relative path in localStorage (`theme-path`), and the active variant in `theme` (`light` or `dark`). A theme may define only `light`, only `dark`, or both (the missing variant is disabled in the picker).

Menu **Help > Change theme** (Aide > Changer de thème) lists the themes, and **Help > Open themes folder** (Aide > Ouvrir le dossier des thèmes) opens the folder in the file manager. After editing a JSON file, use the picker's **Reload** button.

The current theme is included in the configuration export (Settings section). Importing writes it only if the target theme file does not already exist.

```json
{
  "$schema": "https://raw.githubusercontent.com/gnoooo/typst-ide/main/schemas/theme.schema.json",
  "format": "typst-ide-color-scheme",
  "formatVersion": 1,
  "name": "My theme",
  "light": { "--bg": "#fdfdfd", "--text": "#202020" },
  "dark": { "--bg": "#1b1b1b", "--text": "#eeeeee" }
}
```

The [JSON Schema](./schemas/theme.schema.json) provides completion and validation in JSON editors when the `$schema` key is present.

Only **color values** for variables that already exist in the built-in theme are meaningful (anything else, including `url(...)`, is ignored).


# Philosophy
In the next paragraphs, I will refer to the official online Typst platform as "**Typst.app**".

## Why an editor?
Before we begin, I need to explain why I started again the project of a local Typst editor. 

The main reason is that I think some people prefer to have a local editor that runs as an app on their PC, even though ([Typst.app](https://typst.app)) is extremelly powerful. The official editor allows users to create or edit documents, collaboratively or not, with files stored online. 

However, some people feel more comfortable keeping their data in their hands, which is sometimes my case as well. But beyond that, sometimes there are situations where we just want to create small documents that don't need to be stored in the cloud. A local editor running directly on a PC, without requiring internet access, becomes a very practical solution.

## Why starting again?
First of all: I was **wrong**.

Between the beginning of this project and now, both my mindset and goal for this project have changed. 

At the beginning, I simply wanted to create a local editor with features that Typst.app doesn't provide, such as:
- Template creation
- Advanced LaTeX implementation (with SVG image)
- Mermaid.js support (also with SVG image inserted)
- And more

At the time, Electron seemed like the best choice, and all of those features were useful initially. However, as I kept adding more and more functionality, the project gradually became heavy and difficult to understand (even for me, its creator). 

I made many structural changes, spliting the code into more and more files. I wanted to make everything perfect, but I just made it even worse.

Then one day, a friend saw the app thought it looked cool. When he asked me what I had used to build it and I answered "**Electron**" he made a rather disgusted face and told me about Tauri. And I must admit it: I was tempted

The idea of restarting the project using Rust slowly became more and more appealing.

And you know what? It makes much more sense to build this kind of application in Rust. Previously, I was simply calling the Typst compiler through its CLI, which prevented me from tweaking it or using it to its fully. But Typst itself is written in Rust, which is perfect: it means we can directly use its crates and access the compilation functions.

As I'm writing this (2026-03-05), I'm **not** an expert in Rust, and in fact, this is my first time using it. I will sometimes rely on AI to help me, probably breaking things, rebuild them, and keep iterating until I fully understand the code and call it my own. 

I'm not here to propose a professionnal-grade app, just here to learn a new programming language. So if things are not perfect, please forgive me (I'm open to suggestions tho!).

## Guidelines of the project
To avoid losing focus again, I'm defining a few guidlines for the project.

### 1. Fully compatible
Typst IDE will be compatible with projects created with Typst.app (which will be simple since I'm using the same compiler). 

This differs from Typst Studio, which initially aimed for cross-platform compatibility but eventually diverged and became non-reversible. 

### 2. Technical simplicity
I will try to keep this project simple, and keep it that way. 

Previously, I thought simplicity meant small files, splitted, but I only made the project more and more complicated by introducing too much configurability. From now on, configuration will be kept to what is strictly necessary, so the project doesn't become unnecessarily complex.

### 3. Simple features, but useful ones
The goal is to add useful and powerful features, without making them overly complicated. 

For example, I plan to implement a note-pad feature that lets users save reusable elements within a project (or globally in the application), such as:
- a specific `@import` module regularly used
- a reusable function between multiple project
- a document template

Nothing complicated, but potentially very useful.

## Special thanks
A special thanks to the **Typst team** for providing such a wonderful tool! Perfect for people like me who are intimidated by complex (but yet powerful) languages like LaTeX for writing academic and professionnal documents.\
https://github.com/typst/typst


Thanks as well to **tfatchmann** for his examples and implementation of Typst's crates. I will rely on them until I fully understand how the Typst compiler works internally (world, etc.).\
https://github.com/tfachmann/typst-as-library
