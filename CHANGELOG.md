# Release Notes

## v1.11.1

### Lost text

- **New project in an existing folder** : a folder that already has a `main.typ` is refused, with a message pointing to **Open project**. The editor opened empty and the first keystroke replaced the file.
- **Reload from disk** : the text you chose to discard no longer comes back over the external version when switching files or closing the window.
- **New project from a draft** : what was typed without a project becomes the `main.typ` of the new project instead of being erased. Nothing is created when the draft cannot be saved.

### Fixes

- **Completion** : the suggestions no longer open on every word of plain text. They still open in code, after `#` for example, and with `Ctrl+Space` (#14).
- **File manager** : a file or folder can be moved to a parent folder, with **Move to…** or by dragging it.
- **Renamed files** : a new file with the old name of a renamed open file can be opened again.
- **Structures** : the table, grid and rectangle dialogs insert `in` instead of `inches`, which Typst does not know.
- **Dialogs** : `Escape` in a text prompt closes only that prompt, not the window below it.
- **History** : dates are shown in local time instead of UTC, and an added project appears in the list at once.
- **Word count** : `#set` and `#show` rules written on several lines are no longer counted as text, and the text between two escaped `\$` is.
- **Save state** : the unsaved mark goes off after a reload from disk or a replace in the whole project.

### Notes

- **Dependencies** : `zbus` updated to 5.19.2 for the security advisory RUSTSEC-2026-0724 (a malformed D-Bus message could cut the app off from D-Bus).

## v1.11.0

### Highlights

- **Autocompletion and tooltips** : Typst's own completion engine suggests functions, parameters, fields, symbols, fonts, project files (the images in `image("`, the `.typ` files in `#include "`...), packages (every Typst Universe package and version after `#import "@`, and the ones on the computer, `@local` included) and document labels, with their documentation. Hovering a name shows its documentation or value.
- **Search and replace in project** (`Ctrl+Shift+F`) : finds a text in every file of the project and opens the chosen match. The **⇄** button replaces one match, one file or every file found. Open files can be undone with `Ctrl+Z`.
- **Typst Universe packages** : **Edit > Typst Universe packages…** searches the official package list by name, keyword or description, and inserts the `#import` of the chosen version at the cursor. The list is kept for a day and still works offline.
- **Spell checking** : unknown words of the text are underlined, in French or English. Code, math, raw text, labels, links and comments are left out. `Ctrl+.` or right-click > **Spelling suggestions** lists the corrections and **Add to dictionary**. The language is found for each file (its `#set text(lang: ..)`, else its words), or chosen in the **View** menu, where the checker can also be turned off.
- **New default dark theme** : neutral graphite instead of slate blue, with the editor on a slightly lighter surface and the slate blue of the light theme kept as accent. An unedited `default.json` gets the new dark colors at the next launch, an edited one is left as it is.
- **Bundled themes** : **Help > Change theme** now offers Catppuccin, Dracula, Gruvbox, Kanagawa, Nord, Solarized and Tokyo Night, with a light and a dark variant where the original palette has one. They are copied to the themes folder and can be edited like any theme. A copy left unedited is updated with the app, an edited one is kept. Contributed by Mordelia.
- **Live theme editing** : saving the active theme file, from any editor or a script, applies it at once, without **Reload** in the picker. A file caught half written keeps the previous colors. Contributed by Mordelia.
- **Project fonts** : the font files of the project folder (`.ttf`, `.otf`, `.ttc`, `.otc`, in a `fonts/` folder for example) are used by the document without being installed, before the system fonts of the same family. A font file added, imported or removed is taken into account at the next compile.
- **Package downloads** : the first compile that imports a package shows the progress of its download at the bottom right, instead of a preview that seems frozen until it ends.
- **PDF export options** : **File > PDF export options…** exports to an archive standard (PDF/A-1 to PDF/A-4), makes the PDF accessible to screen readers (PDF/UA-1), or keeps only some pages (`1-3, 5, 8-`). Typst checks the document against the chosen standards and says what to fix. The standards are remembered per project, the pages until the app closes.
- **Export as images** : **File > Export pages as SVG...** and **...as PNG...** write one file per page (PNG at 300 dpi).
- **New version notice** : **Help > Check for updates** says when a newer Typst IDE is published on GitHub and links to its release page. Nothing is downloaded or installed. The check at startup (once a day) is on by default only for the AppImage and Windows builds, the other packages being updated by their package manager. **Help > Check at startup** turns it on or off.
- **Open from the file manager** : a double-click on a `.typ` file, or **Open with > Typst IDE**, opens its folder as the project with that file as the main file. `typst-ide report.typ` and `typst-ide folder` do the same from a terminal. The desktop entry declares the standard `text/x-typst` type. In the Flatpak, only the file itself is shared with the app: a document that uses images or chapters next to it needs its folder opened with **Open a project**.

### Editor

- **Go to definition** (`F12`, `Ctrl+click`, right-click > **Go to Definition**) : jumps to where a variable or function is defined, in the file or in the project file it is imported from, to the heading or figure of a `@label` reference, or opens the file of an `#include` or `#import` path. `Alt+F12` peeks at it in a read-only view. The functions of Typst and of packages are not opened, their documentation shows on hover.
- **Format document** (`Shift+Alt+F`, **Edit > Format document**) : formats the file with typstyle, the formatter of the Typst community. Code is spaced and indented, long calls are cut at 80 columns, imports are sorted, and the text is left as written. A file with syntax errors is not formatted, and `// @typstyle off` keeps the next element as it is.
- The editor indents with 2 spaces, like the Typst documentation and typstyle, instead of 4. A file already indented otherwise keeps its own indentation.
- **Document outline** (`Ctrl+Shift+H`, **Edit > Document outline**) : lists the headings of the file, filters them and jumps.
- A line under the editor shows the save state and the word count of the file or of the selection.
- **File > Export PDF** (`Ctrl+S`) is now in the menu, and **Export PDF as...** gets its own shortcut, `Ctrl+Shift+S`.

### Fixes

- **Notepad** : the messages for a note that cannot be created, edited or deleted, and for a project note without an open project, now show. They stopped the action with an error instead.
- **Autosave** : no save happens while an external change is waiting to be resolved, unsaved text is written when the window closes, and the main file cannot be deleted from the file manager.
- **Files** : deleting, replacing and importing files no longer follows symlinks out of the project, replaced files keep their permissions, and an interrupted template update is rolled back.
- **Projects** : project paths and packages cannot read outside their folder, package archives are size-capped, and same-size edits in the middle of a small file are detected.
- **History** : a history entry is kept when its notes cannot be removed.
- **Export as images** : asks before replacing page files that already exist, and names the files of a previous, longer export that stay in the folder.
- **Language switch** : the editor commands (`F1` palette, right-click menu) take the new language at once.
- **Writing helpers** : completion and tooltips no longer wait for a compile in progress (`Ctrl+Space` still does), and find the cursor faster in long files.
- **Rename while typing** : what is typed during a rename or move is written to the new file instead of recreating the old one.
- **Theme buttons** : the blinking **New project** and **Open a project** buttons no longer turn see-through between two blinks, which showed on themes whose background differs from the buttons.
- **Editor popups** : the documentation, error and quick fix popups of the first lines are no longer cut by the top of the editor.
- **Move a folder** : the references to the files of a moved or renamed folder (`#include "chapters/intro.typ"`) are updated again in the editor.
- **Errors you were not told about** : a preview window that cannot open, a failed project search, a configuration import where one section fails (the others are still imported), a file manager or template window that cannot load and a link that cannot open now each show a message.
- **Warnings** : Typst's warnings (an unknown font family, for example) were never shown. They are now underlined in yellow in the editor and written once in the console, without stopping the preview.
- **Export errors** : a failed PDF or image export names the file, line and column of each error, and Typst's hints on how to fix it, instead of the message alone.
- **PDF creation date** : exported PDFs carry their creation date (local time), like those of the Typst CLI, unless the document sets one with `#set document(date: ..)`.
- **Failed saves** : a write that fails (full disk, for example) no longer leaves a `.tmp` file next to the project files.
- **Saves on Windows** : a save no longer fails when an antivirus, the search indexer or another save holds the file for a moment. It is tried again for up to a second.
- **Today's date** : `datetime.today()` gives the local date. It gave the UTC one, so a document compiled shortly after midnight in Europe showed the day before.
- **Preview speed** : a file already checked for the current compile is served from memory without looking up its path on disk again each time Typst asks for it during that compile.
- **Packages** : a package or version that does not exist on Typst Universe is reported as not found instead of a network error, and is no longer asked for twice. A download that times out is no longer retried, which doubled the wait. A failed download is tried again after a minute, instead of at every keystroke. A large package on a slow connection now has 5 minutes, where 30 s for the whole download could never be enough. Downloads use the certificates of the system, like the Typst CLI, so they work behind a company or school proxy with its own certificate authority (the package list and the update check too).
- **Memory** : files the document stopped using (a removed image, for example) are dropped from memory after 30 compiles instead of staying until the project is closed. Completions and tooltips do not count as compiles.
- **Interface** : translations completed, dialogs keep the keyboard focus inside them, and menus, buttons and the split handle are labelled for screen readers.

### Notes

- **Dependencies** : updated for the latest security advisories, among them the SQLite bundled with `rusqlite` (0.44), `rustls`, `serde_json` and `url`. The CI audit is green again, and runs on `dev` too. Dependabot now proposes the dependency updates once a month.
- **Typst updates** : the procedure to follow a new Typst version is in `docs/DEVELOPMENT.md`, and `./manage.sh check` makes sure a single Typst version is used everywhere (`Cargo.lock`, manifests, READMEs).
- **Links** : only the main window may open a link in the browser, `https://` only, with the default browser. The preview and tutorial windows no longer have that permission. The rules are described in the Security model of `docs/ARCHITECTURE.md`.
- **CI** : the frontend is checked by ESLint (`npm run lint`, in `./manage.sh check`). The World and core tests also run on Windows, and `crates/world` is checked with Rust 1.92, the minimum it promises.
- **Cleanup** : unused code, translations and dependencies removed (`regex`, `@tailwindcss/cli`, `concurrently`, `esbuild`, `vite-plugin-monaco-editor`), a duplicate copy of the icon font (3.7 MB) dropped from the sources, and the clipboard permissions reduced to reading, the only use.
- **Licences** : the licences of the bundled libraries, dictionaries and fonts are listed in `THIRD_PARTY_NOTICES.md`, installed with every package. The project licence is GPL-3.0-or-later everywhere, as in `LICENSE`.
- **Typst World** : the `typst-as-library` crate, which had little left of the example it came from, is now `crates/world` (`typst-ide-world`, type `ProjectWorld`), under the MIT licence so that other programs can use it. It has options (`ProjectWorld::builder`: fonts, package folders, `sys.inputs`, fixed date, offline), a download observer per world, the Typst Universe index (moved from `core`), two examples and a README for people outside the project.
- The settings export now includes spell checking, its language and the update check at startup.
- Symlinks pointing outside the project (a shared assets folder, for example) are no longer readable by Typst.

## v1.10.0

### Highlights

- **Multi-file projects** : the editor can show any `.typ` file of the project (chapters split with `#include`…) while the preview and the PDF export keep compiling the main file, with the unsaved content of the file being edited. A toolbar dropdown (`Ctrl+P`, also in Monaco's `F1` palette) lists the project's `.typ` files with a filter, the main-file tag, unsaved and error markers, and a shortcut to the file manager (#6).
- **Preview the open file alone** : an option in the same dropdown makes the preview compile the file shown in the editor as a document of its own (remembered per project); the PDF export always compiles the main file.

### Editor

- Each open file keeps its own undo history, cursor and scroll position.
- Switching files writes the pending autosave first and stays on the current file if it fails, so nothing typed is lost or written into the wrong file.
- External-change detection follows the file shown in the editor; renames, moves and deletions in the file manager follow the open files.
- Images inserted from a file in a subfolder use a root-absolute path (`/images/…`) so Typst finds them.

### Fixes

- **Diagnostics** : an error in an included file is underlined in that file instead of `main.typ`, and the console names the file.
- **Preview clicks** : a click on included content opens the included file at the right place instead of moving the cursor in `main.typ`.
- **Autosave** : content typed while a save was being written could be marked as saved and never written.
- **Toolbar** : the structures chevron stays symmetric when its menu is open.

### For developers

- `Sources { main_path, main, active }` feeds preview, click resolution and PDF export; `DiagnosticInfo` and `ClickResult` carry the project-relative file path. Paths sent by the frontend stay inside the compile root.

## v1.9.0

### Highlights

- **Large documents stay fluid** : the preview only renders and displays the pages on screen, a 300-page document opens in ~1.6 s instead of ~5 s (and ~100x less data reaches the webview), memory stays around 1 GB instead of growing past 4 GB while typing, and the interface no longer freezes on file, database or bibliography work.
- **The preview follows the cursor** : while typing (also continuously, without waiting for a pause), when moving the cursor without editing, in math, headings or after a space, at any window zoom, and the edited line stays around the middle of the preview.
- **Typst panics no longer close the app** : the error is shown in the preview and the next compile starts clean.

### Performance

- **Preview** : a compile returns the page layout only; each preview lays out sized placeholders and fetches the pages it shows, rendered in parallel on all cores and cached by page hash. Pages far off-screen are released, and the external preview window fetches its own pages.
- **Images** : each image is sent to the preview once, by URL, instead of being embedded in base64 in every page that shows it (~200 KB less per page with an image).
- **Compilation** : included and imported files are parsed once and updated incrementally, files are checked against the disk once per compile, Typst's memoization keeps the last 2 compiles instead of 30, and fonts and the standard library are warmed up in the background at startup.
- **Latency** : the delay before a compile follows the measured compile time instead of the document size (a document compiling in ~230 ms waits ~230 ms, not 500 ms), and a compile starts at least every ~0.7 s while typing.
- **Responsiveness** : about 40 file, database, bibliography, template, theme and font commands run off the UI thread; comment markers are read from Monaco's own tokens; external-change detection compares size and modification time before hashing anything.
- **Release builds** are optimized for speed (`opt-level = 3`) instead of size.

### Fixes

- **Preview, cursor jump** : a position is found when the cursor is not on text (after a space, on an empty line, in math, on a heading marker, a label or a closing bracket); typing in a heading no longer jumps to the outline or a running header; the jump lands on the right page when the window zoom is not 100 % (WebKitGTK scales `offsetTop` by the webview zoom, which put the preview about a page above at 90 %).
- **Preview** : a preview that starts empty (external window opened or reloaded, embedded preview restored after the external one) no longer stays blank or misses pages.
- **Toolbar** : the quick-access toolbar stays on one line in narrow windows instead of wrapping onto 2 to 5 lines; the window can no longer be narrower than 460 px.
- **External changes** : the IDE's own autosave is no longer reported as an external change while typing.
- **Projects** : switching projects flushes the previous project's pending autosave before the backend root moves (the last ~800 ms of typing are no longer lost), and opening a folder without a `.typ` file no longer leaves the app unable to save.
- **File safety** : a move never replaces an existing destination (including hidden files that the tree does not list), imports add a numeric suffix instead of overwriting, and folder copies skip symlinks and refuse to copy a folder into itself.
- **Bibliography** : values are written brace-delimited (literal quotes are valid BibLaTeX, `""` doubling was not), entry/field names and braces are validated, multi-line values and `@string`/`@comment`/`@preamble` are parsed correctly, and concurrent read-modify-writes are serialized.
- **Security** : the FS sandbox no longer accepts any folder under `$HOME` or any path containing `..`, the Flatpak portal check resolves the path first, and only picker-granted history entries are re-granted at startup.
- **Packages** : Typst's own package cache/data directories are reused (including `@local` packages), downloads time out after 30 s, and archives are extracted atomically outside the file-cache lock.
- **Notes** : project ids are normalized textually (trailing slash, `.`, `//`, `..`) and no longer depend on the folder existing or on symlink resolution, so a project keeps its notes when its folder is temporarily missing (unmounted drive, symlinked parent) and removing the project purges all of them; a one-time migration re-links the notes written by older versions, and an imported configuration is re-linked immediately.
- **Config** : exports are written atomically.
- **i18n** : backend errors and native dialog titles follow the UI language instead of being hard-coded in French.

### For developers

- **Benchmark** : `cargo run --release -p core --example bench_preview -- DIR` measures the preview pipeline on a project (first preview, typing, reopening, scrolling, click, PDF export, memory); `crates/core/examples/gen_bench_doc.py` generates a large test document.
- **Fast local builds** : `./manage.sh build --quick` builds much faster on modest machines (no LTO, parallel codegen, incremental) through `CARGO_PROFILE_RELEASE_*` overrides; published builds keep the full profile.
- **Tests** : the cursor jump is checked against where Typst itself places a marker inserted at the cursor, and preview cache tests no longer depend on test order.
- `serde_json` and `regex` are pinned in the core crate, and the wasm demo build output is no longer tracked.

## v1.8.1

### Highlights

- **Faster preview** : only the pages that changed are sent back, stale requests are dropped instead of racing, the last compiled document is reused when the preview is clicked, and the editor buffer is no longer hashed with BigInt maths every two seconds. Large documents stay smooth.
- **Safer file operations** : template copies are confined to the project roots and written atomically, and package-cache cleanup failures are reported instead of silently swallowed.

### Performance

- **Preview** : only changed pages cross the IPC boundary (the full page-hash list is sent alongside), a newer request supersedes a pending one, and pages render with `content-visibility` and a flat shadow so off-screen pages are skipped.
- **Compilation** : the last compiled document is reused when the preview is clicked, the Typst world is reused for PDF export when the root matches, and stale SVG cache entries are evicted by reusing the page hashes instead of re-hashing every file.
- **Editor** : the two-second poll hashes the buffer with 32-bit FNV-1a (`Math.imul`, matching the Rust `file_hash`) instead of BigInt per byte, which removes a visible stall on large documents in WebKitGTK.
- **Lists** : the seven list filters share a single debounced search helper.

### Fixes

- **Templates** : files are written atomically (temp file + rename), so a crash cannot leave a torn `lib.typ`, and `copy_template_to_project` now goes through the shared root check instead of trusting a frontend-supplied path (an arbitrary directory could be deleted and overwritten).
- **Preview cache** : the file fingerprint now includes an edge-content sample hash, so a same-length rewrite that keeps the mtime is detected on filesystems with coarse timestamps.
- **Packages** : a failed `.ok` marker write and the best-effort cleanup calls are logged instead of hidden, and the download cleanup is guarded.
- **Projects** : trailing path separators are normalised.
- **Database** : a project's notes are purged with their history entry, mutations fail on rows that vanished, and history is reordered on reopen.
- **Bibliography** : rewriting a `.bib` file now fails loudly when the file changed underneath.
- **Frontend** : paste handling no longer fires the text default before the image branch, history and notepad mutations report failures, image paths and figure captions are escaped before being interpolated into Typst source, and a dead CSS class plus a stray HTML attribute were removed.
- **AppImage** : the previous artifact is kept when the repack fails.

### For developers

- **Layout** : packaging lives under `packaging/` (PKGBUILD in `packaging/aur/`), hooks, scripts and demo under `dev/`, and `RELEASE_NOTES.md` is now `CHANGELOG.md`.
- **manage.sh** : documented sysexits codes (64-78) with `manage.sh codes`, npm audit status in `info`, clippy and Flatpak manifest path validation in `check`, an offline npm-sources coverage check, a coloured usage screen, and `flatpak-builder-tools` pinned to a commit.
- **Hooks** : pre-push prints step-by-step progress, blocks a push when the frontend lockfile has vulnerabilities, and post-commit mirrors to the local bare remote in the background.
- **CI** : actions pinned by commit SHA with a read-only token, superseded runs cancelled, Flatpak builds restricted to release tags (pinned to the commit under test), version consistency verified before publishing, and `SHA256SUMS` published with the artifacts.
- **Packaging** : the AUR package uses the real source checksums and `cargo build --locked`.

## v1.8.0

### Highlights

- **JSON themes** : themes are now user-editable JSON files with light and dark variants, selectable from the Help menu.
- **Automatic system language** : the interface follows the system locale on first launch, with English as fallback.
- **Scratch draft** : text typed without an open project is autosaved and restored at startup.
- **Flathub** : the app is published on Flathub as `io.github.gnoooo.typst-ide`.

### Themes

- **Themes are JSON files** stored in the `themes/` config folder. `default.json` ships with both light and dark palettes; user themes can define one or both variants.
- **Help > Change theme** lists the themes with their light/dark variants. A missing variant is disabled. **Help > Open themes folder** opens the folder in the file manager, and **Reload** re-reads it after editing a file.
- The active theme path and variant are persisted, so the selection survives restarts. The old generated `theme.json` is no longer used.
- `schemas/theme.schema.json` documents the JSON format for completion and validation in JSON editors.
- The current theme is included in the configuration export (Settings section) and restored on import when the target theme file does not already exist.

### Application identity

- **New identifier** : the Tauri identifier is now `io.github.gnoooo.typst-ide` instead of `com.typst.ide`, to match the Flathub application ID. The app data/config directories change accordingly.
- **Automatic migration** : on first launch, if the old directory exists and contains files, the app copies its contents to the new directory. The migration runs once, never overwrites non-empty destination files, and keeps the old directory as a backup.
  - Linux: `~/.config/com.typst.ide` → `~/.config/io.github.gnoooo.typst-ide`
  - Linux: `~/.local/share/com.typst.ide` → `~/.local/share/io.github.gnoooo.typst-ide`
  - Flatpak: `~/.var/app/io.github.gnoooo.typst-ide/config/com.typst.ide` → `~/.var/app/io.github.gnoooo.typst-ide/config/io.github.gnoooo.typst-ide`
  - Flatpak: `~/.var/app/io.github.gnoooo.typst-ide/data/com.typst.ide` → `~/.var/app/io.github.gnoooo.typst-ide/data/io.github.gnoooo.typst-ide`
  - Windows: `%APPDATA%\com.typst.ide` → `%APPDATA%\io.github.gnoooo.typst-ide`
  - Windows: `%LOCALAPPDATA%\com.typst.ide` → `%LOCALAPPDATA%\io.github.gnoooo.typst-ide`
- **Manual fallback** : if the automatic migration fails, close the app and copy the **contents** of the old folders into the new ones. Do not copy the folder itself into the destination.

### Improvements

- **System language** : the UI now follows `LANGUAGE`, then `LC_ALL`, `LC_MESSAGES` and `LANG`, instead of always defaulting to French. English is used when the locale is not French. The language setting still overrides the system locale.
- **Scratch draft** : content typed while no project is open is autosaved to `draft.typ` in the app data folder and restored on the next startup.
- **Typst syntax highlighting** : the Monarch grammar was rewritten with broader coverage, including math words, unclosed labels and mid-line strong/emphasis, and is covered by validation tests.
- **PDF export** : success and error toasts, a visible shortcut on the "Save as PDF..." button, and Ctrl+S exports the PDF again.
- **Editor fonts** : bundled fonts are now served correctly in development and production builds.
- **Performance** : project loading is about 800 ms faster, and the system font list is scanned once and shared between font checks and suggestions.
- **Configuration import** : notes and history imports are atomic, and an imported theme never overwrites an existing local theme.
- **Flathub** : brand colors, release notes, a clearer summary/description, keywords and the `IDE` category were added to the AppStream metadata.

### Fixes

- **Ctrl+E** now toggles the compilation console globally, including when the editor does not have focus.
- **Bibliography** : fixed stale `.bib` parsing when the file is edited outside Typst IDE.
- **Autosave** : fixed a race on pending saves, and paste/project writes are now atomic.
- **Compiler** : fixed handling of a poisoned mutex in the compile function.
- **Modals** : close-all now closes every open modal, fixed HTML injection through modal/font settings, fixed history entry and notepad edit validation.
- **Package cache** : Typst packages are trusted only when a `.ok` marker is present, stale or half-extracted directories are re-downloaded, and the default cache moved to `~/.cache/typst-ide`.
- **Database imports** : errors are reported instead of silently dropping rows.
- **Filesystem paths** : commands use the canonical path returned by the sandbox check, and paths are stored only in the Rust backend.
- **AppImage** : release artifacts are hashed, `appimagetool` is pinned to an immutable release, and only the built version's `.deb`/`.rpm` are published.

### For developers

- **Build** : frontend `dist/` is untracked, the frontend build runs once through Tauri's `beforeBuildCommand`, `manage.sh build` honors `--target`, and container builds skip the prebuilt frontend.
- **Release checks** : `manage.sh` and the pre-push hook share the same version consistency rule, releases fail on a tag/version mismatch or a missing `.deb`/`.rpm`, git hooks are installed with `hooks/install.sh`, and `manage.sh check` / `flatpak-bump` verify that the vendored npm sources cover the lockfile so offline Flatpak builds cannot fail on `ENOTCACHED`.
- **Tooling** : `manage.sh test [rust|front]`, scoped `manage.sh clean`, Flatpak `sources/build/run/bump` commands and CI job, shared version helpers, XSS sink tests, Vite/Vitest updates and a clippy-clean workspace.
- **Packaging** : Flatpak cargo/npm sources regenerated against the current lockfiles, and the AppImage AppStream template now matches the Flatpak metadata.
- **Code quality** : dead code removal, shared font cache, atomic writes, canonical sandbox paths, and a cleaned-up license file.

## v1.7.4

### For developers

- **Demo images regenerated** : the walkthrough GIFs and the static screenshots (`images/preview.png`, `images/preview-popup.png`) now reflect the current UI. The demo pipeline runs in a disposable Ubuntu 24.04 container (`demo/run-container.sh`), because Arch does not ship `WebKitWebDriver` (required by `tauri-driver`). The static screenshot scenarios (`preview`, `preview-popup`) are exported by `demo.sh`.
- **Flathub metainfo** : release entry bumped to 1.7.4, both screenshots pinned to an immutable commit.

## v1.7.3

### For developers

- **Flathub packaging fixed** : metainfo release entry bumped to 1.7.3, screenshot URL pinned to a reachable commit (the previous pin pointed at a tag object), and the manifest pinned to the v1.7.3 tag/commit pair. `flatpak-builder-lint` (manifest and repo) passes cleanly.

## v1.7.0

### New in v1.7.0

- **Flatpak-ready sandbox support** : file access now goes through the XDG desktop portals when the app runs sandboxed. Native dialogs (rfd) return document-portal mounts, only user-picked folders are accepted for project creation/opening and template copies (`GRANTED_PATHS`), "reveal in file manager" uses the OpenURI portal (new `portal.rs`, `ashpd` on Linux), and host fonts are loaded from `/run/host/fonts`. Recent-projects entries that lost their portal grant now propose to re-select the folder instead of failing silently.
- **Flatpak packaging** : manifest, AppStream metainfo and desktop file for `io.github.gnoooo.typst-ide` (GNOME 51 runtime, vendored cargo and npm sources), groundwork for the Flathub submission. See `docs/flatpak.md`.

### For developers

- New `portal::is_sandboxed` command, tests for the granted-paths logic, updated UI strings (i18n).

## v1.6.13

### For developers

- **GitHub CI aligned with the local build** : the release workflow now runs the same commands (`manage.sh`, `dist/` publication) with the same pinned tools as the container (Rust 1.98.1, Node 20.20.2, Tauri CLI 2.12.0, cargo-xwin 0.23.1). The Windows job goes through `manage.sh build windows` (Git Bash) instead of an ad-hoc PowerShell packaging, and a `.gitattributes` forces LF line endings so the shell scripts run on Windows runners. Only remaining difference: Windows is compiled natively (MSVC) in CI, with `cargo-xwin` locally.

## v1.6.12

### For developers

- **Simplified artifact tree** : final artifacts are collected per OS by `scripts/publish-artifacts.sh` into `target/dist/{linux,windows}/` (host build) and `target/container/dist/{linux,windows}/` (`--container`), instead of being scattered next to the cargo intermediates. Container caches are grouped under `target/container/cache/`.
- **`manage.sh clean [build|cache|dist|image|all]`** : reclaims the cargo intermediates, container caches and build images (`--dry-run`/`--yes` available); the published `dist/` artifacts are kept by default.

## v1.6.11

### New in v1.6.11

- **Windows builds from Linux** : `./manage.sh build windows` cross-compiles the NSIS installer and the portable executable with MinGW (`WebView2Loader.dll` alongside), detects the missing prerequisites and includes Windows in `build all` automatically when the toolchain is available. In the release container, Windows is cross-compiled to MSVC with `cargo-xwin` (self-contained portable, no host dependency at all). New guide: `docs/windows-build.md`.

## v1.6.10

### New in v1.6.10

- **Linux AppImage is back** : the AppImage is built and published again (`typst-ide-<version>-x86_64.AppImage`), fixed for modern distributions. The runtime now prefers the system `webkit2gtk-4.1` (like the `.deb`/`.rpm`), so the preview follows the editor cursor again on Wayland/Mesa systems, while falling back to the bundled WebKitGTK on hosts without it. It follows the AppImage conventions: host-owned libraries (Wayland, GL, ...) are not bundled, AppStream metadata and a proper `.desktop` are embedded, and update information (`gh-releases-zsync`) plus a `.zsync` are published for AppImageUpdate.

### For developers

- **`manage.sh build`** now builds bundles: `./manage.sh build [appimage|deb|rpm|nsis|all]`, with `--target` and a reproducible `--container` mode (Ubuntu 22.04 via podman/docker, the same base as the CI). The AppImage is post-processed by `scripts/fix-appimage.sh` (see `docs/appimage.md`).
- The release CI builds these bundles with a smoke test before publishing, and the desktop entry uses the correct `StartupWMClass=typst-ide` (also used as the bundle template).

## v1.6.9

### Fixes

- **Split resize no longer gets stuck** : dragging the editor/preview handle stopped working as soon as the cursor crossed the preview iframe, which swallowed `mousemove`/`mouseup` (the drag stayed "pressed" until the pointer reached the toolbar). Iframe hit-testing is now disabled for the duration of the drag and the drag is cancelled when the window loses focus, so the handle follows the cursor everywhere and the preview can be shrunk freely.

## v1.6.8

### New in v1.6.8

- **Dark theme** : a "Dark theme" checkbox in the **Help** menu switches the whole interface (light remains the default). The palette is a soft slate blue rather than pure black; the Monaco editor background and syntax colors are aligned with it, and the preview window follows theme changes live. All UI colors were tokenized (no more hardcoded colors in CSS/JS), notepad included.

## v1.6.7

### New in v1.6.7

- **Preview in a separate window** : the compiled preview can be detached into its own window (checkbox in the **View** menu or toolbar button). The main window then gives all its space to the editor; closing the preview window (X or the "re-embed" button) restores the split layout, detected Rust-side so an abrupt close still restores it. The dedicated window has its own toolbar (zoom, compile, save PDF, re-embed), keeps click-to-source working, and reuses the saved webview zoom.
- **Windows portable executable** : the release CI now publishes, alongside the NSIS installer, the raw standalone `.exe` produced by the same build (no installation required).

### Improvements

- **Preview window chrome unified with the main window** : flat toolbar (no more card-like border/radius), rounded content panel, title `Typst IDE : Preview`.

### For developers

- `Cargo.lock` is now committed for reproducible builds.
- The disk-cache staleness test now uses contents of different lengths, so the (size, mtime) fingerprint always changes on filesystems with coarse mtime resolution (CI, tmpfs, NFS).

## v1.6.6

### New in v1.6.6

- **Configuration export / import** : the whole user configuration can be exported to a single JSON file and re-imported elsewhere (Help menu). The picker modal lets you include or exclude each section such as: Settings (theme, language, auto-compile, console options, editor font, webview zoom), Markers, Notes, History and local Templates ; and greys out the ones with nothing to share. Import is incremental and never destructive: notes and history merge without duplicates, existing template files are skipped, and unknown settings are ignored (forward-compatible format).

## v1.6.5

### Improvements

- **Much faster release builds** : the release profile used fat LTO (`lto = true`, `codegen-units = 1`), which deferred all cross-crate optimization to a single-threaded link phase. It now uses **thin LTO** (parallel) with the default codegen units, **`panic = "abort"`**, and the **`lld` linker** on Linux (via `.cargo/config.toml` and the `PKGBUILD`, with `lld` as a new makedependency). Measured cold release build: **~10 min → ~3 min 45 s** on a 8-core/16-thread machine with performance power mode (the slowest phase being mono-threaded, the gain is proportionally even larger on low-core machines).
- **Lighter font stack** : `font-kit` was replaced by `fontdb` (already in the dependency graph via `typst-kit`) for the `font_exists`/`suggest_font` commands, about **12 crates removed** (including two C libraries (`freetype`, `fontconfig`) that had to be compiled). `suggest_font` also no longer loads every font file to read family names, making font suggestions faster.

### For developers

- **Tradeoff to be aware of**: the release binary grew from ~47 MB to ~53 MB (+13%, still stripped) in exchange for the build speed.
- **Release profile now**: `opt-level = "z"`, `lto = "thin"`, `strip = true`, `panic = "abort"`.

## v1.6.4

### Fixes

- **Jump from the preview works again** : clicking a page in the preview jumps to the corresponding source line, the `allow-scripts` WebView setting was restored after it had silently disabled the click handler.


## v1.6.3

### New in v1.6.3
- **Renamed to "markers"** : the comment/keytag feature is now called **markers** everywhere (menus, marker book, manager, EN/FR translations).
- **Keyboard shortcuts** : `Ctrl + Shift + M` inserts a marker at the cursor, `Ctrl + Alt + M` opens the marker book. Both are reliable on French/ISO layouts where WebKitGTK swallows AltGr combinations (global capture with a keypress fallback and a double-fire guard).
- **Wider dropdown menus** : navbar dropdowns are large enough for label + shortcut key-caps (e.g. `ctrl alt M`) and their rows no longer wrap.

### Fixes

- **Decoration lifecycle** : marker highlights (and their stylesheet) are purged when the editor model is replaced or the editor is disposed, so no stale highlight survives a file switch.

### Internals

- **Refactor for testability** : pure modules extracted (`styles`, marker-book row builder, manager validation) and covered by new jsdom DOM tests (75 tests in total).

## v1.6.2

### New in v1.6.2

- **Context-aware marker detection** : markers are now found through the Monaco tokenizer, so `//` inside a string literal, an URL or raw code is never mistaken for a comment (no more false positives). Multi-line block comments (`/* … */`) are supported too, and the Monarch tokenizer now colors them correctly in the editor.
- **Visual markers** : the marker line is highlighted in the marker color with the tag in **bold**; a colored **dot** appears in the editor gutter (centered, never overflowing the row) and a **stripe** in the scrollbar; hovering the line shows the keyword and the marker message.

## v1.6.0

### New in v1.6.0

- **Markers (keytags)** : a modular comment-marker system. Write `// TODO: message` (or `/* FIXME: … */`) and Typst IDE recognizes it:
  - Five markers ship by default (`TODO`, `NOTE`, `COMMENT`, `FIXME`, `WARNING`), each with its own highlight color, fully customizable (keyword, label, color, enable/disable, reset to defaults).
  - Matching lines are highlighted, and the **marker book** (toolbar button or **Edit** menu) lists every marker of the current document: search, filter by marker, click to jump to the line.
  - **Add a marker** inserts `// KEYTAG: ` at the cursor (with a picker when several markers are enabled).
  - Marker lines also get a **glyph-margin dot** and a **scrollbar stripe**.

## v1.5.2

### Fixes

- **Images and imported files updated outside Typst IDE** : a file (image, module…) rewritten on disk by an external script or editor is detected and re-read, the persistent Typst world no longer serves stale cached bytes (size + modification-time check on every cache access). The preview also refreshes when the window regains focus, without requiring a keystroke.

## v1.5.1

### New in v1.5.1

- **PDF export** : the `.pdf` extension is appended automatically when the user only types a file name (and is not duplicated if already present).

### Improvements

- **Security/audit pass** : modal, history, notepad and bibliography windows are built with `textContent` instead of `innerHTML` (XSS hardening), a symlink-escape guard was added to file operations, and dead preview-worker code was removed.

### For developers

- **Tests + CI** : Rust unit/integration tests (via `tauri::test` mock apps), frontend unit tests (vitest), a PR CI workflow (build + tests) with clippy and `npm audit`, proper error handling replacing the database `.expect(...)` calls, and leftover debug `eprintln!` removed.

## v1.5.0

### New in v1.5.0

- **Tutorial (EN/FR)** : a 13-page interactive tutorial opens on first launch (welcome, projects, formatting, structures, images, preview, console, PDF export, notepad, files, bibliography, templates, keyboard shortcuts). Key UI elements are highlighted on screen while they are explained.
- **Enhanced Typst syntax highlighting** : the Monaco tokenizer was rewritten with a dedicated rule set for all Typst constructs (headings, math, code, comments, strings, markup…), giving a much richer highlight in the editor.
- **File manager polish** : the image preview thumbnail is now shown on the file name only, instead of the entire row.

### Improvements

- **Edits stay fluid while the document compiles** : preview DOM updates are now chunked (the SVG pages are written one batch at a time, yielding to the event loop in between), the compile-to-compile throttle gap adapts to the document size (100–400 ms), `invalidate_file_cache` no longer runs on the main thread, and the shared preview-world mutex is released before the SVG rendering phase. Typing during a recompilation is no longer blocked by the preview re-render.

### Internals

- **Bibliography without database** : the bibliography no longer lives in SQLite; entries are now read and written directly from/to the `.bib` files of the project. The bibliography database module was removed.

## v1.4.3

### New in v1.4.3

- **Rectangle dialog redesigned** : border and radius are now two independent settings (`border` + color picker, `radius` + unit selector), with more sensible defaults (no border by default, fill color set to black). The `%` unit no longer appears where it makes no sense.

### Fixes

- **Tailwind CSS finally works** : the app was compiled with the old Tailwind v3 directives; it now uses the v4 syntax (`@import "tailwindcss"`) with the daisyUI plugin, and the utility classes actually get generated. The inject-tailwind script keeps the `public/css/output.css` link working in the built app.

## v1.4.2

### New in v1.4.2

- **Insert an image with a caption (`#figure`)** : the structures dropdown (`#` menu) now includes a "figure" entry. Pick an image through a native, image-only file dialog (or type its path directly), get a live preview when your image is chosen, add a caption, and it inserts `#figure(image("images/..."), caption: [...])` at the cursor. The chosen image is copied into the project's `images/` folder (duplicate names are automatically deduplicated) and the inserted path always matches that location.
- **`manage.sh bump` with version keywords** : `./manage.sh bump major|minor|patch|premajor|preminor|prepatch|prerelease` now auto-increments the current version instead of requiring an explicit version string. Existing features (consistency check, `--dry-run`) still apply.

### Fixes

- The figure insert dialog no longer shows "not implemented".

## v1.4.1

### Fixes

- Tooltips of the structures (`#`) dropdown buttons now display correctly.

## v1.4.0

### New in v1.4.0

- **Templates** : browse, create, edit, rename and delete templates stored in a dedicated templates directory. Templates can gather a document set and, when applied to a project, they can import the associated `images/` and fonts folders. The library is searchable and the whole flow is available from the main menus.

### Already available

- Typst compilation with live preview (HTML, inline SVGs)
- PDF export
- Bibliography management (SQLite-backed sources and entries)
- Notepad with global and per-project notes, plus search
- Zoom for editor and preview
- Image paste into documents
- Insert table, grid, rectangle and figure (image with caption)
- Translated shortcuts (EN/FR)
- Packages for Debian/Ubuntu (`.deb`), Fedora/Red Hat (`.rpm`), Arch Linux (PKGBUILD) and Windows (NSIS installer)

## v1.3.0

Typst IDE is a modern, local-first Typst editor built with Tauri 2 and Rust, a fast and lightweight replacement for the old Electron-based Typst Studio. Write documents with live preview, everything stays on your machine.

### New in v1.3.0

- **File manager upgraded** : dynamic file tree, right-click actions (create, delete, rename, move, import), drag & drop, and file-type icons. The code is now split into small modules (`tree`, `operations`, `context-menu`, `drag-drop`, `state`, etc.) for easier maintenance.
- **External change detection** : if the currently open file is modified outside the IDE (VS Code, another editor, etc.), two buttons let you overwrite the external changes or reload the file from disk. Detection is done with a FNV-1a 64 hash, shared between Rust and the frontend.
- **Toolbar tooltips** : every toolbar button now has a tooltip (translated in English and French).
- **Improved compilation console** : new "show on error" option, plus a list of error messages you can choose to ignore (by expression) so recurring warnings stop auto-opening the console.
- **Uniformized i18n** : English and French translation data reorganized and deduplicated (FR first, EN aligned).

### For developers

- **Rust refactor** : the 900-line `main.rs` was split into dedicated `commands/` modules: `fs`, `db`, `preview`, `export`, `misc`, `bibliography`.
- **`manage.sh`** : new dev script for version info, version bump, checks (versions consistency, rustfmt, `cargo check`), tests, build and dev runs.
- **Git hooks** : `pre-commit` and `pre-push` hooks check version consistency and formatting before committing/pushing.

### Already available

- Typst compilation with live preview (HTML, inline SVGs)
- PDF export
- Bibliography management (SQLite-backed sources and entries)
- Notepad with global and per-project notes, plus search
- Zoom for editor and preview
- Image paste into documents
- Insert table, grid and rectangle
- Translated shortcuts (EN/FR)
- Packages for Debian/Ubuntu (`.deb`), Fedora/Red Hat (`.rpm`), Arch Linux (PKGBUILD) and Windows (NSIS installer)
