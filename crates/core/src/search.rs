//! Text search across the files of a project.
//!
//! Only text files a Typst project is written in are searched (sources,
//! bibliographies, data), hidden files and folders are skipped, and symlinks
//! are not followed: the search stays inside the project folder.

use std::path::{Path, PathBuf};

use serde::Serialize;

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
        let rel = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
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
}
