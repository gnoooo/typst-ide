# crates/world (the Typst World)

`typst-ide-world` implements Typst's `World` for Typst IDE: it is what the
compiler asks for every source file, image, font and package. It has no
Tauri dependency and is used through [`crates/core`](../core).

## Role

One `ProjectWorld` is created per project folder and kept between
compilations, so that comemo reuses the work of the previous keystroke.

- **Editor content**: the main file (`set_main`) and the other file shown in
  the editor (`set_overlay`) are served from their unsaved content.
- **Project files**: read from disk once, cached, and checked against the
  disk (size, date and content sample) once per compilation
  (`begin_compile`). A file no compilation asked for in the last 30 ones
  leaves the cache. Paths and symlinks cannot lead out of the project.
- **Packages**: looked up in Typst's data directory (`@local` and others),
  then in its cache, both shared with the Typst CLI. `@preview` packages are
  downloaded from Typst Universe into the cache, size-capped and unpacked
  atomically. `set_download_observer` reports each download. A failed
  download is given again for a minute without asking the network.
- **Network**: `http_agent` is the HTTP client of the app, with a time limit
  for each step (connection, answer, body) and the certificates of the
  system.
- **Completion**: as `typst_ide::IdeWorld`, it lists the project files for
  paths, and for imports the packages of Typst Universe (given with
  `set_universe_packages`, asked for with `set_universe_request`) and the
  ones on disk.
- **Fonts**: embedded and system fonts, scanned once per process, plus the
  font files of the project folder (`load_project_fonts`), which come first.
- **Date**: `datetime.today()` is the local date of the compilation.

## Usage

```rust
use typst_ide_world::ProjectWorld;

let mut world = ProjectWorld::new("/path/to/project", "");
world.load_project_fonts();

// At every keystroke:
world.set_main("main.typ", &main_content)?;
world.set_overlay(Some(("chapters/intro.typ", &intro_content)))?;
let document = typst::compile::<typst::layout::PagedDocument>(&world);

// After a file changed on disk outside the editor:
world.reset_file(std::path::Path::new("/path/to/project/image.png"));
```

`set_main` and `reset_source` start a new compilation on their own. Call
`begin_compile` before compiling again without changing the sources.

## Tests

```bash
cargo test -p typst-ide-world
```

The tests use temporary folders for the project and the package directories,
and never touch the network or the real Typst caches.

## Origin

This crate started from tfachmann's
[typst-as-library](https://github.com/tfachmann/typst-as-library) example,
under the Apache-2.0 licence kept in [`LICENSE`](LICENSE).
