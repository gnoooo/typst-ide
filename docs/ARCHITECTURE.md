# Architecture

<p align="center">
  <a href="../README.md">README</a> · <a href="INSTALL.md">Install</a> · <a href="USAGE.md">Usage</a> · <a href="CONFIGURATION.md">Configuration</a>
</p>
<p align="center">
  <strong>Architecture</strong> · <a href="TROUBLESHOOTING.md">Troubleshooting</a> · <a href="DEVELOPMENT.md">Development</a> · <a href="../CHANGELOG.md">Changelog</a>
</p>

Typst IDE is a [Tauri 2](https://tauri.app) application: a web frontend in the
system webview (WebKitGTK on Linux, WebView2 on Windows) and a Rust backend
that links the Typst compiler as a library. There is no Typst CLI process and
no server.

## Layout

```
typst-ide/
├── frontend/                  web UI (Vite, Monaco editor, Tailwind)
│   ├── src/js/                one module per feature (preview, workspace, notepad, ...)
│   ├── src/i18n/              en.json, fr.json
│   └── tests/                 Vitest suites
├── crates/
│   ├── app/                   Tauri binary: commands, compile worker, sandbox, i18n
│   ├── core/                  compile, preview pages, click and cursor mapping, SQLite
│   └── world/                 the Typst World: files, fonts, packages
├── packaging/                 Flatpak manifest, AUR PKGBUILD, desktop files
├── schemas/                   JSON Schema for themes
├── dev/                       git hooks, build and packaging scripts
└── manage.sh                  project manager (build, test, check, release)
```

| Crate | Role |
|---|---|
| `world` (`typst-ide-world`) | Implements Typst's `World`: serves the main file and the editor's unsaved content from memory, every other file from disk (checked against its fingerprint once per compile, dropped after 30 compiles unused), fonts (the project's font files, then the system and embedded ones), packages (downloaded into Typst's own cache, with progress events) and the Typst Universe index (`universe.rs`), which completion also uses. Under the MIT licence, with options (`WorldBuilder`) and examples, so that other programs can use it. |
| `core` | Compiles to a page layout, renders pages to SVG, maps a preview click to a source position and the cursor to a preview position, exports PDF, SVG and PNG. Answers the editor's completion and hover requests with Typst's own IDE functions (`compiler/ide.rs`). Also the notes and history databases, project-wide search and replace (`search.rs`), spell checking with embedded Hunspell dictionaries (`spell.rs`, `dictionaries/`), the versions of a package already installed (`universe.rs`, the index itself is in `world`) and the new version check (`update.rs`). No Tauri dependency, so it is tested and benchmarked on its own. |
| `app` | The Tauri side: commands called by the frontend (one module per area in `commands/`), the compile worker thread, the file-system sandbox, the external preview window, native dialogs and backend translations. |

On the frontend, each feature is one module of `frontend/src/js/`. Among the
recent ones: `typst-assist.js` (completion and hover), `outline.js` (document
outline), `project-search.js` (search and replace in the project),
`spellcheck.js` (spelling marks and quick fixes), `package-browser.js` (Typst
Universe), `update-check.js` (new version notice), `word-count.js` (status
line) and `editor-actions.js` (editor commands whose labels follow the
interface language).

## From a keystroke to the preview

```
keystroke ─▶ workspace.getCompileSources()
               { main file, main path, active file + unsaved content }
                 │ invoke('render_preview')
                 ▼
          compile worker (one at a time, newest request wins)
                 │ compile_to_preview_html
                 ▼
          layout: page sizes + page hashes + cursor position
                 │
                 ▼
          preview: sized placeholders, then preview_pages for the
          pages on screen (SVG, rendered in parallel, cached by hash)
```

- **Throttling**: the delay before a compile follows the measured compile
  time, and a compile starts at least every ~0.7 s while typing.
- **Incremental**: the `World` is kept between compiles. Sources are updated in
  place so Typst's memoization (`comemo`) reuses everything that did not
  change.
- **Lazy pages**: a compile returns the layout only. Each preview (the
  embedded one and the external window) asks for the pages it shows, and
  releases the ones far off-screen.
- **Images** are served once through a custom URL scheme instead of being
  embedded in every page.
- **Panics**: a panic inside Typst is caught, reported as a diagnostic, and
  the next compile starts from a fresh `World`.

## Multi-file projects

The frontend keeps one Monaco model per open file (`frontend/src/js/workspace.js`).
A compile request carries `Sources { main_path, main, active }`:

- `main_path` and `main`: the file compiled (the project's main file, or the
  open file when "preview the open file alone" is on).
- `active`: the file in the editor with its unsaved content, served instead of
  the disk version.

Diagnostics (`DiagnosticInfo`) and click results (`ClickResult`) carry the
project-relative path of their file, so the frontend underlines errors and
opens files in the right place. Every path from the frontend is resolved
inside the compile root, and a path escaping it is rejected.

## Saving

The autosave is debounced (800 ms) and remembers the file each change belongs
to. Switching files, projects or windows writes the pending save first, and a
save that fails keeps the editor on its file so nothing is lost. Files are
written atomically (temporary file, then rename). An external change is
detected by comparing size and modification time, then a content hash.

## Security model

- **File-system sandbox**: backend file commands only accept paths under the
  open project, the app's own directories, or paths the user picked in a
  native dialog. Paths with `..` segments are rejected.
- **Flatpak**: no static file permission. Projects come from the file chooser
  portal and are reached through document-portal mounts.
- **Rendering**: user content reaches the DOM through text nodes or sanitized
  SVG, never as raw HTML, and the test suite checks the known sinks.
- **Packages**: downloads time out after 30 s and archives are extracted
  atomically. The Typst Universe index is limited to 32 MB and 30 s.
- **Network**: besides packages, the app only reads the Typst Universe index
  and the latest GitHub release of Typst IDE (1 MB, 15 s). The update check
  only accepts a github.com release page as link and never downloads or
  installs anything.
