//! Editor assistance from `typst-ide`: autocompletion, hover tooltips and
//! go to definition.
//!
//! They run on the persistent preview world, with the editor sources loaded
//! into it (like [`super::resolve_click`]), so they see the project files,
//! the packages and the fonts the preview uses. The last compiled document,
//! when it was made for the same file, gives the labels for `@` references.
//!
//! Positions cross the boundary as Monaco positions (1-based line, 1-based
//! UTF-16 column).

use serde::Serialize;
use typst::syntax::{Side, Source};
use typst::{World, WorldExt};
use typst_ide::{CompletionKind, Definition, Tooltip};
use typst_ide_world::{project_file_id, project_path_of};
use typst_layout::PagedDocument;

use super::compile::{
    Sources, current_dir, last_document, load_sources, preview_world_cache,
    source_byte_to_line_col, source_pos_to_byte,
};

/// Most completions returned at once: Monaco filters them as the user types,
/// a few hundred are plenty and keep the IPC payload small. Past that (the
/// packages of Typst Universe, the files of a large project), the list says it
/// is incomplete and Monaco asks again as the user types.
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
    /// More completions match the typed text than `items` holds: Monaco must
    /// ask again as the user types instead of filtering this list.
    pub incomplete: bool,
}

/// Whether `label` holds the characters of `typed` in order, case ignored:
/// the completions Monaco may still show for that text (its own matching is
/// stricter, never looser).
fn may_match(label: &str, typed: &str) -> bool {
    let mut label = label.chars().flat_map(char::to_lowercase);
    typed
        .chars()
        .flat_map(char::to_lowercase)
        .all(|wanted| label.any(|c| c == wanted))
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
    f: impl FnOnce(&typst_ide_world::ProjectWorld, Option<&PagedDocument>, &Source, usize) -> T,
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
/// also completes in places where it would stay quiet while typing, such as
/// plain text. With `wait`, the request waits for a running compile instead of
/// giving up.
pub fn complete_at<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    line: u32,
    column: u32,
    explicit: bool,
    wait: bool,
) -> Option<Completions> {
    with_source(
        root,
        sources.into(),
        line,
        column,
        wait,
        |world, document, source, offset| {
            let (from, completions) =
                typst_ide::autocomplete(world, document, source, offset, explicit)?;
            let (line, column) = source_byte_to_line_col(source, from);
            // Only what the typed text may still select is sent, so that the
            // limit drops the completions the user is not after.
            let typed = source.text().get(from..offset).unwrap_or_default();
            let mut matching = completions
                .into_iter()
                .filter(|c| may_match(&c.label, typed));
            let items = matching
                .by_ref()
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
                incomplete: matching.next().is_some(),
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

/// Where a name, a label or an imported file is defined: a range of a
/// project file, in Monaco positions.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct DefinitionTarget {
    /// Project-relative path of the file.
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// Definition of what is at the Monaco position `line:column` of the cursor
/// file: a variable or function (in the file or an imported one), the
/// content of a `@label` reference (from the last compiled document), or the
/// file of an `#import`/`#include` path. `None` for the standard library and
/// for package files, which are not project files.
///
/// Waits for a running compile: the user asked for it (`F12`, Ctrl+click).
pub fn definition_at<'a>(
    root: Option<&str>,
    sources: impl Into<Sources<'a>>,
    line: u32,
    column: u32,
) -> Option<DefinitionTarget> {
    with_source(
        root,
        sources.into(),
        line,
        column,
        true,
        |world, document, source, offset| {
            let definition = typst_ide::definition(world, document, source, offset, Side::After)
                .or_else(|| typst_ide::definition(world, document, source, offset, Side::Before))?;
            let (id, range) = match definition {
                Definition::Span(span) => (span.id()?, world.range(span)?),
                Definition::File(id) => (id, 0..0),
                Definition::Std(_) => return None,
            };
            let path = project_path_of(id)?;
            let target = world.source(id).ok()?;
            let (line, column) = source_byte_to_line_col(&target, range.start);
            let (end_line, end_column) = source_byte_to_line_col(&target, range.end);
            Some(DefinitionTarget {
                path,
                line,
                column,
                end_line,
                end_column,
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
        let result = complete_at(None, Sources::main_only(src), 1, 5, false, false)
            .expect("completions after #tex");
        assert_eq!((result.line, result.column), (1, 2));
        let text = result
            .items
            .iter()
            .find(|c| c.label == "text")
            .expect("text()");
        assert_eq!(text.kind, "func");

        let src = "#text(fi)";
        let result = complete_at(None, Sources::main_only(src), 1, 9, true, true).expect("params");
        assert!(
            result
                .items
                .iter()
                .any(|c| c.label == "fill" && c.kind == "param")
        );
    }

    /// Labels of the completions at `line:column` of `main` in a project
    /// holding `files`, and whether the list is incomplete.
    fn complete_in_project(files: &[&str], main: &str, column: u32) -> (Vec<String>, bool) {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        let root = dir.path().to_string_lossy().into_owned();
        let sources = Sources {
            main_path: Some("main.typ"),
            main,
            active: None,
        };
        let result = complete_at(Some(&root), sources, 1, column, true, true).expect("completions");
        let labels = result.items.into_iter().map(|c| c.label).collect();
        (labels, result.incomplete)
    }

    #[test]
    fn paths_complete_with_the_project_files_of_the_right_kind() {
        let _lock = super::super::preview_test_lock();
        let files = [
            "main.typ",
            "img/photo.png",
            "img/plan.svg",
            "data.csv",
            "notes.txt",
        ];
        let (labels, incomplete) = complete_in_project(&files, "#image(\"\")", 9);
        assert!(
            labels.contains(&"\"img/photo.png\"".to_owned()),
            "{labels:?}"
        );
        assert!(
            labels.contains(&"\"img/plan.svg\"".to_owned()),
            "{labels:?}"
        );
        assert!(
            !labels
                .iter()
                .any(|l| l.contains("data.csv") || l.contains("notes"))
        );
        assert!(!incomplete);

        let (labels, _) = complete_in_project(&files, "#csv(\"\")", 7);
        assert!(labels.contains(&"\"data.csv\"".to_owned()), "{labels:?}");
    }

    #[test]
    fn imports_complete_with_packages_and_long_lists_say_so() {
        let _lock = super::super::preview_test_lock();
        let spec = |text: &str| text.parse().unwrap();
        let mut packages: Vec<typst_ide_world::PackageEntry> = (0..500)
            .map(|i| (spec(&format!("@preview/pkg-{i:03}:1.0.0")), None))
            .collect();
        packages.push((spec("@preview/cetz:0.4.0"), Some("Drawing".into())));
        packages.push((spec("@preview/cetz:0.3.0"), Some("Drawing".into())));
        typst_ide_world::universe::set_packages(packages, true);

        // Every package, one version each: too many for one list.
        let (labels, incomplete) = complete_in_project(&["main.typ"], "#import \"@\"", 11);
        assert_eq!(labels.len(), MAX_COMPLETIONS);
        assert!(incomplete, "Monaco must ask again as the user types");

        // Typing narrows it to what matches, complete again.
        let main = "#import \"@preview/ce\"";
        let (labels, incomplete) = complete_in_project(&["main.typ"], main, 21);
        assert_eq!(labels, ["\"@preview/cetz:0.4.0\""]);
        assert!(!incomplete);

        // After the colon, every version.
        let main = "#import \"@preview/cetz:\"";
        let (labels, _) = complete_in_project(&["main.typ"], main, 24);
        assert!(
            labels.contains(&"\"@preview/cetz:0.3.0\"".to_owned()),
            "{labels:?}"
        );
        typst_ide_world::universe::set_packages(Vec::new(), true);
    }

    #[test]
    fn completions_keep_what_the_typed_text_may_select() {
        assert!(may_match("\"@preview/cetz:0.4.0\"", "\"@pre/cz"));
        assert!(may_match("Text", "tX"));
        assert!(may_match("anything", ""));
        assert!(!may_match("\"@preview/cetz:0.4.0\"", "\"@preview/tab"));
    }

    #[test]
    fn hovers_show_function_docs() {
        let _lock = super::super::preview_test_lock();
        let src = "#text(red)[x]";
        let hover = hover_at(None, Sources::main_only(src), 1, 3).expect("tooltip on text");
        assert!(matches!(hover, HoverInfo::Text(ref t) if !t.is_empty()));
        assert!(hover_at(None, Sources::main_only("plain words"), 1, 3).is_none());
    }

    /// Definition at `line:column` of `main` in a project holding `files`
    /// (path, content), after a preview compile when `compiled`.
    fn definition_in_project(
        files: &[(&str, &str)],
        main: &str,
        line: u32,
        column: u32,
        compiled: bool,
    ) -> Option<DefinitionTarget> {
        let dir = tempfile::tempdir().unwrap();
        for (file, content) in files {
            std::fs::write(dir.path().join(file), content).unwrap();
        }
        let root = dir.path().to_string_lossy().into_owned();
        let sources = Sources {
            main_path: Some("main.typ"),
            main,
            active: None,
        };
        if compiled {
            let compiled = super::super::compile_to_preview_html(Some(&root), sources, None, &[]);
            assert!(compiled.is_ok(), "the document compiles");
        }
        definition_at(Some(&root), sources, line, column)
    }

    fn target(path: &str, start: (u32, u32), end: (u32, u32)) -> Option<DefinitionTarget> {
        Some(DefinitionTarget {
            path: path.into(),
            line: start.0,
            column: start.1,
            end_line: end.0,
            end_column: end.1,
        })
    }

    #[test]
    fn definitions_in_the_same_file() {
        let _lock = super::super::preview_test_lock();
        let main = "#let greet(name) = [Hi #name]\n#greet(\"you\")";
        assert_eq!(
            definition_in_project(&[], main, 2, 3, false),
            target("main.typ", (1, 6), (1, 11)),
            "the function name of its `let`"
        );
        // The parameter, from inside the body.
        assert_eq!(
            definition_in_project(&[], main, 1, 26, false),
            target("main.typ", (1, 12), (1, 16))
        );
    }

    #[test]
    fn definitions_in_imported_and_included_files() {
        let _lock = super::super::preview_test_lock();
        let files = [
            ("utils.typ", "// Helpers\n#let helper = 1"),
            ("chapter.typ", "= Chapter"),
        ];
        let main = "#import \"utils.typ\": helper\n#helper\n#include \"chapter.typ\"";
        assert_eq!(
            definition_in_project(&files, main, 2, 4, false),
            target("utils.typ", (2, 6), (2, 12)),
            "a name imported from another file"
        );
        assert_eq!(
            definition_in_project(&files, main, 3, 14, false),
            target("chapter.typ", (1, 1), (1, 1)),
            "an included file opens at its start"
        );
    }

    #[test]
    fn references_go_to_their_label_once_compiled() {
        let _lock = super::super::preview_test_lock();
        let main = "#set heading(numbering: \"1.\")\n= Intro <intro>\nSee @intro.";
        let found = definition_in_project(&[], main, 3, 7, true).expect("the labelled heading");
        assert_eq!((found.path.as_str(), found.line), ("main.typ", 2));
    }

    #[test]
    fn the_standard_library_has_no_definition_to_open() {
        let _lock = super::super::preview_test_lock();
        assert_eq!(
            definition_in_project(&[], "#text(red)[x]", 1, 3, false),
            None
        );
        assert_eq!(definition_in_project(&[], "plain words", 1, 3, false), None);
    }

    #[test]
    fn plain_text_completes_only_on_request() {
        let _lock = super::super::preview_test_lock();
        let complete = |src: &str, explicit| {
            let column = src.chars().count() as u32 + 1;
            complete_at(None, Sources::main_only(src), 1, column, explicit, true)
                .is_some_and(|c| !c.items.is_empty())
        };
        for src in ["Hello wor", "Fin.", "note:", "a (b", "= Tit", "- item"] {
            assert!(!complete(src, false), "{src}");
            assert!(complete(src, true), "{src}");
        }
        for src in ["#", "#tex", "#text(fi", "#set te", "$al"] {
            assert!(complete(src, false), "{src}");
        }
    }

    #[test]
    fn requests_while_a_compile_runs_give_up_unless_they_wait() {
        let _lock = super::super::preview_test_lock();
        let busy = preview_world_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let src = "#tex";
        assert!(complete_at(None, Sources::main_only(src), 1, 5, false, false).is_none());
        assert!(hover_at(None, Sources::main_only("#text(red)[x]"), 1, 3).is_none());
        // A typed word waits for the compile to end.
        let waiting = std::thread::spawn(|| {
            complete_at(None, Sources::main_only("#tex"), 1, 5, false, true).is_some()
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!waiting.is_finished());
        drop(busy);
        assert!(waiting.join().unwrap());
    }
}
