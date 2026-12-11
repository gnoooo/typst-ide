//! Text search across the files of a project.
//!
//! Only text files a Typst project is written in are searched (sources,
//! bibliographies, data), hidden files and folders are skipped, and symlinks
//! are not followed: the search stays inside the project folder. The same
//! files can have their matches replaced (`replace_in_project`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Extensions of the files searched.
const TEXT_EXTENSIONS: &[&str] = &[
    "typ", "bib", "yml", "yaml", "md", "txt", "csv", "json", "toml", "xml", "tex",
];
/// Larger files are skipped: they are data, not something one edits by hand.
const MAX_FILE_SIZE: u64 = 4 * 1024 * 1024;
/// Characters of the line shown around a match.
const PREVIEW_CONTEXT: usize = 60;

/// A match of the query.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SearchHit {
    /// Project-relative path, `/`-separated.
    pub path: String,
    /// 1-based line.
    pub line: u32,
    /// 1-based UTF-16 column of the match start (Monaco column).
    pub column: u32,
    /// Length of the match in UTF-16 units.
    pub length: u32,
    /// The line around the match, trimmed.
    pub preview: String,
    /// Character range of the match in `preview`.
    pub preview_start: u32,
    pub preview_end: u32,
}

/// Result of a search: the hits (at most `max_hits`) and whether more were
/// found.
#[derive(Serialize, Debug, Clone, Default)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    pub truncated: bool,
}

/// Searches `query` in the project at `root`. Matching is literal; it ignores
/// case unless `case_sensitive`. Files are visited in path order.
pub fn search_project(
    root: &Path,
    query: &str,
    case_sensitive: bool,
    max_hits: usize,
) -> SearchResults {
    let mut results = SearchResults::default();
    if query.is_empty() || query.contains('\n') {
        return results;
    }
    let mut files = Vec::new();
    collect_files(root, &mut files);
    files.sort();
    let needle = fold(query, case_sensitive);

    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue; // not UTF-8, or vanished
        };
        let rel = relative(root, &file);
        for (index, line) in text.lines().enumerate() {
            for (start, end) in find_all(line, &needle, case_sensitive) {
                if results.hits.len() == max_hits {
                    results.truncated = true;
                    return results;
                }
                results.hits.push(hit(&rel, index, line, start, end));
            }
        }
    }
    results
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        // `file_type` does not follow symlinks: they are neither dirs nor files.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            collect_files(&path, out);
        } else if kind.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| TEXT_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
            && entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE_SIZE)
        {
            out.push(path);
        }
    }
}

/// `text` lowercased unless the search is case-sensitive, as a char list:
/// comparing chars keeps byte offsets of `line` valid even when lowercasing
/// changes the UTF-8 length of a character.
fn fold(text: &str, case_sensitive: bool) -> Vec<char> {
    text.chars().map(|c| fold_char(c, case_sensitive)).collect()
}

fn fold_char(c: char, case_sensitive: bool) -> char {
    if case_sensitive {
        c
    } else {
        // Single-char lowercase only (ignores rare multi-char mappings).
        let mut lower = c.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(l), None) => l,
            _ => c,
        }
    }
}

/// Byte ranges of the non-overlapping occurrences of `needle` in `line`.
fn find_all(line: &str, needle: &[char], case_sensitive: bool) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i + needle.len() <= chars.len() {
        let matches = needle
            .iter()
            .enumerate()
            .all(|(k, n)| fold_char(chars[i + k].1, case_sensitive) == *n);
        if matches {
            let start = chars[i].0;
            let end = chars.get(i + needle.len()).map_or(line.len(), |(b, _)| *b);
            found.push((start, end));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    found
}

fn hit(path: &str, index: usize, line: &str, start: usize, end: usize) -> SearchHit {
    let utf16 = |s: &str| s.encode_utf16().count() as u32;
    // Preview: some context before the match, the rest of the line after.
    let before: Vec<char> = line[..start].chars().collect();
    let skip = before.len().saturating_sub(PREVIEW_CONTEXT);
    let lead: String = before[skip..].iter().collect();
    let lead = if skip > 0 {
        format!("…{}", lead.trim_start())
    } else {
        lead.trim_start().to_owned()
    };
    let matched = &line[start..end];
    let tail: String = line[end..].chars().take(PREVIEW_CONTEXT * 2).collect();
    let preview_start = lead.chars().count() as u32;
    let preview_end = preview_start + matched.chars().count() as u32;
    SearchHit {
        path: path.to_owned(),
        line: index as u32 + 1,
        column: utf16(&line[..start]) + 1,
        length: utf16(matched),
        preview: format!("{lead}{matched}{}", tail.trim_end()),
        preview_start,
        preview_end,
    }
}

/// What to replace in one file: every match, or the one match starting at
/// `line`/`column` (1-based, UTF-16 column as in [`SearchHit`]).
#[derive(Deserialize, Debug, Clone)]
pub struct ReplaceTarget {
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub column: Option<u32>,
}

/// A file whose matches were replaced.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ReplacedFile {
    pub path: String,
    pub count: u32,
}

/// A file that could not be written.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ReplaceFailure {
    pub path: String,
    pub error: String,
}

/// Result of a replace: the files changed and the ones that failed.
#[derive(Serialize, Debug, Clone, Default)]
pub struct ReplaceResults {
    pub files: Vec<ReplacedFile>,
    pub failed: Vec<ReplaceFailure>,
}

/// Replaces the matches of `query` (literal, as [`search_project`] finds
/// them) by `replacement` in the `targets` of the project at `root`.
///
/// Matches are found again in the current file content, so a file edited
/// since the search is replaced as it is now. A single-match target whose
/// match moved or vanished changes nothing. Only the files the search
/// visits can be written: other paths are ignored. Line endings are kept.
pub fn replace_in_project(
    root: &Path,
    query: &str,
    replacement: &str,
    case_sensitive: bool,
    targets: &[ReplaceTarget],
) -> ReplaceResults {
    let mut results = ReplaceResults::default();
    if query.is_empty() || query.contains('\n') {
        return results;
    }
    let mut files = Vec::new();
    collect_files(root, &mut files);
    let allowed: BTreeMap<String, PathBuf> = files
        .into_iter()
        .map(|file| (relative(root, &file), file))
        .collect();
    // `None`: every match of the file. `Some(set)`: those matches only.
    let mut wanted: BTreeMap<&str, Option<Vec<(u32, u32)>>> = BTreeMap::new();
    for target in targets {
        if !allowed.contains_key(&target.path) {
            continue;
        }
        let slot = wanted
            .entry(target.path.as_str())
            .or_insert_with(|| Some(Vec::new()));
        match (target.line, target.column, slot.as_mut()) {
            (Some(line), Some(column), Some(list)) => list.push((line, column)),
            (Some(_), Some(_), None) => {}
            _ => *slot = None,
        }
    }
    let needle = fold(query, case_sensitive);

    for (path, only) in wanted {
        let file = &allowed[path];
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let mut out = String::with_capacity(text.len());
        let mut count = 0u32;
        for (index, chunk) in text.split_inclusive('\n').enumerate() {
            let body = chunk.trim_end_matches(['\n', '\r']);
            let ending = &chunk[body.len()..];
            let mut last = 0;
            for (start, end) in find_all(body, &needle, case_sensitive) {
                let column = body[..start].encode_utf16().count() as u32 + 1;
                let take = only
                    .as_ref()
                    .is_none_or(|list| list.contains(&(index as u32 + 1, column)));
                if take {
                    out.push_str(&body[last..start]);
                    out.push_str(replacement);
                    last = end;
                    count += 1;
                }
            }
            out.push_str(&body[last..]);
            out.push_str(ending);
        }
        if count == 0 {
            continue;
        }
        match crate::fs::write_atomic(file, out.as_bytes()) {
            Ok(()) => results.files.push(ReplacedFile {
                path: path.to_owned(),
                count,
            }),
            Err(e) => results.failed.push(ReplaceFailure {
                path: path.to_owned(),
                error: e.to_string(),
            }),
        }
    }
    results
}

/// Project-relative, `/`-separated path of `file`.
fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("main.typ"),
            "= Intro\nHello World, hello again.\n",
        )
        .unwrap();
        fs::create_dir(root.join("chapters")).unwrap();
        fs::write(root.join("chapters/one.typ"), "Été, HELLO.\n").unwrap();
        fs::write(root.join("refs.bib"), "@book{hello2020,}\n").unwrap();
        fs::write(root.join("image.png"), "hello inside a binary").unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join(".git/config.toml"), "hello").unwrap();
        dir
    }

    #[test]
    fn finds_every_occurrence_ignoring_case() {
        let dir = project();
        let results = search_project(dir.path(), "hello", false, 100);
        let found: Vec<_> = results
            .hits
            .iter()
            .map(|h| (h.path.as_str(), h.line, h.column))
            .collect();
        assert_eq!(
            found,
            [
                ("chapters/one.typ", 1, 6),
                ("main.typ", 2, 1),
                ("main.typ", 2, 14),
                ("refs.bib", 1, 7)
            ]
        );
        assert!(!results.truncated);
    }

    #[test]
    fn case_sensitive_search_and_limit() {
        let dir = project();
        let results = search_project(dir.path(), "HELLO", true, 100);
        assert_eq!(results.hits.len(), 1);
        let results = search_project(dir.path(), "hello", false, 2);
        assert_eq!(results.hits.len(), 2);
        assert!(results.truncated);
        assert!(search_project(dir.path(), "", false, 10).hits.is_empty());
    }

    #[test]
    fn columns_count_utf16_and_preview_marks_the_match() {
        let dir = project();
        let hit = &search_project(dir.path(), "été", false, 10).hits[0];
        assert_eq!((hit.column, hit.length), (1, 3));
        let hit = &search_project(dir.path(), "again", false, 10).hits[0];
        let marked: String = hit
            .preview
            .chars()
            .skip(hit.preview_start as usize)
            .take((hit.preview_end - hit.preview_start) as usize)
            .collect();
        assert_eq!(marked, "again");
        assert_eq!(hit.preview, "Hello World, hello again.");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        let dir = project();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.typ"), "hello").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let results = search_project(dir.path(), "hello", false, 100);
        assert!(results.hits.iter().all(|h| !h.path.starts_with("link")));
    }

    fn target(path: &str, at: Option<(u32, u32)>) -> ReplaceTarget {
        ReplaceTarget {
            path: path.into(),
            line: at.map(|a| a.0),
            column: at.map(|a| a.1),
        }
    }

    #[test]
    fn replaces_every_match_of_a_file_keeping_line_endings() {
        let dir = project();
        fs::write(dir.path().join("crlf.typ"), "hello\r\nHello hello\r\n").unwrap();
        let results = replace_in_project(
            dir.path(),
            "hello",
            "bonjour",
            false,
            &[target("crlf.typ", None), target("main.typ", None)],
        );
        assert_eq!(
            results.files,
            [
                ReplacedFile {
                    path: "crlf.typ".into(),
                    count: 3
                },
                ReplacedFile {
                    path: "main.typ".into(),
                    count: 2
                }
            ]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("crlf.typ")).unwrap(),
            "bonjour\r\nbonjour bonjour\r\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("main.typ")).unwrap(),
            "= Intro\nbonjour World, bonjour again.\n"
        );
        // Not targeted: untouched.
        assert!(
            fs::read_to_string(dir.path().join("refs.bib"))
                .unwrap()
                .contains("hello")
        );
    }

    #[test]
    fn replaces_a_single_match_and_skips_a_moved_one() {
        let dir = project();
        let results = replace_in_project(
            dir.path(),
            "hello",
            "X",
            false,
            &[
                target("main.typ", Some((2, 14))),
                target("refs.bib", Some((1, 1))),
            ],
        );
        assert_eq!(
            results.files,
            [ReplacedFile {
                path: "main.typ".into(),
                count: 1
            }]
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("main.typ")).unwrap(),
            "= Intro\nHello World, X again.\n"
        );
    }

    #[test]
    fn replace_ignores_paths_the_search_does_not_visit() {
        let dir = project();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("x.typ"), "hello").unwrap();
        let escape = format!(
            "../{}/x.typ",
            outside.path().file_name().unwrap().to_string_lossy()
        );
        let results = replace_in_project(
            dir.path(),
            "hello",
            "X",
            false,
            &[
                target(".git/config.toml", None),
                target("image.png", None),
                target(&escape, None),
                target("missing.typ", None),
            ],
        );
        assert!(results.files.is_empty() && results.failed.is_empty());
        assert_eq!(
            fs::read_to_string(outside.path().join("x.typ")).unwrap(),
            "hello"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join(".git/config.toml")).unwrap(),
            "hello"
        );
    }
}
