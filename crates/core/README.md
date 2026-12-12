# crates/core (logic library)

This crate contains all the application's business logic. It's a pure Rust library with **no Tauri dependency**, it can be used standalone, tested independently, and is consumed by [`crates/app`](../app) (desktop).

## Role

- Wraps the `typst` compiler and exposes high-level compilation functions
- Provides the SQLite notes database layer
- Exposes file system utilities
- Defines shared types serialized across the Tauri IPC boundary (e.g. `DiagnosticInfo`)

## Module Overview

```
crates/core/src/
├── lib.rs              # Re-exports all modules
├── compiler/
│   ├── compile.rs      # Typst compilation: preview layout and pages, cursor jump, click, PDF, diagnostics
│   └── mod.rs          # Public re-exports
├── database/
│   ├── notes_db.rs     # SQLite notes CRUD + schema initialization
│   └── mod.rs          
├── features/           # features logic WIP
│   └── mod.rs          
│   
└── fs/
    ├── files.rs        # Low-level file system utilities
    └── mod.rs          # Public re-exports
```

## `compiler` (Typst compilation)

### Public API

| Function | Signature | Description |
|---|---|---|
| `compile_to_preview_html` | `(root, content, cursor, prerender: &[usize]) -> Result<PreviewResult, Vec<DiagnosticInfo>>` | Compiles the source in the persistent preview world and returns the **layout only**: page hashes, page sizes, the jump position of the cursor and timings. The `prerender` pages (the ones the caller shows) and the cursor page are rendered right away. |
| `preview_pages` | `(&[(index, hash)]) -> Vec<RenderedPage>` | SVG of the requested pages of the last compiled document, rendered in parallel when not cached. A page is only returned while the last document still has that hash at that index. |
| `preview_jump` | `(line, column) -> Option<JumpPos>` | Preview position of an editor cursor (Monaco 1-based line, UTF-16 column) in the last compiled document, without compiling. |
| `resolve_click` | `(root, content, page, x, y) -> Option<ClickResult>` | Source position of a click in the preview (reuses the last document when the source matches). |
| `set_preview_image_base` / `preview_image` | `(&str)` / `(hash) -> Option<PreviewImage>` | Once a URL base is set, rendered pages reference their raster images as `{base}{hash}` instead of base64 data URLs; `preview_image` returns an image by hash so the app can serve it. |
| `invalidate_preview_file_cache` | `(Option<&str>)` | Drops one file (or all files) from the preview world's file cache. |
| `warm_up` | `()` | Compiles an empty document to warm fonts, the standard library and comemo (called once at startup, off the UI thread). |
| `catch_panic` / `reset_preview_state` | | Runs a closure turning a Typst panic into an error and resets every preview cache, so the next compile starts clean. |
| `compile_to_pdf` | `(root, content, &PdfExport) -> Result<Vec<u8>, PdfExportError>` | Compiles source to raw PDF bytes, with the PDF standards and pages of `PdfExport` (the default: every page, plain PDF). |
| `create_default_world` / `create_world_with_root` | `(&str)` / `(&str, &str) -> ProjectWorld` | World with the current dir or a custom path as root. |

### Preview pipeline

- **Persistent world** : one `ProjectWorld` per project root is kept between compiles; only the main source is swapped (`Source::replace`, incremental reparse). Imported files are parsed once and checked against the disk once per compile.
- **Memoization** : comemo keeps the results of the last 2 compiles (`COMEMO_MAX_AGE`), evicted after failed compiles too. Each edit of a 300-page document adds ~180 MB of memoized results, so keeping 30 compiles grew the process past 5 GB.
- **Lazy pages** : a compile hashes every page (`typst_utils::hash128`, in parallel) and returns the layout; SVGs are rendered on demand by `preview_pages` and cached by page hash, so an unchanged page is never rendered twice and an off-screen page is never rendered at all.
- **Cursor jump** : the glyph under the cursor is matched by span *and* offset inside the span, which puts the jump on the visual line of the cursor (`typst_ide::jump_from_cursor` stops at the first glyph of the text node, lines above). When the cursor is on something that renders nothing (space, empty line, markup, label, math identifier), its ancestors and the nearest leaves are tried, in one pass over the pages. A node rendered several times (a heading in the outline and in running headers) resolves to the occurrence next to the surrounding text.

### Benchmark

`examples/bench_preview.rs` measures the pipeline on a project folder containing a `main.typ` (first preview, typing at the start/middle/end, a syntax error, reopening, scrolling, click, PDF export, peak memory). `examples/gen_bench_doc.py` generates a large test project (25 chapters x 10 sections is ~313 A4 pages; needs ImageMagick).

```bash
python3 crates/core/examples/gen_bench_doc.py /tmp/bench 25 10
cargo run --release -p core --example bench_preview -- /tmp/bench 5
```

### `DiagnosticInfo`

Serializable struct sent to the frontend to power Monaco's `setModelMarkers` API (squiggly underlines):

```rust
pub struct DiagnosticInfo {
    pub severity:   String,       // "error" | "warning"
    pub message:    String,
    pub hints:      Vec<String>,
    pub line:       Option<u32>,  // 1-based
    pub column:     Option<u32>,  // 1-based
    pub end_line:   Option<u32>,
    pub end_column: Option<u32>,
}
```

Positions are resolved from Typst's internal `Span` system via `world.source(id)` + `source.range(span)`.

## Notes (SQLite)

Schema managed by `init_db()` (creates the table if it doesn't exist):

```sql
CREATE TABLE IF NOT EXISTS notes (
    id         TEXT PRIMARY KEY,  -- UUID v4
    title      TEXT NOT NULL,
    content    TEXT NOT NULL,
    scope      TEXT NOT NULL,     -- "global" | "project"
    project_id TEXT,              -- SHA-256 hash of the project path
    created_at TEXT NOT NULL,     -- RFC 3339
    updated_at TEXT NOT NULL
);
```

| Function | Description |
|---|---|
| `init_db(path)` | Opens (or creates) the SQLite file and runs migrations |
| `project_id_from_path(path)` | Returns a stable SHA-256 hex identifier for a project path |
| `add_note(...)` | Inserts a note with a fresh UUID and current timestamp |
| `get_all_notes(conn)` | Returns all notes |
| `get_global_notes(conn)` | Returns notes with no `project_id` |
| `get_project_notes(conn, id)` | Returns notes for a given project ID |
| `delete_note(conn, id)` | Deletes a note by ID |
| `update_note(...)` | Updates title, content, scope, project_id and `updated_at` |

## `fs` (filesystem utilities)

Thin wrappers over `std::fs` for reading, writing, creating, deleting, checking existence, and copying files. Used internally; not exposed over Tauri IPC (the app layer handles its own I/O directly).

## Other dependencies

| Crate | Purpose |
|---|---|
| `typst` | Compiler core |
| `typst-ide-world` | `ProjectWorld`, the Typst `World` ([`crates/world`](../world)) |
| `typst-pdf` | PDF rendering |
| `typst-svg` | SVG rendering (used for preview) |
| `rayon` | Parallel page hashing and SVG rendering |
| `base64` | Decoding the images extracted from rendered pages |
| `rusqlite` (bundled) | Embedded SQLite |
| `uuid` | Note ID generation |
| `chrono` | RFC 3339 timestamps |
| `sha2` | Project path = stable ID |
| `serde` | Serialization of `DiagnosticInfo`, `Note`, `ProjectInfo` |
