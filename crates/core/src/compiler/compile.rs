use std::collections::HashMap;
use std::env;
#[cfg(test)]
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use rayon::prelude::*;
use serde::Serialize;
use std::num::NonZeroUsize;
use typst::diag::{Severity, SourceDiagnostic};

use typst::World;
use typst::introspection::PagedPosition;
use typst::layout::{Frame, FrameItem, Point};
use typst::syntax::{FileId, LinkedNode, Side, Span, SyntaxKind};
use typst_ide::{Jump, jump_from_click};
use typst_ide_world::{ProjectWorld, project_file_id, project_path_of};
use typst_layout::PagedDocument;
use typst_pdf::PdfOptions;

/// Returns the current working directory as a String, falling back to "."
pub(super) fn current_dir() -> String {
    env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .to_string_lossy()
        .to_string()
}

/// Number of preview compiles a comemo cache entry survives without being hit.
///
/// Measured on a 313-page single-file document (examples/bench_preview.rs):
/// every edit adds ~180 MB of memoized results, so 30 grew the process past
/// 5.7 GB after 27 edits, while 2 stays around 1.2 GB with the same ~230 ms
/// per keystroke (0 recompiles everything: 1.5 s). 2 rather than 1 leaves room
/// for one unrelated compile (click-to-source, export) between two keystrokes.
const COMEMO_MAX_AGE: usize = 2;

// ## Editor sources ############################################################

/// Main file used when the caller does not name one (no project open, tests).
pub const DEFAULT_MAIN_PATH: &str = "main.typ";

/// The editor content a compile is made from: the main file and, when the
/// editor shows another project file (an `#include`d chapter…), that file
/// with its unsaved content. Every other file is read from the disk.
///
/// A plain `&str` (or `&String`) converts into the main source alone, at
/// [`DEFAULT_MAIN_PATH`].
#[derive(Clone, Copy, Debug)]
pub struct Sources<'a> {
    /// Project-relative path of the main file, [`DEFAULT_MAIN_PATH`] if `None`.
    pub main_path: Option<&'a str>,
    /// Content of the main file.
    pub main: &'a str,
    /// `(project-relative path, content)` of the file shown in the editor
    /// when it is not the main file. Editor cursors refer to this file.
    pub active: Option<(&'a str, &'a str)>,
}

impl<'a> Sources<'a> {
    /// The main source alone, at [`DEFAULT_MAIN_PATH`].
    pub fn main_only(main: &'a str) -> Self {
        Self {
            main_path: None,
            main,
            active: None,
        }
    }

    fn main_path(&self) -> &'a str {
        self.main_path.unwrap_or(DEFAULT_MAIN_PATH)
    }

    /// Project-relative path of the file editor cursors refer to.
    pub(super) fn cursor_path(&self) -> &'a str {
        self.active
            .map_or_else(|| self.main_path(), |(path, _)| path)
    }

    /// Hash of everything the compile depends on besides the disk.
    fn hash(&self) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        self.main_path().hash(&mut hasher);
        self.main.hash(&mut hasher);
        self.active.hash(&mut hasher);
        hasher.finish()
    }
}

impl<'a> From<&'a str> for Sources<'a> {
    fn from(main: &'a str) -> Self {
        Self::main_only(main)
    }
}

impl<'a> From<&'a String> for Sources<'a> {
    fn from(main: &'a String) -> Self {
        Self::main_only(main)
    }
}

/// Loads `sources` into the persistent preview world, creating the world when
/// there is none yet or when the project root changed.
pub(super) fn load_sources(
    slot: &mut Option<(ProjectWorld, String)>,
    root: String,
    sources: Sources,
) -> Result<(), String> {
    // Same project root: only the sources are updated, the file cache stays
    // warm. First compile or root changed: a fresh world.
    if slot
        .as_ref()
        .is_none_or(|(_, cached_root)| *cached_root != root)
    {
        let mut world = create_world_with_root(&root, "");
        world.load_project_fonts();
        *slot = Some((world, root));
    }
    let (world, _) = slot.as_mut().expect("world was just created");
    world
        .set_main(sources.main_path(), sources.main)
        .map_err(|e| e.to_string())?;
    world.set_overlay(sources.active).map_err(|e| e.to_string())
}

/// Error diagnostic without a source position.
fn plain_diagnostic(message: String) -> DiagnosticInfo {
    DiagnosticInfo {
        severity: "error".into(),
        message,
        hints: vec![],
        path: None,
        line: None,
        column: None,
        end_line: None,
        end_column: None,
    }
}

/// Path shown for a file: project-relative for project files,
/// `@namespace/name:version/path` for package files.
fn display_path(id: FileId) -> String {
    project_path_of(id).unwrap_or_else(|| match id.root() {
        typst::syntax::VirtualRoot::Package(spec) => {
            format!("{spec}{}", id.vpath().get_with_slash())
        }
        typst::syntax::VirtualRoot::Project => id.vpath().get_without_slash().to_owned(),
    })
}

// ## Persistent world cache ####################################################
//
// Keeps the ProjectWorld alive between preview compilations.
// The world stores a HashMap of already-read files (imports, images, packages),
// so reusing it avoids redundant disk reads on every keystroke.
// When the project root changes the world is recreated from scratch.

static PREVIEW_WORLD: OnceLock<Mutex<Option<(ProjectWorld, String)>>> = OnceLock::new();

pub(super) fn preview_world_cache() -> &'static Mutex<Option<(ProjectWorld, String)>> {
    PREVIEW_WORLD.get_or_init(|| Mutex::new(None))
}

// ## SVG page cache ############################################################
//
// Maps a 128-bit hash of each compiled Page to its rendered SVG string.
// On large documents with many static pages (title page, bibliography…),
// only pages that actually changed since the last compile are re-rendered.

/// A rendered page: its SVG and the images it references (see below).
struct CachedSvg {
    svg: String,
    images: Vec<u128>,
}

static SVG_CACHE: OnceLock<Mutex<HashMap<u128, CachedSvg>>> = OnceLock::new();

fn svg_cache() -> &'static Mutex<HashMap<u128, CachedSvg>> {
    SVG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

// ## Preview images ############################################################
//
// typst-svg embeds every raster image as a base64 `data:` URL, in every page
// that shows it and on every render. Once the app has set an image URL base
// (`set_preview_image_base`), rendered pages reference each image by the hash
// of its content instead (`{base}{hash}`) and the image is served once by the
// app (`preview_image`): pages are a few KB instead of hundreds, an image used
// on several pages is transferred and decoded once, and the webview caches it.
// Without a base (tests, benchmarks) pages keep their data URLs.

static IMAGE_BASE: OnceLock<String> = OnceLock::new();

/// An image extracted from the rendered pages.
#[derive(Clone)]
pub struct PreviewImage {
    pub mime: String,
    pub data: Arc<Vec<u8>>,
}

static IMAGE_CACHE: OnceLock<Mutex<HashMap<u128, PreviewImage>>> = OnceLock::new();

fn image_cache() -> &'static Mutex<HashMap<u128, PreviewImage>> {
    IMAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Sets the URL prefix rendered pages use to reference their images, e.g.
/// `typst-img://localhost/`. Only the first call has an effect.
pub fn set_preview_image_base(base: &str) {
    let _ = IMAGE_BASE.set(base.to_owned());
}

/// Returns the image of a rendered preview page by its hex hash.
pub fn preview_image(hash: &str) -> Option<PreviewImage> {
    let hash = u128::from_str_radix(hash, 16).ok()?;
    image_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&hash)
        .cloned()
}

/// Replaces the base64 images of a rendered page by `{base}{hash}` URLs and
/// stores them in the image cache. Returns the page and its image hashes.
fn extract_images(svg: String, base: &str) -> (String, Vec<u128>) {
    use base64::Engine;
    const START: &str = "xlink:href=\"data:";
    if !svg.contains(START) {
        return (svg, Vec::new());
    }
    let mut out = String::with_capacity(svg.len() / 4);
    let mut images = Vec::new();
    let mut rest = svg.as_str();
    while let Some(at) = rest.find(START) {
        let url_start = at + START.len() - "data:".len();
        let Some(len) = rest[url_start..].find('"') else {
            break;
        };
        let url = &rest[url_start..url_start + len];
        let parsed = url
            .strip_prefix("data:")
            .and_then(|u| u.split_once(";base64,"));
        let Some((mime, data)) = parsed else {
            // Not a base64 image: keep it as is.
            out.push_str(&rest[..url_start + len]);
            rest = &rest[url_start + len..];
            continue;
        };
        let hash = typst_utils::hash128(data);
        let stored = {
            let mut cache = image_cache().lock().unwrap_or_else(|p| p.into_inner());
            match cache.entry(hash) {
                std::collections::hash_map::Entry::Occupied(_) => true,
                std::collections::hash_map::Entry::Vacant(slot) => {
                    match base64::engine::general_purpose::STANDARD.decode(data) {
                        Ok(bytes) => {
                            slot.insert(PreviewImage {
                                mime: mime.to_owned(),
                                data: Arc::new(bytes),
                            });
                            true
                        }
                        Err(_) => false,
                    }
                }
            }
        };
        if !stored {
            // Invalid base64: keep the data URL as is.
            out.push_str(&rest[..url_start + len]);
            rest = &rest[url_start + len..];
            continue;
        }
        images.push(hash);
        out.push_str(&rest[..url_start]);
        out.push_str(base);
        out.push_str(&format!("{hash:032x}"));
        rest = &rest[url_start + len..];
    }
    out.push_str(rest);
    (out, images)
}

// ## Last-compiled document cache #############################################
//
// The last successfully compiled PagedDocument of the preview worker, with the
// hash of its source and the hash of each of its pages. Click-to-source reuses
// it instead of recompiling, and `preview_pages` renders the pages a preview
// asks for from it (lazily, only the pages it shows). Stored behind Arcs so
// callers never hold the world lock nor this lock while rendering.

#[derive(Clone)]
pub(super) struct LastDocument {
    source_hash: u64,
    /// Project-relative path of `source`.
    pub(super) source_path: String,
    /// Source editor cursors referred to when the document was compiled: the
    /// active file, or the main file (cheap to clone).
    source: typst::syntax::Source,
    pub(super) document: Arc<PagedDocument>,
    page_hashes: Arc<Vec<u128>>,
}

static LAST_DOCUMENT: OnceLock<Mutex<Option<LastDocument>>> = OnceLock::new();

pub(super) fn last_document() -> &'static Mutex<Option<LastDocument>> {
    LAST_DOCUMENT.get_or_init(|| Mutex::new(None))
}

/// Drops every process-wide preview cache (world, SVGs, last document). Used after a Typst panic: the state left behind by a compile
/// that unwound halfway is not trusted, the next compile starts from scratch.
pub fn reset_preview_state() {
    *preview_world_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    svg_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
    image_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
    *last_document().lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// Runs `f`, turning a panic (Typst does panic on some inputs) into an error
/// carrying the panic message. The preview state is reset on panic (see
/// [`reset_preview_state`]). Requires `panic = "unwind"` (release profile).
pub fn catch_panic<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|payload| {
        reset_preview_state();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_owned());
        tracing::error!(%message, "typst panicked, preview state reset");
        message
    })
}

/// A single Typst diagnostic with resolved source position, ready to be
/// serialized and sent to the frontend.
#[derive(Serialize, Clone)]
pub struct DiagnosticInfo {
    pub severity: String, // "error" | "warning"
    pub message: String,
    pub hints: Vec<String>,
    /// File of the position: project-relative for project files,
    /// `@namespace/name:version/path` for package files. `None` without a
    /// position.
    pub path: Option<String>,
    pub line: Option<u32>,       // 1-based start line
    pub column: Option<u32>,     // 1-based start column
    pub end_line: Option<u32>,   // 1-based end line
    pub end_column: Option<u32>, // 1-based end column (exclusive)
}

/// Converts a byte offset in `text` to a 1-based (line, column) pair.
/// Columns are counted in **UTF-16 code units** (Monaco's unit), not
/// Unicode code points. They agree for BMP characters and differ only for
/// astral characters (e.g. emoji), where one code point maps to two
/// UTF-16 units.
fn byte_to_line_col(text: &str, byte: usize) -> (u32, u32) {
    let safe = byte.min(text.len());
    let before = &text[..safe];
    let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
    let col = before
        .rfind('\n')
        .map(|i| before[i + 1..].encode_utf16().count())
        .unwrap_or_else(|| before.encode_utf16().count()) as u32;
    (line + 1, col + 1)
}

/// Same as [`byte_to_line_col`], using the line index Typst keeps for every
/// `Source` (O(log n) instead of a scan of the text up to `byte`, which made
/// diagnostics on large documents quadratic).
pub(super) fn source_byte_to_line_col(source: &typst::syntax::Source, byte: usize) -> (u32, u32) {
    let lines = source.lines();
    let byte = byte.min(lines.len_bytes());
    let position = (|| {
        let line = lines.byte_to_line(byte)?;
        let line_start = lines.line_to_byte(line)?;
        let col = lines.byte_to_utf16(byte)? - lines.byte_to_utf16(line_start)?;
        Some((line as u32 + 1, col as u32 + 1))
    })();
    position.unwrap_or_else(|| byte_to_line_col(source.text(), byte))
}

/// Converts a slice of Typst diagnostics to serializable `DiagnosticInfo`s,
/// resolving each span to a line/column position in the source.
fn collect_diagnostics(
    diagnostics: &[SourceDiagnostic],
    world: &ProjectWorld,
) -> Vec<DiagnosticInfo> {
    diagnostics
        .iter()
        .map(|d| {
            let severity = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            }
            .to_string();
            let message = d.message.to_string();
            let hints: Vec<String> = d.hints.iter().map(|h| h.v.to_string()).collect();

            // Attempt to resolve the span to a line/column in the source file
            let path = d.span.id().map(display_path);
            let positions = (|| -> Option<(u32, u32, u32, u32)> {
                let id = d.span.id()?;
                let source = world.source(id).ok()?;
                let range = match d.span.get() {
                    typst::syntax::DiagSpanKind::Number { num, sub_range, .. } => {
                        source.range(num, sub_range)?
                    }
                    typst::syntax::DiagSpanKind::Range { range, .. } => range,
                    typst::syntax::DiagSpanKind::Detached => return None,
                };
                let (l, c) = source_byte_to_line_col(&source, range.start);
                let (el, ec) = source_byte_to_line_col(&source, range.end);
                Some((l, c, el, ec))
            })();

            let (line, column, end_line, end_column) = match positions {
                Some((l, c, el, ec)) => (Some(l), Some(c), Some(el), Some(ec)),
                None => (None, None, None, None),
            };

            DiagnosticInfo {
                severity,
                message,
                hints,
                path,
                line,
                column,
                end_line,
                end_column,
            }
        })
        .collect()
}

/// Position in the rendered preview corresponding to a cursor position in the source.
#[derive(Serialize, Clone)]
pub struct JumpPos {
    pub page: usize, // 1-based page number
    pub x: f64,      // x coordinate in pt
    pub y: f64,      // y coordinate in pt
}

/// Per-phase timing breakdown for a single compilation, in milliseconds.
#[derive(Serialize, Clone)]
pub struct CompileTimings {
    /// Time to construct the Typst world (includes font cache warmup on first call)
    pub world_ms: u64,
    /// Time spent inside `typst::compile` (layout + rendering to document)
    pub compile_ms: u64,
    /// Time spent converting pages to SVG strings
    pub svg_ms: u64,
    /// Total wall-clock time for the whole function
    pub total_ms: u64,
}

/// A single rendered page returned by [`preview_pages`].
#[derive(Serialize, Clone)]
pub struct RenderedPage {
    /// 0-based index of this page in the document.
    pub index: usize,
    /// SVG markup for this page (just the `<svg>…</svg>` element, no wrapper div).
    pub svg: String,
    /// Hex-encoded 128-bit hash of the compiled `Page` struct.
    /// Stable across compilations as long as the page content is identical.
    pub hash: String,
}

/// Result returned by `compile_to_preview_html`: the layout of the document,
/// without any SVG. A preview lays out one sized placeholder per page and
/// fetches the SVG of the pages it shows (and that changed) with
/// [`preview_pages`]: on a large document only the visible pages are ever
/// rendered, serialized and parsed by the webview.
#[derive(Serialize, Clone)]
pub struct PreviewResult {
    /// Hex-encoded hashes of all pages in document order.
    pub page_hashes: Vec<String>,
    /// `[width, height]` of every page, in pt.
    pub page_sizes: Vec<[f64; 2]>,
    pub jump_pos: Option<JumpPos>,
    /// Typst's warnings (an unknown font family, an unused label…), which do
    /// not stop the compile.
    pub warnings: Vec<DiagnosticInfo>,
    pub timings: CompileTimings,
}

/// Formats the errors of an export as lines of `file:line:column: message`,
/// so the message of a failed export says where to look.
fn format_diagnostics(diagnostics: &[SourceDiagnostic], world: &ProjectWorld) -> String {
    collect_diagnostics(diagnostics, world)
        .into_iter()
        .filter(|d| d.severity == "error")
        .map(|d| {
            let mut line = match (d.path, d.line, d.column) {
                (Some(path), Some(line), Some(column)) => {
                    format!("{path}:{line}:{column}: {}", d.message)
                }
                (Some(path), _, _) => format!("{path}: {}", d.message),
                _ => d.message,
            };
            // A standard's errors say how to fix them in their hints.
            for hint in d.hints {
                line.push_str("\n  hint: ");
                line.push_str(&hint);
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// [`format_diagnostics`] with the preview world, for the errors found after
/// its lock was released (PDF conversion).
fn format_with_preview_world(diagnostics: &[SourceDiagnostic]) -> String {
    let guard = preview_world_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    match guard.as_ref() {
        Some((world, _)) => format_diagnostics(diagnostics, world),
        None => diagnostics
            .iter()
            .map(|d| d.message.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Creation date written in exported PDFs (used when the document does not
/// set one with `#set document(date: ..)`), in local time like the Typst CLI.
fn pdf_timestamp() -> Option<typst_pdf::Timestamp> {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    let datetime = typst::foundations::Datetime::from_ymd_hms(
        now.year(),
        now.month().try_into().ok()?,
        now.day().try_into().ok()?,
        now.hour().try_into().ok()?,
        now.minute().try_into().ok()?,
        now.second().try_into().ok()?,
    )?;
    let offset_minutes = now.offset().local_minus_utc() / 60;
    typst_pdf::Timestamp::new_local(datetime, offset_minutes)
}

/// Converts a Monaco-style cursor (1-based line, 1-based UTF-16 column) to a UTF-8 byte offset
/// in `text`.
pub(super) fn monaco_pos_to_byte(text: &str, line: u32, column: u32) -> usize {
    // Advance to the start of the target line (1-based)
    let mut current_line = 1u32;
    let mut byte_pos = 0usize;
    for ch in text.chars() {
        if current_line == line {
            break;
        }
        byte_pos += ch.len_utf8();
        if ch == '\n' {
            current_line += 1;
        }
    }
    // Advance (column - 1) UTF-16 units within the line
    let line_text = &text[byte_pos..];
    let mut utf16_consumed = 0u32;
    let target_utf16 = column.saturating_sub(1);
    for ch in line_text.chars() {
        if ch == '\n' {
            break;
        }
        let ch_utf16 = ch.len_utf16() as u32;
        if utf16_consumed + ch_utf16 > target_utf16 {
            break;
        }
        utf16_consumed += ch_utf16;
        byte_pos += ch.len_utf8();
    }
    byte_pos
}

/// Number of leaves tried on each side of the cursor when the node under it
/// produced nothing visible (space, paragraph break, markup delimiter, label,
/// code). The search is a single pass over the document whatever this is.
const JUMP_NEIGHBOR_LEAVES: usize = 64;

/// A source node the cursor may be shown at, by priority (lower is better).
struct JumpCandidate {
    rank: usize,
    /// Offset inside the node the glyph should be closest to.
    target: u16,
}

/// Hasher for span keys: a span is already a well-distributed 64-bit number,
/// SipHash on every glyph of the document would cost more than the lookup.
#[derive(Default)]
struct SpanHasher(u64);

impl std::hash::Hasher for SpanHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

type SpanMap<V> = HashMap<Span, V, std::hash::BuildHasherDefault<SpanHasher>>;

/// Rendered occurrences of one candidate at its best offset distance. The same
/// source text can be rendered several times: a heading also appears in the
/// outline and in running headers.
#[derive(Clone, Default)]
struct JumpHits {
    dist: u16,
    places: Vec<(usize, Point)>,
}

/// Visits every visible item of `frame` (glyphs, images, shapes) whose span is
/// a candidate and records, per candidate, the closest occurrences.
/// `transform` maps `frame` coordinates to page coordinates.
fn collect_jump_hits(
    frame: &Frame,
    transform: typst::layout::Transform,
    page: usize,
    candidates: &SpanMap<JumpCandidate>,
    hits: &mut [Option<JumpHits>],
) {
    let offer = |hits: &mut [Option<JumpHits>], span: Span, offset: u16, pos: Point| {
        let Some(candidate) = candidates.get(&span) else {
            return;
        };
        let dist = candidate.target.abs_diff(offset);
        let place = (page, pos.transform(transform));
        match &mut hits[candidate.rank] {
            Some(h) if dist > h.dist => {}
            // Several glyphs of one occurrence share the distance (ligatures,
            // shaping clusters): keep one place per page.
            Some(h) if dist == h.dist => {
                if h.places.last().is_none_or(|(p, _)| *p != page) {
                    h.places.push(place);
                }
            }
            slot => {
                *slot = Some(JumpHits {
                    dist,
                    places: vec![place],
                })
            }
        }
    };
    for (pos, item) in frame.items() {
        let pos = *pos;
        match item {
            FrameItem::Group(group) => {
                let inner =
                    typst::layout::Transform::translate(pos.x, pos.y).pre_concat(group.transform);
                collect_jump_hits(
                    &group.frame,
                    transform.pre_concat(inner),
                    page,
                    candidates,
                    hits,
                );
            }
            FrameItem::Text(text) => {
                // Consecutive glyphs mostly come from the same node: skip the
                // lookup while the span is one already known not to match.
                let mut miss: Option<Span> = None;
                let mut x = pos.x;
                for glyph in &text.glyphs {
                    let span = glyph.span.0;
                    if miss != Some(span) {
                        if candidates.contains_key(&span) {
                            offer(hits, span, glyph.span.1, Point::new(x, pos.y));
                        } else {
                            miss = Some(span);
                        }
                    }
                    x += glyph.x_advance.at(text.size);
                }
            }
            FrameItem::Image(_, _, span) | FrameItem::Shape(_, span) => {
                offer(hits, *span, 0, pos);
            }
            FrameItem::Link(..) | FrameItem::Tag(_) => {}
        }
    }
}

/// Find the exact rendered position of the cursor in the document.
///
/// Unlike `typst_ide::jump_from_cursor` which matches by span identity only,
/// this function also matches the byte offset *within* the span (`glyph.span.1`),
/// giving precise cursor placement for multi-line text nodes that wrap across pages.
/// It examines ALL pages and picks the *closest* glyph match, not the first
/// page that happens to contain the span.
///
/// While typing, the cursor is often on a node that renders nothing (after a
/// space, on an empty line, on `=`, `*`, `]`, a label, a math identifier…).
/// Candidates are then tried by priority: the leaves touching the cursor, their
/// ancestors (an image call, a heading, a table), then the nearest leaves on
/// each side, alternating. All candidates are matched in one pass.
///
/// When the chosen node is rendered several times (a heading in the outline
/// and in running headers), the occurrence closest to the nearest node
/// rendered only once (the surrounding text) wins.
fn find_precise_cursor_position(
    document: &PagedDocument,
    source: &typst::syntax::Source,
    cursor: usize,
) -> Option<JumpPos> {
    let root = LinkedNode::new(source.root());
    let before = root.leaf_at(cursor, Side::Before);
    let after = root.leaf_at(cursor, Side::After);
    let anchor = before.clone().or_else(|| after.clone())?;

    let mut candidates: SpanMap<JumpCandidate> = SpanMap::default();
    let mut add = |span: Span, target: usize| {
        if span.is_detached() {
            return;
        }
        let rank = candidates.len();
        candidates.entry(span).or_insert(JumpCandidate {
            rank,
            target: target.min(u16::MAX as usize) as u16,
        });
    };
    let offset_in = |node: &LinkedNode| cursor.saturating_sub(node.offset());
    // A text leaf is the best anchor: prefer it whichever side it is on.
    let not_text = |n: &LinkedNode| !matches!(n.kind(), SyntaxKind::Text | SyntaxKind::MathText);
    let mut touching: Vec<LinkedNode> = before.into_iter().chain(after).collect();
    touching.sort_by_key(not_text);
    for node in &touching {
        add(node.span(), offset_in(node));
    }
    let mut parent = anchor.parent();
    while let Some(node) = parent {
        if !matches!(node.kind(), SyntaxKind::Markup) {
            add(node.span(), 0);
        }
        parent = node.parent();
    }
    let (mut prev, mut next) = (anchor.prev_leaf(), anchor.next_leaf());
    for _ in 0..JUMP_NEIGHBOR_LEAVES {
        if let Some(node) = prev.take() {
            add(node.span(), node.len());
            prev = node.prev_leaf();
        }
        if let Some(node) = next.take() {
            add(node.span(), 0);
            next = node.next_leaf();
        }
    }

    let mut hits: Vec<Option<JumpHits>> = vec![None; candidates.len()];
    for (page_idx, page) in document.pages().iter().enumerate() {
        collect_jump_hits(
            &page.frame,
            typst::layout::Transform::identity(),
            page_idx,
            &candidates,
            &mut hits,
        );
    }

    let mut ranked = hits.into_iter().flatten();
    let best = ranked.next()?;
    let (page_idx, point) = if best.places.len() == 1 {
        best.places[0]
    } else {
        let reference = ranked.find(|h| h.places.len() == 1).map(|h| h.places[0]);
        match reference {
            Some((ref_page, ref_point)) => *best
                .places
                .iter()
                .min_by(|(pa, a), (pb, b)| {
                    let key = |p: usize, pt: &Point| {
                        (p.abs_diff(ref_page), (pt.y - ref_point.y).to_pt().abs())
                    };
                    key(*pa, a)
                        .partial_cmp(&key(*pb, b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap(),
            None => best.places[0],
        }
    };
    Some(JumpPos {
        page: page_idx + 1,
        x: point.x.to_pt(),
        y: point.y.to_pt(),
    })
}

/// Jump position of the editor cursor (Monaco 1-based line, UTF-16 column).
fn jump_for_cursor(
    document: &PagedDocument,
    source: &typst::syntax::Source,
    line: u32,
    column: u32,
) -> Option<JumpPos> {
    let offset = source_pos_to_byte(source, line, column);
    find_precise_cursor_position(document, source, offset)
}

/// Byte offset of the Monaco position `line:column` in `source`. The line is
/// found with the source's line index, so only that line is scanned. A line
/// past the end is the end of the text.
pub(super) fn source_pos_to_byte(source: &typst::syntax::Source, line: u32, column: u32) -> usize {
    let text = source.text();
    match source.lines().line_to_byte(line.saturating_sub(1) as usize) {
        Some(start) => start + monaco_pos_to_byte(&text[start..], 1, column),
        None => text.len(),
    }
}

/// Jump position of the editor cursor in the last compiled preview document,
/// without compiling: used when the cursor moves without an edit (arrows,
/// clicks, search). `None` before the first successful compile.
///
/// Neither the world lock nor the document lock is held during the search,
/// so it never waits for a running compile.
///
/// `path` is the project-relative file the cursor is in ([`DEFAULT_MAIN_PATH`]
/// if `None`). `None` when the last compile was made for another file: the
/// editor recompiles after switching files.
pub fn preview_jump(path: Option<&str>, line: u32, column: u32) -> Option<JumpPos> {
    let last = last_document()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()?;
    if last.source_path != path.unwrap_or(DEFAULT_MAIN_PATH) {
        return None;
    }
    jump_for_cursor(&last.document, &last.source, line, column)
}

/// Warms the process-wide caches the first preview would otherwise pay for:
/// the system font scan, the standard library and comemo's memoized results
/// for an empty document. Called once on the preview worker thread at startup,
/// so it never blocks the UI and the first real compile starts warm.
pub fn warm_up() {
    let t = Instant::now();
    let world = create_default_world("");
    let _ = typst::compile::<PagedDocument>(&world).output;
    tracing::debug!(
        warm_up_ms = t.elapsed().as_millis() as u64,
        "preview warm-up done"
    );
}

/// Creates a default world (paged target) with the given content
pub fn create_default_world(content: &str) -> ProjectWorld {
    ProjectWorld::new(current_dir(), content.to_owned())
}

/// Creates a world rooted at a custom path
pub fn create_world_with_root(root: &str, content: &str) -> ProjectWorld {
    ProjectWorld::new(root.to_owned(), content.to_owned())
}

/// Compiles Typst source to a preview HTML document
///
/// Returns structured diagnostics on error so the frontend can display
/// squiggly underlines via Monaco's `setModelMarkers` API.
/// `root` should be the open project directory so that relative file paths
/// (images, imports…) are resolved against it instead of the process cwd.
///
/// ## Performance optimisations
///
/// 1. **Persistent world**: the `ProjectWorld` (which caches imported files,
///    package downloads, etc.) is kept alive in a global `Mutex` between calls.
///    On the same project root it is reused, only the main source is swapped via
///    `reset_source`.  When the root changes the world is recreated from scratch.
///
/// 2. **Lazy SVG**: each compiled `Page` is hashed with `typst_utils::hash128`;
///    only the layout (hashes + sizes) is returned. SVGs are rendered on demand
///    by [`preview_pages`] and cached by page hash, so an unchanged page is
///    never rendered twice and an off-screen page is never rendered at all.
///
/// `prerender` lists the pages the caller is about to request (its visible
/// pages): they are rendered in parallel right away so the following
/// `preview_pages` call is a cache hit. The page under the cursor is always
/// prerendered.
///
/// `cursor` is in `sources.active` when there is one, otherwise in the main
/// file.
pub fn compile_to_preview_html<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    cursor: Option<(u32, u32)>,
    prerender: &[usize],
) -> Result<PreviewResult, Vec<DiagnosticInfo>> {
    let t_total = Instant::now();
    let sources = sources.into();

    let root_str = root.map(|r| r.to_owned()).unwrap_or_else(current_dir);

    // 1. Acquire / update the persistent world.
    //    The mutex guard is scoped to compile+diagnostics only and dropped
    //    BEFORE the SVG rendering phase, so a concurrent call to
    //    `invalidate_preview_file_cache` / `resolve_click` does not stall
    //    behind the whole compile+render pipeline.
    let t_world = Instant::now();
    let (document, source, jump_pos, warnings, world_ms, compile_ms) = {
        let mut world_guard = preview_world_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        load_sources(&mut world_guard, root_str, sources)
            .map_err(|message| vec![plain_diagnostic(message)])?;
        let (world, _) = world_guard.as_mut().unwrap();
        let world_ms = t_world.elapsed().as_millis() as u64;

        // 2. Compile
        // comemo automatically memoizes internal typst functions (eval, layout…) using
        // `Tracked<World>` access tracking. Because we reuse the same world with a stable
        // FileId (via Source::replace), comemo can reuse results for unchanged parts of the
        // document. Each keystroke only reuses what the previous compile produced,
        // so the cache keeps the results of the last COMEMO_MAX_AGE compiles (see
        // there); it is evicted after failed compiles too, which are frequent
        // while typing.
        let t_compile = Instant::now();
        let compiled = typst::compile(world as &_);
        typst::comemo::evict(COMEMO_MAX_AGE);
        world.evict_unused_files();
        let warnings = collect_diagnostics(&compiled.warnings, world);
        // Errors first: the preview shows them, the editor marks both.
        let document: PagedDocument = compiled.output.map_err(|errors| {
            let mut diagnostics = collect_diagnostics(&errors, world);
            diagnostics.extend(warnings.iter().cloned());
            diagnostics
        })?;
        let compile_ms = t_compile.elapsed().as_millis() as u64;
        tracing::debug!(
            compile_ms,
            page_count = document.pages().len(),
            "typst compile done"
        );

        let document = Arc::new(document);

        // Compute the preview jump position corresponding to the editor cursor,
        // in the file the cursor is in (the active file or the main file).
        let source = project_file_id(sources.cursor_path())
            .and_then(|id| world.source(id))
            .unwrap_or_else(|_| typst::syntax::Source::detached(sources.main));
        let jump_pos =
            cursor.and_then(|(line, col)| jump_for_cursor(&document, &source, line, col));

        (document, source, jump_pos, warnings, world_ms, compile_ms)
    };

    // 3. Hash pages (parallel), publish the document, prerender visible pages.
    let t_svg = Instant::now();
    let page_hashes: Arc<Vec<u128>> = Arc::new(
        document
            .pages()
            .par_iter()
            .map(typst_utils::hash128)
            .collect(),
    );
    let page_sizes: Vec<[f64; 2]> = document
        .pages()
        .iter()
        .map(|page| {
            let size = page.frame.size();
            [size.x.to_pt(), size.y.to_pt()]
        })
        .collect();

    let last = LastDocument {
        source_hash: sources.hash(),
        source_path: sources.cursor_path().to_owned(),
        source,
        document: Arc::clone(&document),
        page_hashes: Arc::clone(&page_hashes),
    };
    *last_document().lock().unwrap_or_else(|p| p.into_inner()) = Some(last.clone());

    let mut wanted: Vec<usize> = prerender
        .iter()
        .copied()
        .filter(|&i| i < page_hashes.len())
        .collect();
    if let Some(jump) = &jump_pos {
        wanted.push(jump.page - 1);
    }
    render_into_cache(&last, &wanted);
    {
        // Evict SVG cache entries for pages no longer in this document.
        // Then the images no remaining page references.
        let current: std::collections::HashSet<u128> = page_hashes.iter().copied().collect();
        let mut cache = svg_cache().lock().unwrap_or_else(|p| p.into_inner());
        cache.retain(|k, _| current.contains(k));
        let used: std::collections::HashSet<u128> = cache
            .values()
            .flat_map(|page| page.images.iter().copied())
            .collect();
        drop(cache);
        image_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|k, _| used.contains(k));
    }
    let svg_ms = t_svg.elapsed().as_millis() as u64;
    let total_ms = t_total.elapsed().as_millis() as u64;

    Ok(PreviewResult {
        page_hashes: page_hashes.iter().map(|h| format!("{h:032x}")).collect(),
        page_sizes,
        jump_pos,
        warnings,
        timings: CompileTimings {
            world_ms,
            compile_ms,
            svg_ms,
            total_ms,
        },
    })
}

/// Renders the given pages of `last` that are not in the SVG cache yet, in
/// parallel (rayon pool, one page per core), and stores them in the cache. The
/// cache lock is only held for the lookup and the insertion.
fn render_into_cache(last: &LastDocument, indices: &[usize]) {
    let missing: Vec<usize> = {
        let cache = svg_cache().lock().unwrap_or_else(|p| p.into_inner());
        let mut seen = std::collections::HashSet::new();
        indices
            .iter()
            .copied()
            .filter(|&i| {
                let hash = last.page_hashes[i];
                !cache.contains_key(&hash) && seen.insert(hash)
            })
            .collect()
    };
    if missing.is_empty() {
        return;
    }
    let pages = last.document.pages();
    let base = IMAGE_BASE.get();
    let rendered: Vec<(u128, CachedSvg)> = missing
        .par_iter()
        .map(|&i| {
            let t_render = Instant::now();
            let svg = typst_svg::svg(
                &pages[i],
                &typst_svg::SvgOptions {
                    render_bleed: false,
                    pretty: false,
                },
            );
            tracing::debug!(
                page_index = i,
                render_ms = t_render.elapsed().as_millis() as u64,
                "rendered page svg"
            );
            let (svg, images) = match base {
                Some(base) => extract_images(svg, base),
                None => (svg, Vec::new()),
            };
            (last.page_hashes[i], CachedSvg { svg, images })
        })
        .collect();
    svg_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .extend(rendered);
}

/// Returns the SVG of the requested pages of the last compiled preview
/// document, rendering (in parallel) the ones not cached yet.
///
/// Each request is `(index, hash)`: a page is only returned while the last
/// document still has that hash at that index. A request made for a layout
/// that a newer compile already replaced is dropped; the preview asks again
/// when it receives the new layout.
pub fn preview_pages(requests: &[(usize, String)]) -> Vec<RenderedPage> {
    let Some(last) = last_document()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
    else {
        return Vec::new();
    };
    let valid: Vec<usize> = requests
        .iter()
        .filter(|(i, hash)| {
            last.page_hashes
                .get(*i)
                .is_some_and(|h| format!("{h:032x}") == *hash)
        })
        .map(|(i, _)| *i)
        .collect();
    render_into_cache(&last, &valid);
    let cache = svg_cache().lock().unwrap_or_else(|p| p.into_inner());
    valid
        .into_iter()
        .filter_map(|i| {
            let hash = last.page_hashes[i];
            cache.get(&hash).map(|page| RenderedPage {
                index: i,
                svg: page.svg.clone(),
                hash: format!("{hash:032x}"),
            })
        })
        .collect()
}

/// Result of resolving a click in the preview back to a source position.
#[derive(Serialize)]
pub struct ClickResult {
    /// Project-relative path of the clicked file (clicks on package content
    /// resolve to nothing).
    pub path: String,
    pub line: u32,
    pub column: u32,
}

/// Resolves a click on the rendered preview to a source position.
///
/// Uses the persistent preview world (same cache as `compile_to_preview_html`).
/// The source is re-compiled to find the exact glyph under `(page, x, y)`;
/// comemo's memoization makes this near-instant when the source hasn't changed.
pub fn resolve_click<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    page: usize,
    x: f64,
    y: f64,
) -> Option<ClickResult> {
    let sources = sources.into();
    let root_str = root.map(|r| r.to_owned()).unwrap_or_else(current_dir);
    let source_hash = sources.hash();

    // Try to reuse the last successfully compiled document when the source
    // hash matches, avoiding a second compile on every preview click.
    let cached_document: Option<Arc<PagedDocument>> = last_document()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .and_then(|last| (last.source_hash == source_hash).then(|| Arc::clone(&last.document)));

    let mut world_guard = preview_world_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    // Only the world the preview compiled in can resolve its clicks.
    if world_guard.as_ref()?.1 != root_str {
        return None;
    }
    load_sources(&mut world_guard, root_str, sources).ok()?;
    let (world, _) = world_guard.as_mut()?;

    let document: Arc<PagedDocument> = match cached_document {
        Some(doc) => doc,
        None => match typst::compile(world as &_).output {
            Ok(doc) => Arc::new(doc),
            Err(_) => return None,
        },
    };
    let pos = PagedPosition {
        page: NonZeroUsize::new(page)?,
        point: Point::new(typst::layout::Abs::pt(x), typst::layout::Abs::pt(y)),
    };
    let jump = jump_from_click(world, document.as_ref(), &pos)?;
    let (file_id, offset) = match jump {
        Jump::File(id, off) => (id, off),
        Jump::Url(_) | Jump::Position(_) => return None,
    };
    let path = project_path_of(file_id)?;
    let source = world.source(file_id).ok()?;
    let (line, column) = source_byte_to_line_col(&source, offset);
    Some(ClickResult { path, line, column })
}

/// Clears the file cache of the persistent preview world.
///
/// Call this after the user saves a file that is imported by the main document
/// (e.g. a `.typ` module, an image, a data file) so that the next compilation
/// re-reads the updated content from disk.
///
/// If `path` is `Some`, only that file is evicted; otherwise the entire cache
/// is cleared. Selective eviction keeps other imports/packages warm.
pub fn invalidate_preview_file_cache(path: Option<&str>) {
    let Some(guard) = PREVIEW_WORLD.get() else {
        return;
    };
    let mut opt = guard.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((world, _)) = opt.as_mut() {
        match path {
            Some(p) => world.reset_file(std::path::Path::new(p)),
            None => world.reset_files(),
        }
    }
}

/// Compiles the document of an export. `root` should be the open project
/// directory.
///
/// Reuses the persistent preview world when the root matches: this keeps the
/// file cache and comemo memoization warm, so repeated exports are fast.
fn compile_for_export(root: Option<&str>, sources: Sources) -> Result<PagedDocument, String> {
    let root_str = root.map(|r| r.to_owned()).unwrap_or_else(current_dir);
    let mut world_guard = preview_world_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    load_sources(&mut world_guard, root_str, sources)?;
    let (world, _) = world_guard.as_mut().unwrap();
    let output = typst::compile(world as &_).output;
    world.evict_unused_files();
    output.map_err(|errors| format_diagnostics(&errors, world))
}

/// The choices of a PDF export besides its destination. The default is a
/// plain PDF of every page, like `typst compile`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct PdfExport {
    /// Standards the PDF must conform to, named as `typst compile
    /// --pdf-standard` names them: `a-2b`, `a-3u`, `ua-1`...
    pub standards: Vec<typst_pdf::PdfStandard>,
    /// Pages to keep, written as `typst compile --pages` takes them:
    /// `1-3, 5, 8-`. Empty for every page.
    pub pages: String,
}

/// Why a PDF export failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PdfExportError {
    /// This part of [`PdfExport::pages`] is not a page or a range of pages.
    Pages(String),
    /// The standards cannot be met together (Typst's message and hints).
    Standards(String),
    /// The pages asked for keep none of the document's pages (their count).
    NoPages(usize),
    /// This standard (`PDF/UA-1`) needs a tagged PDF, which Typst cannot
    /// write for a part of the pages.
    TaggedPages(String),
    /// The document has errors, or breaks a standard: one line per error.
    Document(String),
}

impl std::fmt::Display for PdfExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pages(part) => write!(f, "not a page or a range of pages: {part}"),
            Self::Standards(message) | Self::Document(message) => f.write_str(message),
            Self::NoPages(count) => write!(f, "none of the {count} pages is in the range"),
            Self::TaggedPages(standard) => {
                write!(f, "{standard} cannot be met with a part of the pages")
            }
        }
    }
}

/// Reads a page list such as `1-3, 5, 8-` (`-3` for the first three pages,
/// `8-` from page 8 to the end). `None` for an empty list: every page.
fn parse_pages(text: &str) -> Result<Option<typst::layout::PageRanges>, PdfExportError> {
    let page = |part: &str, number: &str| match number.trim() {
        "" => Ok(None),
        number => number
            .parse::<NonZeroUsize>()
            .map(Some)
            .map_err(|_| PdfExportError::Pages(part.to_owned())),
    };
    let mut ranges = Vec::new();
    for part in text.split(',').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let range = match part.split_once('-') {
            Some((start, end)) => {
                let (start, end) = (page(part, start)?, page(part, end)?);
                if start.is_none() && end.is_none() || start.zip(end).is_some_and(|(s, e)| s > e) {
                    return Err(PdfExportError::Pages(part.to_owned()));
                }
                start..=end
            }
            None => {
                let number = page(part, part)?;
                number..=number
            }
        };
        ranges.push(range);
    }
    Ok((!ranges.is_empty()).then(|| typst::layout::PageRanges::new(ranges)))
}

impl PdfExport {
    /// The Typst options of this export, or why they cannot be met.
    pub fn options(&self) -> Result<PdfOptions, PdfExportError> {
        let standards = typst_pdf::PdfStandards::new(&self.standards).map_err(|error| {
            let mut message = error.message().to_string();
            for hint in error.hints() {
                message.push_str("\n  hint: ");
                message.push_str(hint);
            }
            PdfExportError::Standards(message)
        })?;
        let page_ranges = parse_pages(&self.pages)?;
        // Typst tags a PDF for screen readers only when it has every page
        // (like `typst compile --pages`), and these standards need the tags.
        if page_ranges.is_some()
            && let Some(standard) = self.standards.iter().find(|s| needs_tags(**s))
        {
            return Err(PdfExportError::TaggedPages(standard_name(*standard)));
        }
        Ok(PdfOptions {
            timestamp: pdf_timestamp(),
            tagged: page_ranges.is_none(),
            page_ranges,
            standards,
            ..PdfOptions::default()
        })
    }
}

/// Whether `standard` asks for a tagged PDF (the accessible levels).
fn needs_tags(standard: typst_pdf::PdfStandard) -> bool {
    use typst_pdf::PdfStandard::*;
    matches!(standard, Ua_1 | A_1a | A_2a | A_3a)
}

/// `PDF/A-2b` for `a-2b`, `PDF/UA-1` for `ua-1`.
fn standard_name(standard: typst_pdf::PdfStandard) -> String {
    let id = serde_json::to_value(standard)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    match id.split_once('-') {
        Some((kind, level)) => format!("PDF/{}-{level}", kind.to_uppercase()),
        None => format!("PDF {id}"),
    }
}

/// Compiles Typst source to raw PDF bytes, as `export` asks.
/// `root` should be the open project directory.
pub fn compile_to_pdf<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    export: &PdfExport,
) -> Result<Vec<u8>, PdfExportError> {
    let options = export.options()?;
    let document = compile_for_export(root, sources.into()).map_err(PdfExportError::Document)?;
    if let Some(ranges) = &options.page_ranges {
        let count = document.pages().len();
        if !(0..count).any(|index| ranges.includes_page_index(index)) {
            return Err(PdfExportError::NoPages(count));
        }
    }
    typst_pdf::pdf(&document, &options)
        .map_err(|errors| PdfExportError::Document(format_with_preview_world(&errors)))
}

/// Image format of a page export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Svg,
    Png,
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
        }
    }
}

/// Resolution of PNG exports: print quality.
pub const PNG_DPI: f64 = 300.0;

/// Compiles Typst source to one image per page, in page order.
pub fn compile_to_images<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    format: ImageFormat,
) -> Result<Vec<Vec<u8>>, String> {
    let document = compile_for_export(root, sources.into())?;
    document
        .pages()
        .par_iter()
        .map(|page| match format {
            ImageFormat::Svg => {
                Ok(typst_svg::svg(page, &typst_svg::SvgOptions::default()).into_bytes())
            }
            ImageFormat::Png => {
                let options = typst_render::RenderOptions {
                    pixel_per_pt: typst_utils::Scalar::new(PNG_DPI / 72.0),
                    render_bleed: false,
                };
                typst_render::render(page, &options)
                    .encode_png()
                    .map_err(|e| e.to_string())
            }
        })
        .collect()
}

/// Compiles a Typst document to PDF and writes it to the specified output path
/// (test-only; kept here because it documents the canonical end-to-end
///  flow and avoids duplicating the wiring in the test body.)
#[cfg(test)]
fn compile(
    world: &ProjectWorld,
    output: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let document = typst::compile(world).output.expect("Error compiling typst");

    let pdf = typst_pdf::pdf(&document, &PdfOptions::default()).expect("Error exporting PDF");
    fs::write(output, pdf).expect("Error writing PDF.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_extract::extract_text;
    use tempfile::tempdir;

    // Tests that exercise the preview pipeline hold this lock (see there).
    use super::super::preview_test_lock;

    /// Compiles a preview and turns diagnostics into a readable panic message
    /// (`DiagnosticInfo` intentionally does not implement `Debug`).
    fn compile_preview(root: Option<&str>, content: &str, prerender: &[usize]) -> PreviewResult {
        compile_to_preview_html(root, content, None, prerender).unwrap_or_else(|diags| {
            panic!(
                "preview compile failed: {:?}",
                diags.iter().map(|d| &d.message).collect::<Vec<_>>()
            )
        })
    }

    #[test]
    fn exports_one_image_per_page() {
        let _lock = preview_test_lock();
        let src = "#set page(width: 100pt, height: 50pt)\nOne #pagebreak() Two";
        let svgs = compile_to_images(None, src, ImageFormat::Svg).expect("svg export");
        assert_eq!(svgs.len(), 2);
        assert!(String::from_utf8_lossy(&svgs[0]).starts_with("<svg"));

        let pngs = compile_to_images(None, src, ImageFormat::Png).expect("png export");
        assert_eq!(pngs.len(), 2);
        assert_eq!(&pngs[1][..8], b"\x89PNG\r\n\x1a\n");
        // 100pt at 300 dpi: about 417 px wide (IHDR width, big-endian).
        let width = u32::from_be_bytes(pngs[0][16..20].try_into().unwrap());
        assert!((415..=418).contains(&width), "width {width}");

        assert!(compile_to_images(None, "#panic(\"x\")", ImageFormat::Svg).is_err());
    }

    #[test]
    fn test_compile() {
        let dir = tempdir().unwrap();
        let content = "= Writing a test".to_owned();

        let world = create_default_world(&content);
        let output_path = dir.path().join("test_output.pdf");

        let result = compile(&world, &output_path);
        assert!(result.is_ok());

        let extracted_text = extract_text(&output_path).expect("Error extracting text from PDF");
        assert!(extracted_text.contains("Writing a test"));
    }

    #[test]
    fn byte_to_line_col_uses_utf16_units() {
        // Monaco uses UTF-16 columns. The previous implementation used
        // Unicode chars, which differs for astral characters (emoji etc.)
        // that take two UTF-16 code units. Lock in the UTF-16 contract.
        let text = "ab😀cd"; // '😀' (U+1F600) = 4 UTF-8 bytes, 2 UTF-16 units
        let (line, col_before) = byte_to_line_col(text, 2); // before the emoji
        assert_eq!((line, col_before), (1, 3)); // 1-based, col 3
        let (line, col_after) = byte_to_line_col(text, 6); // after the emoji
        assert_eq!((line, col_after), (1, 5)); // +2 UTF-16 units
    }

    #[test]
    fn source_line_index_matches_the_text_scan() {
        let text = "ab😀cd\nsecond line\n\nlast é";
        let source = typst::syntax::Source::detached(text);
        for byte in (0..=text.len()).filter(|&b| text.is_char_boundary(b)) {
            assert_eq!(
                source_byte_to_line_col(&source, byte),
                byte_to_line_col(text, byte),
                "byte {byte}"
            );
        }
    }

    #[test]
    fn resolve_click_maps_preview_click_to_source_position() {
        let _guard = preview_test_lock();
        // Mirrors the production flow: render_preview warms the persistent
        // world cache, then resolve_click reuses it to map a click.
        let root = Some("/tmp/opencode/click-test-root".to_string());
        let content = "Hello world";

        let res = compile_to_preview_html(root.as_deref(), content, None, &[])
            .map_err(|d| {
                d.iter()
                    .map(|x| x.message.clone())
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .expect("compile_to_preview_html should succeed for plain text");
        assert!(!res.page_hashes.is_empty());

        // Default page: A4 with 2.5cm margins. The first line starts at
        // ~(70.9pt, 70.9pt) in 11pt text. Sweep a small grid of candidate
        // points across the first line to tolerate font metric differences.
        let mut best: Option<ClickResult> = None;
        for y in [72.0f64, 74.0, 76.0, 78.0, 80.0] {
            for x in [75.0f64, 80.0, 85.0, 90.0, 95.0, 100.0] {
                if let Some(res) = resolve_click(root.as_deref(), content, 1, x, y) {
                    best = Some(res);
                    break;
                }
            }
            if best.is_some() {
                break;
            }
        }
        let res = best.expect("a click on 'Hello world' must resolve to a source position");
        assert_eq!(res.line, 1, "click on first line must map to line 1");
        // 'Hello world' is 11 chars; the click column must fall inside it.
        assert!(
            (1..=content.len() as u32 + 1).contains(&res.column),
            "column {} out of range for {:?}",
            res.column,
            content
        );
        println!("resolve_click -> line {}, col {}", res.line, res.column);
    }

    #[test]
    fn preview_survives_a_poisoned_world_cache() {
        let _guard = preview_test_lock();
        // Same root as the click test above: the persistent world cache is global,
        // and a compile with a different root would swap the world under a concurrently running test.
        let root = Some("/tmp/opencode/click-test-root".to_string());
        let warm = compile_to_preview_html(root.as_deref(), "Hello", None, &[]);
        assert!(warm.is_ok(), "precondition: warm-up compile succeeds");

        // Poison the cache: panic while holding the lock (mirrors a Typst
        // panic mid-compile that unwinds through the mutex guard).
        let cache = preview_world_cache();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = cache.lock().unwrap();
            panic!("simulated typst panic while holding the world lock");
        }));
        assert!(cache.is_poisoned(), "precondition: mutex got poisoned");

        // The next compile must recover instead of panicking on the poison.
        let res = compile_to_preview_html(root.as_deref(), "Hello", None, &[]);
        assert!(res.is_ok(), "preview must survive a poisoned world cache");
    }

    #[test]
    fn catch_panic_reports_the_message_and_resets_the_state() {
        let _guard = preview_test_lock();
        let dir = tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        compile_preview(root.as_deref(), "Hello", &[0]);
        assert!(
            last_document()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some()
        );

        let err = catch_panic(|| panic!("boom")).unwrap_err();
        assert_eq!(err, "boom");
        assert!(
            preview_world_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_none()
        );
        assert!(
            last_document()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_none()
        );
        assert!(
            svg_cache()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_empty()
        );

        // The next compile rebuilds everything.
        let next = compile_preview(root.as_deref(), "Hello", &[]);
        assert_eq!(next.page_hashes.len(), 1);
        assert_eq!(catch_panic(|| 7).unwrap(), 7);
    }

    /// Jump position for the cursor at the given 1-based line and column.
    fn jump_at(content: &str, line: u32, column: u32) -> Option<JumpPos> {
        let dir = tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        compile_to_preview_html(Some(&root), content, Some((line, column)), &[])
            .unwrap_or_else(|_| panic!("compile failed"))
            .jump_pos
    }

    /// Page per paragraph: `First` on page 1, the test content on page 2.
    fn on_page_two(body: &str) -> String {
        format!("First\n#pagebreak()\n{body}")
    }

    #[test]
    fn jump_follows_text_and_its_offset() {
        let _guard = preview_test_lock();
        let src = on_page_two("Hello wonderful world");
        let start = jump_at(&src, 3, 1).expect("jump");
        let end = jump_at(&src, 3, 22).expect("jump");
        assert_eq!((start.page, end.page), (2, 2));
        assert!(end.x > start.x + 50.0, "{} vs {}", start.x, end.x);
    }

    #[test]
    fn jump_works_where_the_cursor_renders_nothing() {
        let _guard = preview_test_lock();
        // After a trailing space, on an empty line, in math, on a heading
        // marker, after a closing bracket, on a label: all on page 2.
        let cases: &[(&str, u32, u32)] = &[
            ("Some text ", 3, 11),
            ("Para one\n\n\nPara two", 4, 1),
            ("Inline $x + y$ math", 3, 10),
            ("= Heading", 3, 1),
            ("Some #strong[bold] text", 3, 19),
            ("$ a = b $ <eq>", 3, 13),
        ];
        for &(body, line, column) in cases {
            let jump = jump_at(&on_page_two(body), line, column);
            assert_eq!(jump.map(|j| j.page), Some(2), "{body:?} at {line}:{column}");
        }
    }

    #[test]
    fn jump_into_a_heading_skips_its_outline_and_header_copies() {
        let _guard = preview_test_lock();
        let src = "#set page(header: context {\n  let h = query(selector(heading).before(here()))\n  if h.len() > 0 { h.last().body }\n})\n#outline()\n#pagebreak()\nIntro text\n#pagebreak()\nMore text before\n= Target heading\nBody text\n#pagebreak()\nNext page";
        // Line 10 is `= Target heading`; cursor inside "Target".
        let jump = jump_at(src, 10, 5).expect("jump");
        assert_eq!(
            jump.page, 3,
            "the heading itself, not the outline (1) or a header (4)"
        );
    }

    #[test]
    fn preview_jump_matches_the_compile_jump_without_compiling() {
        let _guard = preview_test_lock();
        reset_preview_state();
        assert!(preview_jump(None, 1, 1).is_none(), "nothing compiled yet");
        let src = on_page_two("Hello wonderful world");
        let compiled = jump_at(&src, 3, 10).expect("jump");
        let moved = preview_jump(None, 3, 10).expect("jump without compile");
        assert_eq!(
            (moved.page, moved.x, moved.y),
            (compiled.page, compiled.x, compiled.y)
        );
        assert_eq!(preview_jump(None, 1, 1).map(|j| j.page), Some(1));
    }

    #[test]
    fn extracted_images_are_referenced_by_hash_and_stored_once() {
        let _guard = preview_test_lock();
        reset_preview_state();
        let page = r#"<svg><image xlink:href="data:image/png;base64,QUJD" width="1"/><image xlink:href="data:image/png;base64,QUJD"/><image xlink:href="data:text/plain,raw"/></svg>"#;
        let (svg, images) = extract_images(page.to_owned(), "img://x/");
        assert_eq!(images.len(), 2);
        assert_eq!(images[0], images[1], "same image, same hash");
        let url = format!("img://x/{:032x}", images[0]);
        assert_eq!(svg.matches(&url).count(), 2);
        assert!(!svg.contains("base64"), "{svg}");
        assert!(
            svg.contains(r#"xlink:href="data:text/plain,raw""#),
            "non-base64 kept"
        );
        let image = preview_image(&format!("{:032x}", images[0])).expect("stored");
        assert_eq!(
            (image.mime.as_str(), image.data.as_slice()),
            ("image/png", &b"ABC"[..])
        );
        assert!(preview_image("00").is_none());
    }

    #[test]
    fn images_of_rendered_pages_are_extracted() {
        use base64::Engine;
        let _guard = preview_test_lock();
        reset_preview_state();
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
            .unwrap();
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("dot.png"), &png).unwrap();
        let world = create_world_with_root(
            &dir.path().to_string_lossy(),
            "#image(\"dot.png\", width: 2cm)",
        );
        let doc: PagedDocument = typst::compile(&world).output.unwrap_or_else(|_| panic!());
        let svg = typst_svg::svg(&doc.pages()[0], &typst_svg::SvgOptions::default());
        let (svg, images) = extract_images(svg, "img://x/");
        assert_eq!(images.len(), 1, "typst-svg output format changed? {svg}");
        let image = preview_image(&format!("{:032x}", images[0])).unwrap();
        assert_eq!(image.data.as_slice(), png.as_slice());
    }

    #[test]
    fn source_positions_use_the_line_index() {
        let source = typst::syntax::Source::detached("ab\n\u{e9}t\u{e9}\nz");
        assert_eq!(source_pos_to_byte(&source, 1, 2), 1);
        // UTF-16 column 3 of "été" is after "ét" (é is 2 bytes).
        assert_eq!(source_pos_to_byte(&source, 2, 3), 3 + 3);
        assert_eq!(source_pos_to_byte(&source, 3, 2), source.text().len());
        assert_eq!(source_pos_to_byte(&source, 9, 1), source.text().len());
    }

    /// The jump must land where Typst itself places content inserted at the
    /// cursor (a `#metadata` marker), on the visual line of the cursor, not at
    /// the start of the text node like `typst_ide::jump_from_cursor`: a text
    /// node spans several wrapped lines, which put the preview lines above.
    #[test]
    fn jump_lands_on_the_line_of_the_cursor() {
        use typst::foundations::Label;
        use typst::introspection::Introspector;
        let _guard = preview_test_lock();
        let dir = tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let para = "word ".repeat(400);
        let base = format!("#set page(height: auto)\n{para}");
        // Cursor after the 300th word, many wrapped lines below the start.
        let offset = base.len() - para.len() + 300 * 5;
        let marked = format!(
            "{}#metadata(none)<probe>{}",
            &base[..offset],
            &base[offset..]
        );
        let world = create_world_with_root(&root, &marked);
        let doc: PagedDocument = typst::compile(&world).output.unwrap_or_else(|_| panic!());
        let label = Label::new(typst::utils::PicoStr::intern("probe")).unwrap();
        let location = doc
            .introspector()
            .query_label(label)
            .unwrap()
            .location()
            .unwrap();
        let truth = doc.introspector().position(location).expect("position");

        let world = create_world_with_root(&root, &base);
        let doc: PagedDocument = typst::compile(&world).output.unwrap_or_else(|_| panic!());
        let source = world.source(world.main()).unwrap();
        let ours = find_precise_cursor_position(&doc, &source, offset).unwrap();
        assert_eq!(ours.page, truth.page.get());
        assert!(
            (ours.y - truth.point.y.to_pt()).abs() < 1.0,
            "ours {} vs typst {}",
            ours.y,
            truth.point.y.to_pt()
        );
        let ide = typst_ide::jump_from_cursor(&doc, &source, offset);
        assert!(
            ide.iter()
                .all(|p| p.point.y.to_pt() < truth.point.y.to_pt() - 50.0),
            "typst-ide jumps to the node start, lines above"
        );
    }

    #[test]
    fn layout_lists_every_page_with_its_size() {
        let _guard = preview_test_lock();
        let dir = tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        let res = compile_preview(root.as_deref(), "One\n#pagebreak()\nTwo", &[]);
        assert_eq!(res.page_hashes.len(), 2);
        assert_eq!(res.page_sizes.len(), 2);
        // Default page: A4 (595.28 x 841.89 pt).
        let [w, h] = res.page_sizes[0];
        assert!(
            (w - 595.28).abs() < 0.1 && (h - 841.89).abs() < 0.1,
            "{w} x {h}"
        );
        assert_ne!(res.page_hashes[0], res.page_hashes[1]);
    }

    #[test]
    fn prerendered_pages_are_cached_and_others_are_not_rendered() {
        let _guard = preview_test_lock();
        // Other tests compile the same document and may have cached its pages.
        reset_preview_state();
        let dir = tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        let res = compile_preview(root.as_deref(), "One\n#pagebreak()\nTwo", &[1, 99]);
        let cache = svg_cache().lock().unwrap_or_else(|p| p.into_inner());
        let hashes: Vec<u128> = res
            .page_hashes
            .iter()
            .map(|h| u128::from_str_radix(h, 16).unwrap())
            .collect();
        assert!(cache.contains_key(&hashes[1]), "visible page prerendered");
        assert!(
            !cache.contains_key(&hashes[0]),
            "off-screen page not rendered"
        );
    }

    #[test]
    fn preview_pages_serves_only_pages_of_the_current_layout() {
        let _guard = preview_test_lock();
        let dir = tempdir().unwrap();
        let root = Some(dir.path().to_string_lossy().into_owned());
        let two = "One\n#pagebreak()\nTwo";
        let first = compile_preview(root.as_deref(), two, &[]);

        let pages = preview_pages(&[
            (1, first.page_hashes[1].clone()),
            (0, first.page_hashes[0].clone()),
        ]);
        let indices: Vec<usize> = pages.iter().map(|p| p.index).collect();
        assert_eq!(indices, vec![1, 0]);
        assert!(pages.iter().all(|p| p.svg.starts_with("<svg")));
        assert_eq!(pages[0].hash, first.page_hashes[1]);

        // Stale hash, out-of-range index: nothing.
        assert!(
            preview_pages(&[(0, "0".repeat(32)), (5, first.page_hashes[0].clone())]).is_empty()
        );

        // A newer layout supersedes the old hashes of the pages that changed,
        // unchanged pages keep theirs.
        let second = compile_preview(root.as_deref(), "One\n#pagebreak()\nTwo!", &[]);
        assert_eq!(second.page_hashes[0], first.page_hashes[0]);
        assert!(preview_pages(&[(1, first.page_hashes[1].clone())]).is_empty());
        assert_eq!(
            preview_pages(&[(1, second.page_hashes[1].clone())]).len(),
            1
        );
    }

    // ## Multi-file projects ###################################################

    /// A project `main.typ` + `chapters/intro.typ` (included), in a temp dir.
    fn multi_file_project(intro: &str) -> (tempfile::TempDir, String, String) {
        let dir = tempdir().unwrap();
        fs::create_dir(dir.path().join("chapters")).unwrap();
        fs::write(dir.path().join("chapters/intro.typ"), intro).unwrap();
        let main = "= Main title\nIntro line in main.\n\n#include \"chapters/intro.typ\"\n\n= Conclusion\n";
        fs::write(dir.path().join("main.typ"), main).unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        (dir, root, main.to_owned())
    }

    /// First click on page 1 that resolves to `path`, sweeping the page.
    fn click_into(root: &str, sources: Sources, path: &str) -> Option<ClickResult> {
        for y in (60..400).step_by(4) {
            for x in [75.0, 85.0, 95.0] {
                if let Some(hit) = resolve_click(Some(root), sources, 1, x, y as f64)
                    && hit.path == path
                {
                    return Some(hit);
                }
            }
        }
        None
    }

    #[test]
    fn diagnostics_name_the_file_they_are_in() {
        let _guard = preview_test_lock();
        let (_dir, root, main) =
            multi_file_project("== Intro chapter\nSome text.\n\n#undefined_function()\n");
        let Err(diags) = compile_to_preview_html(Some(&root), &main, None, &[]) else {
            panic!("the included file has an error");
        };
        let d = &diags[0];
        assert_eq!(d.path.as_deref(), Some("chapters/intro.typ"));
        assert_eq!((d.line, d.column), (Some(4), Some(2)));
    }

    #[test]
    fn exported_pdfs_carry_a_creation_date() {
        let _guard = preview_test_lock();
        let (_dir, root, _) = multi_file_project("Fine.\n");
        let pdf = compile_to_pdf(Some(&root), "Hello", &PdfExport::default()).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        let year = chrono::Local::now().format("D:%Y").to_string();
        assert!(text.contains("/CreationDate"), "no creation date");
        assert!(text.contains(&year), "the date is this year's");

        // A date set by the document wins.
        let pdf = compile_to_pdf(
            Some(&root),
            "#set document(date: datetime(year: 2001, month: 2, day: 3))\nHello",
            &PdfExport::default(),
        )
        .unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("D:20010203"));
    }

    #[test]
    fn export_errors_say_where_they_are() {
        let _guard = preview_test_lock();
        let (_dir, root, main) =
            multi_file_project("== Intro chapter\nSome text.\n\n#undefined_function()\n");
        let error = compile_to_pdf(Some(&root), &main, &PdfExport::default())
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("chapters/intro.typ:4:2: "),
            "unexpected message: {error}"
        );
        let error = compile_to_pdf(
            Some(&root),
            Sources {
                main_path: Some("main.typ"),
                main: "#set text(font: \"No Such Font Xyz\")\nHello #nope",
                active: None,
            },
            &PdfExport::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("main.typ:2:8: "),
            "unexpected message: {error}"
        );
        assert!(
            !error.contains("unknown font"),
            "warnings are left out: {error}"
        );
    }

    #[test]
    fn page_lists_read_like_the_typst_cli() {
        let pages = parse_pages(" 1-3, 5 ,8-,").unwrap().unwrap();
        let kept: Vec<usize> = (0..10)
            .filter(|&i| pages.includes_page_index(i))
            .map(|i| i + 1)
            .collect();
        assert_eq!(kept, [1, 2, 3, 5, 8, 9, 10]);
        let first_two = parse_pages("-2").unwrap().unwrap();
        assert!(first_two.includes_page_index(1) && !first_two.includes_page_index(2));

        assert!(parse_pages("").unwrap().is_none());
        assert!(parse_pages(" , ").unwrap().is_none());
        for bad in ["0", "3-1", "a", "-", "1-2-3", "2 3", "1.5"] {
            assert_eq!(
                parse_pages(&format!("1, {bad}")).unwrap_err(),
                PdfExportError::Pages(bad.to_owned()),
                "{bad}"
            );
        }
    }

    /// Text of a PDF export of a three-page document.
    fn exported_text(export: &PdfExport) -> Result<String, PdfExportError> {
        let (_dir, root, _) = multi_file_project("Fine.\n");
        let main = "First page\n#pagebreak()\nSecond page\n#pagebreak()\nThird page";
        let pdf = compile_to_pdf(Some(&root), main, export)?;
        Ok(pdf_extract::extract_text_from_mem(&pdf).unwrap())
    }

    #[test]
    fn a_pdf_keeps_only_the_pages_asked_for() {
        let _guard = preview_test_lock();
        let text = exported_text(&PdfExport {
            pages: "1, 3-".into(),
            ..PdfExport::default()
        })
        .unwrap();
        assert!(text.contains("First page") && text.contains("Third page"));
        assert!(!text.contains("Second page"), "{text}");

        let error = exported_text(&PdfExport {
            pages: "4-".into(),
            ..PdfExport::default()
        })
        .unwrap_err();
        assert_eq!(error, PdfExportError::NoPages(3));

        // An archive standard is met by a part of the pages, an accessible
        // one is not: Typst tags only whole documents.
        let text = exported_text(&PdfExport {
            standards: vec![typst_pdf::PdfStandard::A_2b],
            pages: "2".into(),
        })
        .unwrap();
        assert!(text.contains("Second page") && !text.contains("First page"));
        let error = PdfExport {
            standards: vec![typst_pdf::PdfStandard::Ua_1],
            pages: "2".into(),
        }
        .options()
        .unwrap_err();
        assert_eq!(error, PdfExportError::TaggedPages("PDF/UA-1".into()));
        assert_eq!(standard_name(typst_pdf::PdfStandard::A_2a), "PDF/A-2a");
    }

    #[test]
    fn pdf_standards_are_enforced() {
        let _guard = preview_test_lock();
        let (_dir, root, _) = multi_file_project("Fine.\n");
        let archive = PdfExport {
            standards: vec![typst_pdf::PdfStandard::A_2b],
            ..PdfExport::default()
        };
        let pdf = compile_to_pdf(Some(&root), "Hello", &archive).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("pdfaid:part"));

        // PDF/UA-1 needs a title: Typst says so, with a hint.
        let accessible = PdfExport {
            standards: vec![typst_pdf::PdfStandard::Ua_1],
            ..PdfExport::default()
        };
        let PdfExportError::Document(message) =
            compile_to_pdf(Some(&root), "Hello", &accessible).unwrap_err()
        else {
            panic!("a document error");
        };
        assert!(message.contains("title"), "{message}");
        assert!(message.contains("\n  hint: "), "{message}");
        let titled = "#set document(title: [Report])\n= Report\nHello";
        assert!(compile_to_pdf(Some(&root), titled, &accessible).is_ok());

        // Two archive standards cannot be met together.
        let both = PdfExport {
            standards: vec![typst_pdf::PdfStandard::A_2b, typst_pdf::PdfStandard::A_3b],
            ..PdfExport::default()
        };
        assert!(matches!(
            both.options().unwrap_err(),
            PdfExportError::Standards(_)
        ));
    }

    #[test]
    fn pdf_exports_read_typst_standard_names() {
        let export: PdfExport =
            serde_json::from_str(r#"{"standards": ["a-3u", "ua-1"], "pages": "2-"}"#).unwrap();
        assert_eq!(
            export.standards,
            [typst_pdf::PdfStandard::A_3u, typst_pdf::PdfStandard::Ua_1]
        );
        assert_eq!(
            serde_json::from_str::<PdfExport>("{}").unwrap(),
            PdfExport::default()
        );
    }

    #[test]
    fn warnings_are_reported_with_a_successful_preview() {
        let _guard = preview_test_lock();
        let (_dir, root, _) = multi_file_project("Fine.\n");
        let main = "#set text(font: \"No Such Font Xyz\")\nHello";
        let result = compile_to_preview_html(Some(&root), main, None, &[])
            .unwrap_or_else(|_| panic!("an unknown font is only a warning"));
        let warning = result
            .warnings
            .iter()
            .find(|w| w.message.contains("unknown font family"))
            .expect("the unknown font is reported");
        assert_eq!(warning.severity, "warning");
        assert_eq!(warning.path.as_deref(), Some("main.typ"));
        assert_eq!(warning.line, Some(1));

        let clean = compile_to_preview_html(Some(&root), "Hello", None, &[])
            .unwrap_or_else(|_| panic!("compiles"));
        assert!(clean.warnings.is_empty());
    }

    #[test]
    fn a_failed_preview_lists_errors_before_warnings() {
        let _guard = preview_test_lock();
        let (_dir, root, _) = multi_file_project("Fine.\n");
        let main = "#set text(font: \"No Such Font Xyz\")\nHello #nope";
        let Err(diags) = compile_to_preview_html(Some(&root), main, None, &[]) else {
            panic!("`nope` is undefined");
        };
        assert_eq!(diags[0].severity, "error");
        let first_warning = diags.iter().position(|d| d.severity == "warning");
        let last_error = diags.iter().rposition(|d| d.severity == "error");
        if let (Some(w), Some(e)) = (first_warning, last_error) {
            assert!(e < w, "errors come first");
        }
    }

    #[test]
    fn diagnostics_in_the_main_file_name_it() {
        let _guard = preview_test_lock();
        let (_dir, root, _) = multi_file_project("Fine.\n");
        let sources = Sources {
            main_path: Some("main.typ"),
            main: "Hello #nope",
            active: None,
        };
        let Err(diags) = compile_to_preview_html(Some(&root), sources, None, &[]) else {
            panic!("the main file has an error");
        };
        assert_eq!(diags[0].path.as_deref(), Some("main.typ"));
        assert_eq!(diags[0].line, Some(1));
    }

    #[test]
    fn the_active_file_is_compiled_from_its_unsaved_content() {
        let _guard = preview_test_lock();
        let (_dir, root, main) = multi_file_project("Saved on disk.\n");
        let sources = Sources {
            main_path: Some("main.typ"),
            main: &main,
            active: Some(("chapters/intro.typ", "Typed #undefined_function()")),
        };
        // The disk version compiles, the editor version does not.
        assert!(compile_to_preview_html(Some(&root), &main, None, &[]).is_ok());
        let Err(diags) = compile_to_preview_html(Some(&root), sources, None, &[]) else {
            panic!("the unsaved content must be compiled, not the disk");
        };
        assert_eq!(diags[0].path.as_deref(), Some("chapters/intro.typ"));
        // Dropping the overlay serves the disk again.
        assert!(compile_to_preview_html(Some(&root), &main, None, &[]).is_ok());
    }

    #[test]
    fn clicks_on_included_content_resolve_to_the_included_file() {
        let _guard = preview_test_lock();
        let (_dir, root, main) = multi_file_project("== Intro chapter\nSome text.\n");
        let sources = Sources::main_only(&main);
        compile_to_preview_html(Some(&root), sources, None, &[])
            .ok()
            .expect("compile");
        let hit = click_into(&root, sources, "chapters/intro.typ")
            .expect("the included chapter is rendered on page 1");
        assert!((1..=2).contains(&hit.line), "line {}", hit.line);
        let main_hit = click_into(&root, sources, "main.typ").expect("main text is rendered too");
        assert_eq!(main_hit.path, "main.typ");
    }

    #[test]
    fn the_cursor_of_the_active_file_is_followed_in_the_preview() {
        let _guard = preview_test_lock();
        let (_dir, root, main) = multi_file_project("== Intro chapter\nSome text.\n");
        let intro = "== Intro chapter\nSome text.\n";
        let sources = Sources {
            main_path: Some("main.typ"),
            main: &main,
            active: Some(("chapters/intro.typ", intro)),
        };
        let res = compile_to_preview_html(Some(&root), sources, Some((2, 3)), &[])
            .ok()
            .expect("compile");
        let jump = res
            .jump_pos
            .expect("the cursor in the chapter has a preview position");
        // The chapter comes after the main title and its first line.
        assert!(jump.y > 80.0, "y = {}", jump.y);
        // Without compiling: the same file answers, another one does not.
        let again = preview_jump(Some("chapters/intro.typ"), 2, 3).expect("same file");
        assert_eq!((again.page, again.y), (jump.page, jump.y));
        assert!(preview_jump(Some("main.typ"), 1, 1).is_none());
        assert!(preview_jump(None, 1, 1).is_none());
    }

    #[test]
    fn a_main_file_other_than_main_typ_resolves_its_includes() {
        let _guard = preview_test_lock();
        let (dir, root, _) = multi_file_project("Chapter text.\n");
        fs::create_dir(dir.path().join("report")).unwrap();
        fs::write(dir.path().join("report/part.typ"), "Part text.\n").unwrap();
        // Relative paths are resolved from the main file's directory.
        let sources = Sources {
            main_path: Some("report/report.typ"),
            main: "#include \"part.typ\"\n#include \"/chapters/intro.typ\"",
            active: None,
        };
        let res = compile_to_preview_html(Some(&root), sources, None, &[]);
        assert!(res.is_ok(), "includes relative to report/ must resolve");
    }

    #[test]
    fn the_preview_can_alternate_between_the_main_file_and_a_chapter_alone() {
        let _guard = preview_test_lock();
        let (_dir, root, main) = multi_file_project("Saved on disk.\n");
        let chapter_alone = |content| Sources {
            main_path: Some("chapters/intro.typ"),
            main: content,
            active: None,
        };
        // The chapter alone, with an error typed in the editor.
        let Err(diags) = compile_to_preview_html(
            Some(&root),
            chapter_alone("Typed #undefined_function()"),
            None,
            &[],
        ) else {
            panic!("the chapter's editor content must be compiled");
        };
        assert_eq!(diags[0].path.as_deref(), Some("chapters/intro.typ"));
        // Back to the main file with the fixed chapter: the error is gone.
        let sources = Sources {
            main_path: Some("main.typ"),
            main: &main,
            active: Some(("chapters/intro.typ", "Fixed.")),
        };
        assert!(compile_to_preview_html(Some(&root), sources, None, &[]).is_ok());
        // And the chapter alone again, from the same world.
        assert!(compile_to_preview_html(Some(&root), chapter_alone("Fixed."), None, &[]).is_ok());
    }

    #[test]
    fn main_paths_escaping_the_root_are_rejected() {
        let _guard = preview_test_lock();
        let (_dir, root, _) = multi_file_project("x");
        let sources = Sources {
            main_path: Some("../outside.typ"),
            main: "Hello",
            active: None,
        };
        assert!(compile_to_preview_html(Some(&root), sources, None, &[]).is_err());
        let sources = Sources {
            main_path: None,
            main: "Hello",
            active: Some(("../../etc/x.typ", "Hi")),
        };
        assert!(compile_to_preview_html(Some(&root), sources, None, &[]).is_err());
    }
}
