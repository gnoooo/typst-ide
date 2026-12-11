//! Editor assistance from `typst-ide`: autocompletion and hover tooltips.
//!
//! Both run on the persistent preview world, with the editor sources loaded
//! into it (like [`super::resolve_click`]), so they see the project files,
//! the packages and the fonts the preview uses. The last compiled document,
//! when it was made for the same file, gives the labels for `@` references.
//!
//! Positions cross the boundary as Monaco positions (1-based line, 1-based
//! UTF-16 column).

use serde::Serialize;
use typst::World;
use typst::syntax::{Side, Source};
use typst_as_library::project_file_id;
use typst_ide::{CompletionKind, Tooltip};
use typst_layout::PagedDocument;

use super::compile::{
    Sources, current_dir, last_document, load_sources, preview_world_cache,
    source_byte_to_line_col, source_pos_to_byte,
};

/// Most completions returned at once: Monaco filters them as the user types,
/// a few hundred are plenty and keep the IPC payload small.
const MAX_COMPLETIONS: usize = 400;

/// A completion, ready for Monaco.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CompletionItem {
    pub label: String,
    /// `syntax`, `func`, `type`, `param`, `constant`, `path`, `package`,
    /// `label`, `font` or `symbol`.
    pub kind: &'static str,
    /// Text to insert, in Monaco snippet syntax.
    pub insert: String,
    pub detail: Option<String>,
}

/// Completions at a position, and where the text they replace starts.
#[derive(Serialize, Debug, Clone)]
pub struct Completions {
    /// Start of the replaced text (Monaco line).
    pub line: u32,
    /// Start of the replaced text (Monaco UTF-16 column).
    pub column: u32,
    pub items: Vec<CompletionItem>,
}

/// A hover tooltip: Typst code to highlight, or plain text.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum HoverInfo {
    Text(String),
    Code(String),
}

/// Runs `f` on the preview world with `sources` loaded, on the source of the
/// file the cursor is in, at the byte offset of the Monaco position.
///
/// The preview world is busy while a compile runs. Unless `wait`, the request
/// then gives up at once (`None`): a completion list typed past, or a
/// tooltip, is not worth a delay, and the editor asks again on the next key.
fn with_source<T>(
    root: Option<&str>,
    sources: Sources,
    line: u32,
    column: u32,
    wait: bool,
    f: impl FnOnce(&typst_as_library::TypstWrapperWorld, Option<&PagedDocument>, &Source, usize) -> T,
) -> Option<T> {
    let root = root.map(str::to_owned).unwrap_or_else(current_dir);
    let cursor_path = sources.cursor_path();
    // Labels come from the last compiled document of the same file; it may
    // be a few keystrokes old, which is fine for a list of labels.
    let document = last_document()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .filter(|last| last.source_path == cursor_path)
        .map(|last| last.document.clone());

    let cache = preview_world_cache();
    let mut guard = if wait {
        cache.lock().unwrap_or_else(|p| p.into_inner())
    } else {
        match cache.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        }
    };
    load_sources(&mut guard, root, sources).ok()?;
    let (world, _) = guard.as_ref()?;
    let source = world.source(project_file_id(cursor_path).ok()?).ok()?;
    let offset = source_pos_to_byte(&source, line, column);
    Some(f(world, document.as_deref(), &source, offset))
}

/// Completions at the Monaco position `line:column` of the cursor file.
/// `explicit` is true when the user asked for them (Ctrl+Space): Typst then
/// also completes in places where it would stay quiet while typing, and the
/// request waits for a running compile instead of giving up.
pub fn complete_at<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    line: u32,
    column: u32,
    explicit: bool,
) -> Option<Completions> {
    with_source(
        root,
        sources.into(),
        line,
        column,
        explicit,
        |world, document, source, offset| {
            let (from, completions) =
                typst_ide::autocomplete(world, document, source, offset, explicit)?;
            let (line, column) = source_byte_to_line_col(source, from);
            let items = completions
                .into_iter()
                .take(MAX_COMPLETIONS)
                .map(|c| CompletionItem {
                    insert: to_monaco_snippet(c.apply.as_deref().unwrap_or(&c.label)),
                    label: c.label.into(),
                    kind: kind_name(&c.kind),
                    detail: c.detail.map(Into::into),
                })
                .collect();
            Some(Completions {
                line,
                column,
                items,
            })
        },
    )
    .flatten()
}

/// Tooltip for the Monaco position `line:column` of the cursor file. None
/// while a compile runs.
pub fn hover_at<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    line: u32,
    column: u32,
) -> Option<HoverInfo> {
    with_source(
        root,
        sources.into(),
        line,
        column,
        false,
        |world, document, source, offset| {
            // Monaco hovers the character after the mouse position.
            let tooltip = typst_ide::tooltip(world, document, source, offset, Side::After)
                .or_else(|| typst_ide::tooltip(world, document, source, offset, Side::Before))?;
            Some(match tooltip {
                Tooltip::Text(text) => HoverInfo::Text(text.into()),
                Tooltip::Code(code) => HoverInfo::Code(code.into()),
            })
        },
    )
    .flatten()
}

fn kind_name(kind: &CompletionKind) -> &'static str {
    match kind {
        CompletionKind::Syntax => "syntax",
        CompletionKind::Func => "func",
        CompletionKind::Type => "type",
        CompletionKind::Param => "param",
        CompletionKind::Constant => "constant",
        CompletionKind::Path => "path",
        CompletionKind::Package => "package",
        CompletionKind::Label => "label",
        CompletionKind::Font => "font",
        CompletionKind::Symbol(_) => "symbol",
    }
}

/// Converts a Typst completion (`${}` and `${name}` placeholders, everything
/// else literal) to Monaco snippet syntax: numbered tab stops, `$`, `}` and
/// `\` escaped in the literal text. The last placeholder is not `$0`: Monaco
/// puts the cursor after the snippet once all stops are visited.
fn to_monaco_snippet(apply: &str) -> String {
    let mut out = String::with_capacity(apply.len() + 8);
    let mut stop = 0;
    let mut rest = apply;
    while let Some(start) = rest.find("${") {
        let Some(len) = rest[start + 2..].find('}') else {
            break;
        };
        escape_snippet_text(&rest[..start], &mut out);
        stop += 1;
        let name = &rest[start + 2..start + 2 + len];
        if name.is_empty() {
            out.push_str(&format!("${stop}"));
        } else {
            out.push_str(&format!("${{{stop}:"));
            escape_snippet_text(name, &mut out);
            out.push('}');
        }
        rest = &rest[start + 3 + len..];
    }
    escape_snippet_text(rest, &mut out);
    out
}

fn escape_snippet_text(text: &str, out: &mut String) {
    for ch in text.chars() {
        if matches!(ch, '$' | '}' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_get_numbered_tab_stops() {
        assert_eq!(to_monaco_snippet("image(${})"), "image($1)");
        assert_eq!(
            to_monaco_snippet("table(columns: ${n}, ${})"),
            "table(columns: ${1:n}, $2)"
        );
        assert_eq!(to_monaco_snippet("plain"), "plain");
    }

    #[test]
    fn snippet_literals_are_escaped() {
        assert_eq!(to_monaco_snippet("$${x}$"), "\\$${1:x}\\$");
        assert_eq!(to_monaco_snippet("a\\b}"), "a\\\\b\\}");
        assert_eq!(to_monaco_snippet("${unclosed"), "\\${unclosed");
    }

    #[test]
    fn completes_functions_and_parameters() {
        let _lock = super::super::preview_test_lock();
        let src = "#tex";
        let result = complete_at(None, Sources::main_only(src), 1, 5, false)
            .expect("completions after #tex");
        assert_eq!((result.line, result.column), (1, 2));
        let text = result
            .items
            .iter()
            .find(|c| c.label == "text")
            .expect("text()");
        assert_eq!(text.kind, "func");

        let src = "#text(fi)";
        let result = complete_at(None, Sources::main_only(src), 1, 9, true).expect("params");
        assert!(
            result
                .items
                .iter()
                .any(|c| c.label == "fill" && c.kind == "param")
        );
    }

    #[test]
    fn hovers_show_function_docs() {
        let _lock = super::super::preview_test_lock();
        let src = "#text(red)[x]";
        let hover = hover_at(None, Sources::main_only(src), 1, 3).expect("tooltip on text");
        assert!(matches!(hover, HoverInfo::Text(ref t) if !t.is_empty()));
        assert!(hover_at(None, Sources::main_only("plain words"), 1, 3).is_none());
    }

    #[test]
    fn requests_while_a_compile_runs_give_up_unless_explicit() {
        let _lock = super::super::preview_test_lock();
        let busy = preview_world_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let src = "#tex";
        assert!(complete_at(None, Sources::main_only(src), 1, 5, false).is_none());
        assert!(hover_at(None, Sources::main_only("#text(red)[x]"), 1, 3).is_none());
        // Ctrl+Space waits for the compile to end.
        let explicit = std::thread::spawn(|| {
            complete_at(None, Sources::main_only("#tex"), 1, 5, true).is_some()
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!explicit.is_finished());
        drop(busy);
        assert!(explicit.join().unwrap());
    }
}
