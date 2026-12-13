# typst-ide-world

<p align="center">
  <img alt="Typst 0.15" src="https://img.shields.io/badge/typst-0.15-239dad?style=flat-square">
  <img alt="Rust 1.92+" src="https://img.shields.io/badge/rust-1.92%2B-orange?style=flat-square">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-22c55e?style=flat-square"></a>
</p>

A Typst [`World`](https://docs.rs/typst/0.15/typst/trait.World.html) for
editors and other programs that compile a project again at every change. It
is the World of [Typst IDE](https://github.com/gnoooo/typst-ide), where it
compiles the preview at every keystroke.

| You want to | Look at |
|---|---|
| Compile a folder to PDF | [Quick start](#quick-start), [`examples/compile.rs`](examples/compile.rs) |
| Compile at every keystroke in an editor | [In an editor](#in-an-editor) |
| Choose the fonts, the package folders, `sys.inputs` or the date | [Options](#options) |
| Show package downloads | [Packages](#packages) |
| Complete paths and packages with `typst-ide` | [Completion](#completion), [`examples/complete.rs`](examples/complete.rs) |

## What it does

One `ProjectWorld` is made per project folder and kept between compilations,
so that comemo reuses the work of the previous one: a second compilation of
an unchanged document takes microseconds.

- **Unsaved content**: the main file (`set_main`) and another file open in
  the editor (`set_overlay`) are served from memory, not from the disk.
- **Project files**: read from disk once, cached, and checked against the
  disk (size, date and a content sample) once per compilation. A file no
  compilation asked for in the last 30 ones leaves the cache. Paths and
  symlinks cannot lead out of the project.
- **Packages**: looked up in Typst's data folder (`@local` and others), then
  in its cache, both shared with the Typst CLI. `@preview` packages are
  downloaded from Typst Universe into the cache, with progress events, size
  limits and an atomic install. A failed download is answered from memory
  for a minute instead of asking the network at every keystroke.
- **Network**: a time limit for each step (15 s to connect, 30 s for the
  answer, 5 min for the archive), the certificates of the system, and the
  usual proxy variables (`HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`).
- **Fonts**: the embedded and system fonts, searched once per process, chosen
  folders, and the font files of the project folder, which come first.
- **Completion**: as a `typst_ide::IdeWorld`, it lists the project files for
  paths (`image("`, `#include "`...) and the packages for imports.
- **Date**: `datetime.today()` is the local date of the compilation, or a
  fixed one.

## Quick start

```toml
[dependencies]
typst-ide-world = { git = "https://github.com/gnoooo/typst-ide-world" }
typst = "0.15"
typst-layout = "0.15"
typst-pdf = "0.15"
```

```rust
use typst_ide_world::ProjectWorld;
use typst_layout::PagedDocument;

let root = "/path/to/project";
let main = std::fs::read_to_string(format!("{root}/main.typ"))?;

let mut world = ProjectWorld::new(root, "");
world.set_main("main.typ", &main)?;

let document = typst::compile::<PagedDocument>(&world)
    .output
    .map_err(|errors| format!("{errors:?}"))?;
let pdf = typst_pdf::pdf(&document, &Default::default())
    .map_err(|errors| format!("{errors:?}"))?;
std::fs::write(format!("{root}/main.pdf"), pdf)?;
```

The example does the same with diagnostics and download messages:

```bash
cargo run --example compile -- /path/to/project
```

## In an editor

Keep the world, and give it the editor content at every change:

```rust
// At every keystroke:
world.set_main("main.typ", &main_content)?;
world.set_overlay(Some(("chapters/intro.typ", &intro_content)))?;
let result = typst::compile::<PagedDocument>(&world);
world.evict_unused_files();

// A file changed on disk outside the editor (from a file watcher):
world.reset_file(std::path::Path::new("/path/to/project/image.png"));
```

- `set_main` and `reset_source` start a new compilation on their own. Call
  `begin_compile` before compiling again without changing the sources.
- `evict_unused_files` is for compilations of the document, not for
  completion or tooltips, which also read the sources.
- Paths are relative to the project folder. `project_file_id` and
  `project_path_of` convert them to and from Typst's `FileId`.

## Options

`ProjectWorld::new` uses the defaults. `ProjectWorld::builder` chooses:

```rust
use typst_ide_world::ProjectWorld;

let world = ProjectWorld::builder("/path/to/project")
    .system_fonts(false)              // only the fonts below
    .font_dir("/path/to/fonts")       // like --font-path
    .project_fonts(true)              // the font files of the project
    .input("version", "1.2")          // sys.inputs, like --input
    .creation_timestamp(1_700_000_000) // a fixed date, like --creation-timestamp
    .offline(true)                    // only the packages already on disk
    .build();
```

| Option | Default |
|---|---|
| `system_fonts`, `embedded_fonts` | both used |
| `font_dir` | none |
| `project_fonts` | no (or `load_project_fonts` later) |
| `package_cache_dir`, `package_data_dir` | Typst's own folders, shared with the CLI |
| `registry` | `https://packages.typst.org` |
| `offline` | no |
| `input` | empty `sys.inputs` |
| `creation_timestamp` | the local time of each compilation |
| `on_download` | the process-wide observer |

The embedded fonts come from the `embedded-fonts` feature, on by default.
Without it, the binary is smaller and only the system fonts and chosen
folders are used:

```toml
typst-ide-world = { git = "...", default-features = false }
```

## Packages

A first download blocks the compilation that needs the package. An interface
shows it with the download events:

```rust
use typst_ide_world::{DownloadEvent, ProjectWorld};

// For every world of the process (only the first call counts):
typst_ide_world::set_download_observer(|event| eprintln!("{event:?}"));

// Or for one world:
let world = ProjectWorld::builder(root)
    .on_download(|event| match event {
        DownloadEvent::Started { package } => eprintln!("downloading {package}"),
        DownloadEvent::Progress { received, total, .. } => eprintln!("{received}/{total:?}"),
        DownloadEvent::Finished { package, ok } => eprintln!("{package}: {ok}"),
    })
    .build();
```

The observer runs on the compiling thread and must be quick. `http_agent` is
the HTTP client of the crate, with its time limits and certificates, for a
program that wants the same behaviour for its own requests.

## Completion

`ProjectWorld` implements `typst_ide::IdeWorld`, so `typst_ide::autocomplete`
proposes the project files and the packages. The packages on disk are always
there. For the ones of Typst Universe, call once:

```rust
typst_ide_world::universe::enable_completion(cache_dir.join("package-index.json"));
```

It reads the copy of the index in that file in the background, without the
network. The index is downloaded, in the background too, the first time an
import is completed while the copy is missing or more than a day old, at
most every 5 minutes. `universe::set_packages` gives a list of your own
instead, and `universe::load_index` gives the whole index (descriptions,
authors, versions) for a package browser.

typst-ide gives every candidate: an editor keeps the ones that match what is
typed. Try it:

```bash
cargo run --example complete -- /path/to/project '#import "@preview/ce|"'
cargo run --example complete -- /path/to/project '#image("|")'
```

## Limits

- **Typst version**: the crate follows Typst exactly (0.15). Each Typst
  version needs a new version of the crate.
- **Process-wide state**: the font search, the failed downloads, the
  download lock, the Universe list and the default observer are shared by
  every world of the process. That is what makes a second world cheap.
- **A stalled download** holds the compilation that needs it for up to
  5 minutes.

## Tests

```bash
cargo test
```

The tests use temporary folders for the project and the package folders, and
a local server for downloads. They never touch the network or the real Typst
caches.

## License

MIT, see [LICENSE](LICENSE).

The crate started from tfachmann's
[typst-as-library](https://github.com/tfachmann/typst-as-library) example,
whose Apache-2.0 licence is kept in [LICENSE-APACHE](LICENSE-APACHE) for the
parts that come from it.
