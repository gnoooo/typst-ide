use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt::Write as FmtWrite,
    fs::{self, OpenOptions, read_dir},
    io::{Error, ErrorKind, Result, Write as IoWrite},
    sync::{Mutex, MutexGuard},
};

use crate::fs::write_atomic;

/// Serialises the whole read-check-write window of the mutating functions in
/// this module. Reading, parsing, splicing and writing a `.bib` file is not
/// atomic; without this lock two edits started in the same process (two
/// windows, a form and a list refresh, ...) can silently drop one another.
static BIB_LOCK: Mutex<()> = Mutex::new(());

fn bib_lock() -> MutexGuard<'static, ()> {
    BIB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BibEntry {
    pub entry_type: String,
    pub cite_key: String,
    pub data: HashMap<String, String>,
}

/// Byte range of one field inside the file: from the first byte of the field
/// name through the last byte of its value (the separating comma is not part
/// of the range).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FieldSpan {
    start: usize,
    end: usize,
}

/// An entry together with its byte range `[start, end)` in the file (`end`
/// points just past the closing `}`) and the byte ranges of its fields.
#[derive(Debug)]
struct EntrySpan {
    entry: BibEntry,
    start: usize,
    end: usize,
    /// Fields in file order, with their byte ranges. Duplicated names are
    /// kept so that a delete can tell whether a field remains afterwards.
    fields: Vec<(String, FieldSpan)>,
}

impl EntrySpan {
    /// Byte ranges of every occurrence of `key`. BibTeX field names are
    /// case-insensitive, so `Title` and `title` denote the same field.
    fn field_spans(&self, key: &str) -> Vec<FieldSpan> {
        self.fields
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, span)| *span)
            .collect()
    }

    /// Byte range of the last occurrence of `key` (the one whose value wins in
    /// `data`, since the parser inserts fields in file order).
    #[cfg(test)]
    fn field_span(&self, key: &str) -> Option<FieldSpan> {
        self.field_spans(key).last().copied()
    }
}

fn is_ws(byte: u8) -> bool {
    byte.is_ascii_whitespace()
}

fn skip_ws(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && is_ws(bytes[index]) {
        index += 1;
    }
    index
}

fn skip_line(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index] != b'\n' {
        index += 1;
    }
    index
}

/// Skips whitespace and `%` line comments. `%` only starts a comment outside
/// a value; between fields (and after the cite key) BibTeX accepts one.
fn skip_ws_and_comments(bytes: &[u8], mut index: usize) -> usize {
    loop {
        index = skip_ws(bytes, index);
        if index < bytes.len() && bytes[index] == b'%' {
            index = skip_line(bytes, index);
        } else {
            return index;
        }
    }
}

/// Bytes accepted in an entry type or a field name while parsing. Entry types
/// such as `online` and field names such as `date-modified` are covered.
fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

/// Bytes that can appear in a field name while parsing. Slightly more lenient
/// than the write-side validation so that hand-written files keep working.
fn is_field_name_byte(byte: u8) -> bool {
    !is_ws(byte) && !matches!(byte, b'=' | b',' | b'}' | b'{' | b'"' | b'%')
}

/// What to do after seeing an `@` at the top level.
enum AtResult {
    /// A normal entry was parsed; scanning resumes after its closing `}`.
    Entry(EntrySpan),
    /// A block that must never surface as an entry (`@string`, `@comment`,
    /// `@preamble`) was consumed; scanning resumes at the given byte offset.
    Skipped(usize),
    /// The `@` does not start an entry; scanning resumes at the next byte.
    NotAnEntry,
}

/// Parses a `.bib` file with a byte-offset scanner instead of a line-based
/// reader.
///
/// * `@` starts an entry at any position of a line, outside `%` line comments.
/// * `@string`, `@comment` and `@preamble` (case-insensitive) are skipped and
///   never returned.
/// * Values are accepted in all three BibTeX forms: `{...}` (balanced braces,
///   possibly spanning lines), `"..."` (possibly spanning lines, braces inside
///   it count for the brace depth) and bare tokens (until `,` or `}`).
/// * Each entry records its byte range and each field its own byte range, so
///   mutations never have to guess where a multi-line value ends.
///
/// Malformed fields are skipped up to the next top-level comma or closing
/// brace instead of aborting the whole file.
fn parse_entries(content: &str) -> Vec<EntrySpan> {
    let bytes = content.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            b'%' => index = skip_line(bytes, index),
            b'@' => match parse_at(bytes, index) {
                AtResult::Entry(mut span) => {
                    // An immediately following comma (the common `},\n` layout)
                    // belongs to the entry: replacing/deleting it then consumes
                    // that separator too instead of leaving a stray comma.
                    if bytes.get(span.end) == Some(&b',') {
                        span.end += 1;
                    }
                    index = span.end;
                    spans.push(span);
                }
                AtResult::Skipped(next) => index = next,
                AtResult::NotAnEntry => index += 1,
            },
            _ => index += 1,
        }
    }

    spans
}

fn parse_at(bytes: &[u8], at: usize) -> AtResult {
    let mut index = at + 1;
    let type_start = index;
    while index < bytes.len() && is_name_byte(bytes[index]) {
        index += 1;
    }
    if index == type_start {
        return AtResult::NotAnEntry;
    }
    let type_bytes = &bytes[type_start..index];
    let after_type = index;

    // `@comment` is used for arbitrary prose: tolerate unbalanced braces by
    // resynchronising on the next `@` at brace depth zero (or EOF).
    if type_bytes.eq_ignore_ascii_case(b"comment") {
        return AtResult::Skipped(resync_next_at(bytes, after_type));
    }

    index = skip_ws(bytes, index);
    if index >= bytes.len() || bytes[index] != b'{' {
        return AtResult::NotAnEntry;
    }

    if type_bytes.eq_ignore_ascii_case(b"string") || type_bytes.eq_ignore_ascii_case(b"preamble") {
        let next =
            skip_braced_block(bytes, index).unwrap_or_else(|| resync_next_at(bytes, index + 1));
        return AtResult::Skipped(next);
    }

    let entry_type = String::from_utf8_lossy(type_bytes).into_owned();
    parse_entry(bytes, at, entry_type, index)
}

/// Consumes a balanced `{...}` group starting at `open` and returns the offset
/// just after its closing `}`. Returns `None` when the group is unterminated.
///
/// Quoted strings and backslash escapes are honoured the same way Typst's
/// BibLaTeX parser does it: a `}` inside `"..."` or a `\}` does not close the
/// block (an `@string` value such as `"a}b"` is legal).
fn skip_braced_block(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut in_quote = false;
    let mut index = open + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 1, // the next byte is escaped
            b'"' => in_quote = !in_quote,
            b'{' if !in_quote => depth += 1,
            b'}' if !in_quote => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Finds the next `@` at brace depth zero, used to recover from a skipped
/// block whose braces are unbalanced. `%` line comments and backslash escapes
/// are ignored at depth zero. Returns `bytes.len()` when no such `@` exists.
fn resync_next_at(bytes: &[u8], from: usize) -> usize {
    let mut depth = 0usize;
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 1, // the next byte is escaped
            b'%' if depth == 0 => index = skip_line(bytes, index),
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b'@' if depth == 0 => return index,
            _ => {}
        }
        index += 1;
    }
    bytes.len()
}

fn parse_entry(bytes: &[u8], at: usize, entry_type: String, open: usize) -> AtResult {
    let len = bytes.len();
    let mut index = skip_ws(bytes, open + 1);

    // The cite key runs up to the first `,` or `}`.
    let key_start = index;
    while index < len && bytes[index] != b',' && bytes[index] != b'}' {
        index += 1;
    }
    if index >= len {
        return AtResult::NotAnEntry;
    }
    let cite_key = String::from_utf8_lossy(&bytes[key_start..index])
        .trim()
        .to_string();

    let mut entry = BibEntry {
        entry_type,
        cite_key,
        data: HashMap::new(),
    };
    let mut fields: Vec<(String, FieldSpan)> = Vec::new();

    if bytes[index] == b'}' {
        let end = index + 1;
        return AtResult::Entry(EntrySpan {
            entry,
            start: at,
            end,
            fields,
        });
    }

    index += 1; // the comma after the cite key

    loop {
        // BibTeX allows a `%` comment after the cite key and after the comma
        // of a field; skipping it here keeps the next field from being
        // mistaken for the remainder of a malformed one.
        index = skip_ws_and_comments(bytes, index);
        while index < len && bytes[index] == b',' {
            index = skip_ws_and_comments(bytes, index + 1);
        }
        if index >= len {
            return AtResult::NotAnEntry;
        }
        if bytes[index] == b'}' {
            let end = index + 1;
            return AtResult::Entry(EntrySpan {
                entry,
                start: at,
                end,
                fields,
            });
        }

        let name_start = index;
        while index < len && is_field_name_byte(bytes[index]) {
            index += 1;
        }
        let name_end = index;
        index = skip_ws(bytes, index);

        // Where to resume scanning if this field turns out to be malformed.
        let mut resync_from = index;
        let parsed = if name_end > name_start && index < len && bytes[index] == b'=' {
            let name = String::from_utf8_lossy(&bytes[name_start..name_end]).into_owned();
            let value_start = skip_ws(bytes, index + 1);
            resync_from = value_start;
            parse_value(bytes, value_start).map(|(value, value_end)| (name, value, value_end))
        } else {
            None
        };

        let Some((name, value, value_end)) = parsed else {
            match resync_action(bytes, resync_from) {
                FieldAction::NextField(next) => {
                    index = next;
                    continue;
                }
                FieldAction::EndEntry(end) => {
                    return AtResult::Entry(EntrySpan {
                        entry,
                        start: at,
                        end,
                        fields,
                    });
                }
                FieldAction::DropEntry => return AtResult::NotAnEntry,
            }
        };

        entry.data.insert(name.to_ascii_lowercase(), value);
        fields.push((
            name,
            FieldSpan {
                start: name_start,
                end: value_end,
            },
        ));

        index = skip_ws_and_comments(bytes, value_end);
        if index >= len {
            return AtResult::NotAnEntry;
        }
        match bytes[index] {
            b',' => index += 1,
            b'}' => {
                let end = index + 1;
                return AtResult::Entry(EntrySpan {
                    entry,
                    start: at,
                    end,
                    fields,
                });
            }
            _ => match resync_action(bytes, index) {
                FieldAction::NextField(next) => index = next,
                FieldAction::EndEntry(end) => {
                    return AtResult::Entry(EntrySpan {
                        entry,
                        start: at,
                        end,
                        fields,
                    });
                }
                FieldAction::DropEntry => return AtResult::NotAnEntry,
            },
        }
    }
}

/// Parses one element of a field value: `{...}`, `"..."` or a bare token
/// (a number or an `@string` macro name). Returns the decoded text and the
/// offset just past the element.
///
/// Backslash escapes are handled the way Typst's BibLaTeX parser handles
/// them: a `\\` protects the next byte, so `\{`, `\}` and `\"` do not
/// change the brace depth or terminate a quoted value.
fn parse_value_element(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let len = bytes.len();
    match *bytes.get(start)? {
        b'{' => {
            let mut depth = 1usize;
            let mut index = start + 1;
            while index < len {
                match bytes[index] {
                    b'\\' => {
                        index += 2; // the escaped byte cannot open or close
                        continue;
                    }
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            // Outer braces are stripped; nested ones are part
                            // of the value and round-trip through the writer.
                            let value =
                                String::from_utf8_lossy(&bytes[start + 1..index]).into_owned();
                            return Some((value, index + 1));
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            None
        }
        b'"' => {
            let mut depth = 0usize;
            let mut raw = Vec::new();
            let mut index = start + 1;
            while index < len {
                match bytes[index] {
                    b'\\' => {
                        // Escapes are kept verbatim: the app stores the value
                        // as written, and `\"` must not close the string.
                        raw.push(b'\\');
                        if index + 1 < len {
                            raw.push(bytes[index + 1]);
                        }
                        index += 2;
                    }
                    b'{' => {
                        depth += 1;
                        raw.push(b'{');
                        index += 1;
                    }
                    b'}' => {
                        // Lenient on purpose: a hand-edited quoted value with a
                        // stray `}` must not invalidate the whole file.
                        depth = depth.saturating_sub(1);
                        raw.push(b'}');
                        index += 1;
                    }
                    b'"' if depth == 0 => {
                        if index + 1 < len && bytes[index + 1] == b'"' {
                            // Legacy encoding: `""` stood for one literal `"`.
                            raw.push(b'"');
                            raw.push(b'"');
                            index += 2;
                        } else {
                            return Some((decode_quoted_value(&raw), index + 1));
                        }
                    }
                    byte => {
                        raw.push(byte);
                        index += 1;
                    }
                }
            }
            None
        }
        _ => {
            // Bare token: runs until the next separator, comment or `#`.
            let mut index = start;
            while index < len && !matches!(bytes[index], b',' | b'}' | b'#' | b'%') {
                index += 1;
            }
            if index >= len || index == start {
                return None;
            }
            let value = String::from_utf8_lossy(&bytes[start..index])
                .trim()
                .to_string();
            if value.is_empty() {
                return None;
            }
            Some((value, index))
        }
    }
}

/// Parses one field value and returns it decoded together with the offset just
/// past it. `None` means the value is malformed (unterminated).
///
/// BibTeX concatenates value elements with `#` (`"a" # macro # {b}`); the
/// parts are joined without a separator, exactly like BibTeX/BibLaTeX do.
fn parse_value(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let (mut value, mut index) = parse_value_element(bytes, start)?;
    loop {
        let hash = skip_ws(bytes, index);
        if hash >= bytes.len() || bytes[hash] != b'#' {
            return Some((value, index));
        }
        let element_start = skip_ws(bytes, hash + 1);
        let (part, part_end) = parse_value_element(bytes, element_start)?;
        value.push_str(&part);
        index = part_end;
    }
}

/// Decodes the body of a quoted value. Files written by the old writer doubled
/// every `"` (`""`); quoted values can also protect a quote with braces
/// (`{"}`). Both legacy forms decode to a single quote. New output is always
/// brace-delimited and never contains either sequence.
fn decode_quoted_value(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw)
        .replace("{\"}", "\"")
        .replace("\"\"", "\"")
        .trim()
        .to_string()
}

enum Resync {
    Comma(usize),
    CloseBrace(usize),
    Eof,
}

/// Scans forward from a malformed field to the next top-level comma or closing
/// brace, skipping over braces, quoted strings and backslash escapes.
fn resync_field(bytes: &[u8], from: usize) -> Resync {
    let mut depth = 0usize;
    let mut in_quote = false;
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' if depth > 0 || in_quote => index += 1, // the next byte is escaped
            b'"' if depth == 0 => in_quote = !in_quote,
            b'{' => depth += 1,
            b'}' if depth == 0 && !in_quote => return Resync::CloseBrace(index),
            b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 && !in_quote => return Resync::Comma(index),
            b'%' if depth == 0 && !in_quote => index = skip_line(bytes, index),
            _ => {}
        }
        index += 1;
    }
    Resync::Eof
}

enum FieldAction {
    NextField(usize),
    EndEntry(usize),
    DropEntry,
}

fn resync_action(bytes: &[u8], from: usize) -> FieldAction {
    match resync_field(bytes, from) {
        Resync::Comma(comma) => FieldAction::NextField(comma + 1),
        Resync::CloseBrace(close) => FieldAction::EndEntry(close + 1),
        Resync::Eof => FieldAction::DropEntry,
    }
}

pub fn create_bib_file_if_missing(filepath: &str) -> Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(filepath);

    match file {
        Ok(_) => println!("Fichier créé : {}", filepath),
        Err(ref e) if e.kind() == ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }

    Ok(())
}

pub fn parse_bib_file(path: &str) -> Result<Vec<BibEntry>> {
    let content = fs::read_to_string(path)?;
    Ok(parse_entries(&content)
        .into_iter()
        .map(|span| span.entry)
        .collect())
}

fn invalid_input(message: String) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

fn is_cite_key_char(ch: char) -> bool {
    // BibLaTeX/biber allow non-ASCII letters in cite keys (and Typst's parser
    // accepts any character except ',', '}' and whitespace).
    ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':' | '/' | '+')
}

fn validate_cite_key(cite_key: &str) -> Result<()> {
    if cite_key.is_empty() {
        return Err(invalid_input(
            "Invalid cite key: the cite key must not be empty".to_string(),
        ));
    }
    if let Some(bad) = cite_key.chars().find(|ch| !is_cite_key_char(*ch)) {
        return Err(invalid_input(format!(
            "Invalid cite key {cite_key:?}: character {bad:?} is not allowed \
             (letters, digits and '-_.:/+' only)"
        )));
    }
    Ok(())
}

fn validate_entry_type(entry_type: &str) -> Result<()> {
    if entry_type.is_empty() {
        return Err(invalid_input(
            "Invalid entry type: the entry type must not be empty".to_string(),
        ));
    }
    if let Some(bad) = entry_type
        .chars()
        .find(|ch| !(ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_'))
    {
        return Err(invalid_input(format!(
            "Invalid entry type {entry_type:?}: character {bad:?} is not allowed \
             (ASCII letters, digits, '-' and '_' only)"
        )));
    }
    Ok(())
}

fn validate_field_name(field_name: &str) -> Result<()> {
    if field_name.is_empty() {
        return Err(invalid_input(
            "Invalid field name: the field name must not be empty".to_string(),
        ));
    }
    if let Some(bad) = field_name
        .chars()
        .find(|ch| !(ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_'))
    {
        return Err(invalid_input(format!(
            "Invalid field name {field_name:?}: character {bad:?} is not allowed \
             (ASCII letters, digits, '-' and '_' only)"
        )));
    }
    Ok(())
}

/// Prepares a value for a brace-delimited BibTeX field.
///
/// `"` needs no escaping inside braces, and backslash escapes are kept
/// verbatim because Typst's parser honours them: `\{`, `\}` and `\"` are valid
/// inside a braced value. Unescaped braces must balance, otherwise the value
/// would break the file. CR/LF are replaced with spaces because the editor
/// edits one field on a single line.
fn encode_value(field_name: &str, value: &str) -> Result<String> {
    let mut encoded = String::with_capacity(value.len());
    let mut depth = 0usize;
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                encoded.push('\\');
                match chars.next() {
                    // A trailing backslash would escape the closing brace of
                    // the value and make the whole file unparsable.
                    None => {
                        return Err(invalid_input(format!(
                            "Invalid value for field {field_name:?}: a trailing backslash \
                             would escape the closing brace in {value:?}"
                        )));
                    }
                    // The escaped brace does not count for the balance.
                    Some(escaped) if escaped == '\r' || escaped == '\n' => encoded.push(' '),
                    Some(escaped) => encoded.push(escaped),
                }
            }
            '{' => {
                depth += 1;
                encoded.push(ch);
            }
            '}' => {
                if depth == 0 {
                    return Err(invalid_input(format!(
                        "Invalid value for field {field_name:?}: unbalanced '}}' in {value:?}"
                    )));
                }
                depth -= 1;
                encoded.push(ch);
            }
            '\r' | '\n' => encoded.push(' '),
            _ => encoded.push(ch),
        }
    }
    if depth != 0 {
        return Err(invalid_input(format!(
            "Invalid value for field {field_name:?}: unbalanced '{{' in {value:?}"
        )));
    }
    Ok(encoded)
}

/// Builds the textual representation of one entry.
///
/// Values are brace-delimited (`key = {value}`): unlike the old
/// quote-doubling encoding this is valid BibLaTeX/BibTeX and a literal `"`
/// needs no escaping. Balanced nested braces are preserved. Invalid entry
/// types, cite keys and field names are rejected with `InvalidInput` so they
/// cannot corrupt the file.
pub fn build_bib_entry(entry_type: &str, cite_key: &str, json: &Value) -> Result<String> {
    validate_entry_type(entry_type)?;
    validate_cite_key(cite_key)?;

    let mut entry = String::new();
    writeln!(entry, "@{entry_type}{{{cite_key},").unwrap();

    if let Value::Object(map) = json {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        for key in keys {
            let value_str = match &map[key] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue, // ignore whatever it is
            };
            validate_field_name(key)?;
            let encoded = encode_value(key, &value_str)?;
            writeln!(entry, "\t{key} = {{{encoded}}},").unwrap();
        }
    }

    entry.push_str("}\n");
    Ok(entry)
}

/// Guards the read-modify-write window of the rewriting functions: if the
/// file changed on disk (a save from the user's editor) between our read
/// and our write, fail loudly instead of silently discarding that edit.
fn ensure_unchanged(filepath: &str, before: &fs::Metadata) -> Result<()> {
    let now = fs::metadata(filepath)
        .map_err(|e| Error::other(format!("Cannot re-stat {filepath}: {e}")))?;
    let unchanged = now.len() == before.len() && now.modified().ok() == before.modified().ok();
    if unchanged {
        Ok(())
    } else {
        Err(Error::other("File changed on disk, reload and retry"))
    }
}

pub fn add_entry_to_bib(
    filepath: &str,
    entry_type: &str,
    cite_key: &str,
    json: &Value,
) -> Result<()> {
    // Validate before touching the file: an invalid key or value must leave
    // the file byte-for-byte untouched.
    let entry_text = build_bib_entry(entry_type, cite_key, json)?;

    let _guard = bib_lock();
    let before = fs::metadata(filepath)?;
    let content = fs::read_to_string(filepath)?;

    if parse_entries(&content)
        .iter()
        .any(|span| span.entry.cite_key == cite_key)
    {
        return Err(Error::other("Entry already exists"));
    }

    ensure_unchanged(filepath, &before)?;

    // A file whose last entry has no trailing newline would otherwise merge
    // with the new `@entry` line.
    let mut payload = String::new();
    if !content.is_empty() && !content.ends_with('\n') {
        payload.push('\n');
    }
    payload.push_str(&entry_text);

    let mut file = OpenOptions::new().append(true).open(filepath)?;
    file.write_all(payload.as_bytes())?;

    Ok(())
}

pub fn get_all_bibs(projectpath: &str) -> Result<Vec<String>> {
    let mut files = Vec::new();

    for entry in read_dir(projectpath)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_file()
            && let Some(file_ext) = path.extension().and_then(|e| e.to_str())
            && file_ext == "bib"
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
        {
            files.push(name.to_string());
        }
    }

    Ok(files)
}

/// Byte range removed when an entry is deleted: the entry itself plus one
/// following newline when there is one (so no empty line is left behind).
fn entry_removal_range(content: &str, span: &EntrySpan) -> (usize, usize) {
    let bytes = content.as_bytes();
    let mut end = span.end;
    if bytes[end..].starts_with(b"\r\n") {
        end += 2;
    } else if bytes[end..].starts_with(b"\n") {
        end += 1;
    }
    (span.start, end)
}

/// Byte range removed when a single field is deleted: the field's own bytes,
/// its trailing comma and, when the field starts its line, the indentation
/// before it and the newline after it. This removes every line of a
/// multi-line value without leaving a whitespace-only line behind.
fn field_removal_range(content: &str, entry_start: usize, field: FieldSpan) -> (usize, usize) {
    let bytes = content.as_bytes();
    let mut start = field.start;

    let mut line_start = start;
    while line_start > entry_start && matches!(bytes[line_start - 1], b' ' | b'\t') {
        line_start -= 1;
    }
    let starts_line = line_start == 0 || bytes[line_start - 1] == b'\n';
    if starts_line {
        start = line_start;
    }

    let mut end = field.end;
    while end < bytes.len() && matches!(bytes[end], b' ' | b'\t') {
        end += 1;
    }
    if end < bytes.len() && bytes[end] == b',' {
        end += 1;
        while end < bytes.len() && matches!(bytes[end], b' ' | b'\t') {
            end += 1;
        }
    }
    if starts_line {
        let newline_len = if bytes[end..].starts_with(b"\r\n") {
            2
        } else if bytes[end..].starts_with(b"\n") {
            1
        } else {
            0
        };
        end += newline_len;
    }

    (start, end)
}

/// Locates the entry with the given cite key and replaces its exact byte range
/// with the entry built from `entry` (from the sources form).
///
/// Everything outside the entry's own bytes is preserved as-is, including
/// multi-line values of other entries and arbitrary surrounding text.
pub fn replace_whole_bib_source(filepath: &str, old_cite_key: &str, entry: &Value) -> Result<()> {
    let _guard = bib_lock();
    let before = fs::metadata(filepath)?;
    let content = fs::read_to_string(filepath)?;
    let spans = parse_entries(&content);

    let span = spans
        .iter()
        .find(|s| s.entry.cite_key == old_cite_key)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "Entry not found"))?;

    let new_entry_type = entry
        .get("entry_type")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let new_cite_key = entry.get("cite_key").and_then(|v| v.as_str()).unwrap_or("");

    // refuse to create a duplicate cite key
    if new_cite_key != old_cite_key && spans.iter().any(|s| s.entry.cite_key == new_cite_key) {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            "Cite key already exists",
        ));
    }

    let new_data = entry.get("data").cloned().unwrap_or(Value::Null);
    let new_entry_text = build_bib_entry(new_entry_type, new_cite_key, &new_data)?;

    let (start, end) = entry_removal_range(&content, span);
    let mut out = String::with_capacity(content.len() + new_entry_text.len());
    out.push_str(&content[..start]);
    out.push_str(&new_entry_text);
    out.push_str(&content[end..]);

    ensure_unchanged(filepath, &before)?;
    write_atomic(filepath, out.as_bytes())?;
    Ok(())
}

/// Removes the entry with the given cite key from the file.
pub fn delete_whole_bib_source(filepath: &str, cite_key_to_delete: &str) -> Result<()> {
    let _guard = bib_lock();
    let before = fs::metadata(filepath)?;
    let content = fs::read_to_string(filepath)?;
    let spans = parse_entries(&content);

    let Some(span) = spans
        .iter()
        .find(|s| s.entry.cite_key == cite_key_to_delete)
    else {
        return Ok(());
    };

    let (start, end) = entry_removal_range(&content, span);
    let mut out = String::with_capacity(content.len() - (end - start));
    out.push_str(&content[..start]);
    out.push_str(&content[end..]);

    ensure_unchanged(filepath, &before)?;
    write_atomic(filepath, out.as_bytes())?;
    Ok(())
}

/// Removes a single field from the entry with the given cite key.
/// If the entry has no field left, the whole entry is removed.
pub fn delete_bib_source_value(
    filepath: &str,
    cite_key_to_edit: &str,
    key_to_delete: &str,
) -> Result<()> {
    let _guard = bib_lock();
    let before = fs::metadata(filepath)?;
    let content = fs::read_to_string(filepath)?;
    let spans = parse_entries(&content);

    let Some(span) = spans.iter().find(|s| s.entry.cite_key == cite_key_to_edit) else {
        return Ok(());
    };
    let field_spans = span.field_spans(key_to_delete);
    if field_spans.is_empty() {
        return Ok(());
    }

    let out = if span
        .fields
        .iter()
        .all(|(name, _)| name.eq_ignore_ascii_case(key_to_delete))
    {
        // no field left: remove the whole entry
        let (start, end) = entry_removal_range(&content, span);
        let mut out = String::with_capacity(content.len() - (end - start));
        out.push_str(&content[..start]);
        out.push_str(&content[end..]);
        out
    } else {
        // A hand-written file may repeat a field (possibly with a different
        // case); delete every occurrence, otherwise the value would come back
        // on the next reload. Ranges are removed from the end so the offsets
        // of the earlier ones stay valid.
        let mut ranges: Vec<(usize, usize)> = field_spans
            .iter()
            .map(|field| field_removal_range(&content, span.start, *field))
            .collect();
        ranges.sort_unstable();
        let mut out = String::with_capacity(content.len());
        let mut cursor = 0;
        for (start, end) in ranges {
            if start < cursor {
                continue; // overlapping range, already removed
            }
            out.push_str(&content[cursor..start]);
            cursor = end;
        }
        out.push_str(&content[cursor..]);
        out
    };

    ensure_unchanged(filepath, &before)?;
    write_atomic(filepath, out.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use tempfile::tempdir;

    const SAMPLE: &str = "@online{cpsat-primer,
    author = \"{Krupke, Dominik}\",
    title = \"{CP-SAT Primer : Effective CP-SAT Optimization Techniques}\",
    url = \"{https://d-krupke.github.io/cpsat-primer/}\",
},

@online{ortools,
    author = \"{Google}\",
    title = \"{Google OR-Tools}\",
    url = \"{https://developers.google.com/optimization/}\",
},
";

    fn write_temp(dir: &tempfile::TempDir, name: &str, content: &str) -> String {
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        path.to_string_lossy().to_string()
    }

    fn write_sample(dir: &tempfile::TempDir) -> String {
        write_temp(dir, "refs.bib", SAMPLE)
    }

    /// Builds a one-field `data` object, so tests can use field names that are
    /// not valid Rust identifiers.
    fn object_with(field: &str, value: &str) -> Value {
        let mut map = serde_json::Map::new();
        map.insert(field.to_string(), Value::String(value.to_string()));
        Value::Object(map)
    }

    // ---------------------------------------------------------------------
    // Parsing
    // ---------------------------------------------------------------------

    #[test]
    fn parses_entries_with_braces_in_values() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].cite_key, "cpsat-primer");
        assert_eq!(entries[0].data["author"], "{Krupke, Dominik}");
        assert_eq!(
            entries[0].data["url"],
            "{https://d-krupke.github.io/cpsat-primer/}"
        );
        assert_eq!(entries[1].cite_key, "ortools");
    }

    #[test]
    fn parses_entry_starting_mid_line() {
        let content = "Intro text @misc{mid, title = {Mid}}\ntrailing\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "mid");
        assert_eq!(entries[0].entry.data["title"], "Mid");
        assert_eq!(
            &content[entries[0].start..entries[0].end],
            "@misc{mid, title = {Mid}}"
        );
    }

    #[test]
    fn parses_multiline_braced_value_in_full() {
        let content = "@misc{multi,\n  abstract = {First line\n    second line\n    third line},\n  year = {2020},\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].entry.data["abstract"],
            "First line\n    second line\n    third line"
        );
        assert_eq!(entries[0].entry.data["year"], "2020");
    }

    #[test]
    fn parses_multiline_quoted_value_in_full() {
        let content =
            "@misc{multi,\n  abstract = \"First line\n    second line\",\n  year = \"2020\",\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].entry.data["abstract"],
            "First line\n    second line"
        );
        assert_eq!(entries[0].entry.data["year"], "2020");
    }

    #[test]
    fn parses_field_on_closing_brace_line() {
        let content = "@misc{closing,\n  title = {T},\n  year = {2020}}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["title"], "T");
        assert_eq!(entries[0].entry.data["year"], "2020");
        assert_eq!(
            &content[entries[0].start..entries[0].end],
            "@misc{closing,\n  title = {T},\n  year = {2020}}"
        );
    }

    #[test]
    fn parses_bare_token_values() {
        let content = "@misc{bare,\n  year = 2020,\n  month = jan,\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["year"], "2020");
        assert_eq!(entries[0].entry.data["month"], "jan");
    }

    #[test]
    fn entry_and_field_byte_ranges_are_exact() {
        let content = "prefix\n@misc{ranges,\n  title = {A\n    B},\n  year = {2020},\n}\nsuffix\n";
        let spans = parse_entries(content);

        assert_eq!(spans.len(), 1);
        let span = &spans[0];
        assert_eq!(
            &content[span.start..span.end],
            "@misc{ranges,\n  title = {A\n    B},\n  year = {2020},\n}"
        );

        let title = span.field_span("title").expect("title span");
        assert_eq!(&content[title.start..title.end], "title = {A\n    B}");
        let year = span.field_span("year").expect("year span");
        assert_eq!(&content[year.start..year.end], "year = {2020}");
    }

    #[test]
    fn skips_string_comment_and_preamble() {
        let content = concat!(
            "@string{ieee = \"IEEE\"}\n",
            "@Comment{this is a comment}\n",
            "@PREAMBLE{\"\\newcommand{\\noop}\"}\n",
            "@String{acm = \"ACM\"}\n",
            "@Misc{real,\n  title = {Real},\n}\n",
        );
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "real");
        assert_eq!(entries[0].entry.data["title"], "Real");
    }

    #[test]
    fn unbalanced_comment_is_tolerated() {
        // A comment with an extra closing brace must not swallow the next entry.
        let content = "@comment{ unbalanced } }\n@misc{real, title = {Real}}\n";
        let entries = parse_entries(content);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "real");

        // An unterminated comment at EOF is skipped without panicking and
        // without dropping the entries that came before it.
        let content = "@misc{before, title = {Before}}\n@comment{ never closed\n";
        let entries = parse_entries(content);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "before");
    }

    #[test]
    fn comment_containing_entry_like_text_is_skipped() {
        let content = concat!(
            "@comment{@misc{fake,\n  title = {Fake},\n}}\n",
            "@misc{real,\n  title = {Real},\n}\n",
        );
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "real");
        assert_eq!(entries[0].entry.data["title"], "Real");
    }

    #[test]
    fn skips_entries_inside_percent_comments() {
        let content = "% @misc{fake, title = {Fake}}\n@misc{real, title = {Real}}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "real");
    }

    #[test]
    fn at_sign_inside_value_is_not_an_entry() {
        let content = "@misc{mail,\n  note = {contact @example.com},\n  title = {T},\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["note"], "contact @example.com");
    }

    #[test]
    fn malformed_field_resynchronises_at_next_comma() {
        let content = "@misc{broken,\n  this line has no equals sign,\n  title = {Still parsed},\n  year = {2024},\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data.len(), 2);
        assert_eq!(entries[0].entry.data["title"], "Still parsed");
        assert_eq!(entries[0].entry.data["year"], "2024");
    }

    #[test]
    fn extra_closing_brace_drops_nothing() {
        // Hand-edited header with an extra `}` must not underflow (panic in debug / stuck brace_count in release).
        // Later entries still parse.
        let content = "@misc{key,},\n\n@online{second,\n    title = \"{y}\",\n},\n";
        let entries = parse_entries(content);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].entry.cite_key, "key");
        assert_eq!(entries[1].entry.cite_key, "second");
        assert_eq!(entries[1].entry.data["title"], "{y}");
    }

    #[test]
    fn extra_closing_brace_then_multiline_entry() {
        // Malformed header (`@misc{key},` has more `}` than `{`), then stray field lines,
        // then a valid multi-line entry: the parser must resync on the next `@` instead of panicking (debug)
        // or dropping everything after the bad line (release, saturating usize underflow).
        let content =
            "@misc{key},\n    title = \"x\",\n},\n\n@online{second,\n    title = \"{y}\",\n},\n";
        let entries = parse_entries(content);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].entry.cite_key, "key");
        assert_eq!(entries[1].entry.cite_key, "second");
        assert_eq!(entries[1].entry.data["title"], "{y}");
    }

    #[test]
    fn one_line_entry_does_not_panic() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("one.bib");
        fs::write(&path, "@online{key, title = \"x\"},\n").unwrap();
        let path = path.to_string_lossy().to_string();

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].cite_key, "key");

        // Deleting the only field leaves no field: the whole entry goes away.
        delete_bib_source_value(&path, "key", "title").unwrap();
        assert!(parse_bib_file(&path).unwrap().is_empty());
    }

    // ---------------------------------------------------------------------
    // Building / encoding
    // ---------------------------------------------------------------------

    #[test]
    fn build_emits_brace_delimited_values_with_literal_quotes() {
        let data = serde_json::json!({
            "title": "She said \"hello\" loudly",
            "author": "He said \"hi\" and {Krupke, Dominik}",
        });
        let text = build_bib_entry("misc", "quoted", &data).unwrap();

        assert!(
            text.contains(r#"title = {She said "hello" loudly},"#),
            "expected brace-delimited value in: {text}"
        );
        assert!(
            text.contains(r#"author = {He said "hi" and {Krupke, Dominik}},"#),
            "balanced nested braces must be preserved in: {text}"
        );
        assert!(
            !text.contains("\"\""),
            "no legacy quote doubling in: {text}"
        );
    }

    #[test]
    fn build_replaces_newlines_in_values_with_spaces() {
        let data = serde_json::json!({ "note": "line one\nline two\r\nline three" });
        let text = build_bib_entry("misc", "nl", &data).unwrap();

        assert_eq!(text.lines().count(), 3, "one line per field in: {text}");
        assert!(
            text.contains("note = {line one line two  line three},"),
            "unexpected value in: {text}"
        );
    }

    #[test]
    fn round_trip_preserves_double_quoted_value() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);
        let expected = "He said \"hi\" loudly";

        let mut old_key = "cpsat-primer".to_string();
        for edit in 0..3 {
            let json = serde_json::json!({
                "entry_type": "online",
                "cite_key": "round",
                "data": { "title": expected, "author": "A, B" }
            });
            replace_whole_bib_source(&path, &old_key, &json).unwrap();
            old_key = "round".to_string();

            let entries = parse_bib_file(&path).unwrap();
            let entry = entries.iter().find(|e| e.cite_key == "round").unwrap();
            assert_eq!(
                entry.data["title"], expected,
                "edit {edit} changed or doubled the quotes"
            );
            assert_eq!(entry.data["author"], "A, B");
        }

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.contains(r#"title = {He said "hi" loudly},"#),
            "expected stable brace-delimited encoding in: {content}"
        );
        assert!(
            !content.contains(r#""He said"#),
            "the legacy quoted encoding must not come back in: {content}"
        );
    }

    /// End-to-end proof that the emitted `.bib` is valid: a real Typst
    /// compilation must cite the entry and render the quoted phrase.
    #[test]
    fn typst_compiles_document_citing_a_value_with_quotes() {
        let dir = tempdir().unwrap();
        let data = serde_json::json!({
            "author": "Doe, Jane",
            "title": "She said \"hello\" loudly",
            "year": "2024",
        });
        let bib = build_bib_entry("misc", "quoted-key", &data).unwrap();
        assert!(
            bib.contains(r#"title = {She said "hello" loudly},"#),
            "unexpected bib: {bib}"
        );
        fs::write(dir.path().join("refs.bib"), &bib).unwrap();

        let doc = "#bibliography(\"refs.bib\", style: \"ieee\")\n#cite(<quoted-key>)\n";
        let world = typst_as_library::TypstWrapperWorld::new(
            dir.path().to_string_lossy().to_string(),
            doc.to_string(),
        );
        let document = typst::compile(&world)
            .output
            .unwrap_or_else(|errors| panic!("typst compile failed: {errors:?}"));
        let pdf = typst_pdf::pdf(&document, &typst_pdf::PdfOptions::default())
            .expect("PDF export failed");
        let pdf_path = dir.path().join("out.pdf");
        fs::write(&pdf_path, pdf).unwrap();

        let text = pdf_extract::extract_text(&pdf_path).expect("text extraction failed");
        assert!(
            text.contains("She said \"hello\" loudly"),
            "the quoted title must be rendered, got: {text:?}"
        );
    }

    // ---------------------------------------------------------------------
    // Mutations
    // ---------------------------------------------------------------------

    #[test]
    fn replace_only_touches_the_target_entry() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        let json = serde_json::json!({
            "entry_type": "online",
            "cite_key": "cpsat-primer",
            "data": { "author": "A, B", "title": "New title" }
        });
        replace_whole_bib_source(&path, "cpsat-primer", &json).unwrap();

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].cite_key, "cpsat-primer");
        assert_eq!(entries[0].data["author"], "A, B");
        assert_eq!(entries[0].data["title"], "New title");
        // other entry untouched
        assert_eq!(entries[1].cite_key, "ortools");
        assert_eq!(
            entries[1].data["url"],
            "{https://developers.google.com/optimization/}"
        );
    }

    #[test]
    fn replace_preserves_surrounding_text_and_other_entries() {
        let content = concat!(
            "% top comment\n",
            "@misc{before,\n",
            "  abstract = {Before line one\n    before line two},\n",
            "  title = {Before},\n",
            "}\n",
            "\n",
            "@misc{target,\n  abstract = {First line\n    second line},\n  year = {2020},\n}\n",
            "\n",
            "@misc{after,\n  title = {After},\n}\n",
        );
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "replace-preserve.bib", content);

        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "target",
            "data": { "abstract": "New abstract\nwith newline", "year": "2021" }
        });
        replace_whole_bib_source(&path, "target", &json).unwrap();

        let expected = concat!(
            "% top comment\n",
            "@misc{before,\n",
            "  abstract = {Before line one\n    before line two},\n",
            "  title = {Before},\n",
            "}\n",
            "\n",
            "@misc{target,\n\tabstract = {New abstract with newline},\n\tyear = {2021},\n}\n",
            "\n",
            "@misc{after,\n  title = {After},\n}\n",
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].data["title"], "Before");
        assert_eq!(
            entries[0].data["abstract"],
            "Before line one\n    before line two"
        );
        assert_eq!(entries[1].data["abstract"], "New abstract with newline");
        assert_eq!(entries[1].data["year"], "2021");
        assert_eq!(entries[2].data["title"], "After");
    }

    #[test]
    fn bib_rewrites_leave_no_tmp_leftover() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        let json = serde_json::json!({
            "entry_type": "online",
            "cite_key": "cpsat-primer",
            "data": { "author": "A, B", "title": "New title" }
        });
        replace_whole_bib_source(&path, "cpsat-primer", &json).unwrap();
        delete_whole_bib_source(&path, "ortools").unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("cpsat-primer"));
        assert!(!content.contains("ortools"));
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no .tmp leftover after rewrites"
        );
    }

    #[test]
    fn replace_refuses_duplicate_cite_key() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        let json = serde_json::json!({
            "entry_type": "online",
            "cite_key": "ortools",
            "data": {}
        });
        let res = replace_whole_bib_source(&path, "cpsat-primer", &json);
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind(), ErrorKind::AlreadyExists);
    }

    #[test]
    fn delete_removes_only_the_target_entry() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        delete_whole_bib_source(&path, "cpsat-primer").unwrap();

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].cite_key, "ortools");
    }

    #[test]
    fn delete_removes_multiline_entry_completely() {
        let content = "@misc{first, title = {First}}\n@misc{multi,\n  abstract = {A\n    B},\n}\n@misc{last, title = {Last}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "delete-multiline.bib", content);

        delete_whole_bib_source(&path, "multi").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{first, title = {First}}\n@misc{last, title = {Last}}\n"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].cite_key, "first");
        assert_eq!(entries[1].cite_key, "last");
    }

    #[test]
    fn delete_value_removes_one_field_and_keeps_the_rest() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        delete_bib_source_value(&path, "ortools", "url").unwrap();

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].cite_key, "ortools");
        assert!(!entries[1].data.contains_key("url"));
        assert_eq!(entries[1].data["title"], "{Google OR-Tools}");
        // first entry untouched
        assert_eq!(
            entries[0].data["url"],
            "{https://d-krupke.github.io/cpsat-primer/}"
        );
    }

    #[test]
    fn delete_field_removes_all_lines_of_multiline_value() {
        let content = "@misc{multi,\n  abstract = {Line one\n    Line two},\n  year = {2020},\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "delete-multiline-field.bib", content);

        delete_bib_source_value(&path, "multi", "abstract").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{multi,\n  year = {2020},\n}\n"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].data.len(), 1);
        assert_eq!(entries[0].data["year"], "2020");
    }

    #[test]
    fn delete_last_field_removes_the_entry() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        delete_bib_source_value(&path, "cpsat-primer", "author").unwrap();
        delete_bib_source_value(&path, "cpsat-primer", "title").unwrap();
        delete_bib_source_value(&path, "cpsat-primer", "url").unwrap();

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].cite_key, "ortools");
    }

    #[test]
    fn delete_unknown_entry_or_field_is_a_no_op() {
        let content = "@misc{x,\n  title = {T},\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "noop.bib", content);

        delete_bib_source_value(&path, "x", "missing").unwrap();
        delete_bib_source_value(&path, "missing", "title").unwrap();
        delete_whole_bib_source(&path, "missing").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    // ---------------------------------------------------------------------
    // Validation
    // ---------------------------------------------------------------------

    #[test]
    fn accepts_valid_identifier_characters() {
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "valid-ids.bib", content);

        add_entry_to_bib(
            &path,
            "online-journal",
            "a-b_c.d:e/f+g",
            &object_with("date-modified", "2024"),
        )
        .unwrap();

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].entry_type, "online-journal");
        assert_eq!(entries[1].cite_key, "a-b_c.d:e/f+g");
        assert_eq!(entries[1].data["date-modified"], "2024");
    }

    #[test]
    fn rejects_invalid_cite_keys() {
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "invalid-keys.bib", content);
        let json = object_with("title", "T");

        for key in [
            "", "bad key", "bad\tkey", "bad\nkey", "bad,key", "bad}key", "bad{key", "bad@key",
            "bad=key", "bad\\key", "bad#key", "bad%key", "bad'key", "bad(key)", "bad\"key",
        ] {
            let err = add_entry_to_bib(&path, "misc", key, &json).unwrap_err();
            assert_eq!(
                err.kind(),
                ErrorKind::InvalidInput,
                "key {key:?} should be rejected, got {err}"
            );
            assert!(
                err.to_string().contains("cite key"),
                "message should name the cite key: {err}"
            );
        }

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            content,
            "rejected adds must not touch the file"
        );
    }

    #[test]
    fn rejects_invalid_entry_types() {
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "invalid-types.bib", content);
        let json = object_with("title", "T");

        for entry_type in [
            "",
            "bad type",
            "bad\ttype",
            "bad\ntype",
            "bad{type",
            "bad}type",
            "bad,type",
            "bad=type",
            "bad@type",
            "bad\"type",
        ] {
            let err = add_entry_to_bib(&path, entry_type, "ok", &json).unwrap_err();
            assert_eq!(
                err.kind(),
                ErrorKind::InvalidInput,
                "entry type {entry_type:?} should be rejected, got {err}"
            );
            assert!(
                err.to_string().contains("entry type"),
                "message should name the entry type: {err}"
            );
        }

        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn rejects_invalid_field_names() {
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "invalid-fields.bib", content);

        for field in [
            "",
            "bad field",
            "bad\tfield",
            "bad\nfield",
            "bad,field",
            "bad{field",
            "bad}field",
            "bad=field",
            "bad\"field",
            "bad%field",
        ] {
            let err = add_entry_to_bib(&path, "misc", "ok", &object_with(field, "v")).unwrap_err();
            assert_eq!(
                err.kind(),
                ErrorKind::InvalidInput,
                "field name {field:?} should be rejected, got {err}"
            );
            assert!(
                err.to_string().contains("field name"),
                "message should name the field: {err}"
            );
        }

        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn rejects_unbalanced_braces_in_values() {
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "unbalanced.bib", content);

        for value in [
            "bad } brace",
            "bad { brace",
            "} leading",
            "{ trailing",
            "a {b} c }",
        ] {
            let err =
                add_entry_to_bib(&path, "misc", "ok", &object_with("title", value)).unwrap_err();
            assert_eq!(
                err.kind(),
                ErrorKind::InvalidInput,
                "value {value:?} should be rejected, got {err}"
            );
            assert!(
                err.to_string().contains("unbalanced"),
                "message should explain the braces: {err}"
            );
            assert!(
                err.to_string().contains(value),
                "message should name the value: {err}"
            );
        }

        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn replace_rejects_invalid_input_without_touching_the_file() {
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "replace-invalid.bib", content);

        let bad_key = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "bad key",
            "data": {}
        });
        let err = replace_whole_bib_source(&path, "seed", &bad_key).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);

        let bad_type = serde_json::json!({
            "entry_type": "bad{type",
            "cite_key": "seed",
            "data": {}
        });
        let err = replace_whole_bib_source(&path, "seed", &bad_type).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);

        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    // ---------------------------------------------------------------------
    // Append / concurrency
    // ---------------------------------------------------------------------

    #[test]
    fn add_entry_appends_and_refuses_duplicate() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("add.bib");
        fs::write(&path, SAMPLE).unwrap();
        let path = path.to_string_lossy().to_string();

        let json = serde_json::json!({ "title": "T" });
        add_entry_to_bib(&path, "misc", "new-key", &json).unwrap();
        // duplicate cite key must be refused, the file must keep one entry
        let err = add_entry_to_bib(&path, "misc", "new-key", &json).unwrap_err();
        assert!(
            err.to_string().contains("Entry already exists"),
            "the app wrapper matches this substring: {err}"
        );

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[2].cite_key, "new-key");
        assert_eq!(entries[2].data["title"], "T");
    }

    #[test]
    fn append_to_file_without_trailing_newline_does_not_merge() {
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "no-newline.bib", "@misc{existing, title = {E}}");

        add_entry_to_bib(&path, "misc", "added", &object_with("title", "A")).unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{existing, title = {E}}\n@misc{added,\n\ttitle = {A},\n}\n"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].cite_key, "existing");
        assert_eq!(entries[1].cite_key, "added");
    }

    #[test]
    fn concurrent_adds_are_all_present() {
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "concurrent.bib", "@misc{seed, title = {Seed}}\n");

        let mut handles = Vec::new();
        for index in 0..8 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let key = format!("key-{index}");
                let json = object_with("title", &format!("Title {index}"));
                add_entry_to_bib(&path, "misc", &key, &json).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 9, "every concurrent add must be kept");
        for index in 0..8 {
            let key = format!("key-{index}");
            let entry = entries
                .iter()
                .find(|entry| entry.cite_key == key)
                .unwrap_or_else(|| panic!("missing entry {key}"));
            assert_eq!(entry.data["title"], format!("Title {index}"));
        }
    }

    // ---------------------------------------------------------------------
    // Legacy files written by the old (quote-doubling) writer
    // ---------------------------------------------------------------------

    #[test]
    fn legacy_doubled_quotes_parse_to_single_quote_and_resave_stably() {
        let legacy = "@misc{legacy,\n  title = \"She said \"\"hello\"\" loudly\",\n  author = \"{Krupke, Dominik}\",\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "legacy.bib", legacy);

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].data["title"], "She said \"hello\" loudly");
        assert_eq!(entries[0].data["author"], "{Krupke, Dominik}");

        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "legacy",
            "data": {
                "title": entries[0].data["title"].clone(),
                "author": entries[0].data["author"].clone(),
            }
        });
        replace_whole_bib_source(&path, "legacy", &json).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.contains(r#"title = {She said "hello" loudly},"#),
            "unexpected re-encoding: {content}"
        );
        assert!(
            content.contains("author = {{Krupke, Dominik}},"),
            "braces must be preserved: {content}"
        );
        assert!(
            !content.contains("\"\""),
            "no legacy doubling must come back: {content}"
        );

        // Editing again must be byte-for-byte stable (no growing braces/quotes).
        let before = fs::read_to_string(&path).unwrap();
        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "legacy",
            "data": {
                "title": "She said \"hello\" loudly",
                "author": "{Krupke, Dominik}",
            }
        });
        replace_whole_bib_source(&path, "legacy", &json).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries[0].data["title"], "She said \"hello\" loudly");
        assert_eq!(entries[0].data["author"], "{Krupke, Dominik}");
    }

    #[test]
    fn legacy_brace_protected_quote_decodes() {
        let legacy = "@misc{q,\n  title = \"a {\"} b\",\n  note = \"{\"}\",\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "legacy-braces.bib", legacy);

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].data["title"], "a \" b");
        assert_eq!(entries[0].data["note"], "\"");
    }

    // ---------------------------------------------------------------------
    // File-change guard
    // ---------------------------------------------------------------------

    #[test]
    fn ensure_unchanged_passes_on_a_stable_file() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        let before = fs::metadata(&path).unwrap();
        assert!(ensure_unchanged(&path, &before).is_ok());
    }

    #[test]
    fn ensure_unchanged_fails_after_an_edit() {
        let dir = tempdir().unwrap();
        let path = write_sample(&dir);

        let before = fs::metadata(&path).unwrap();
        fs::write(&path, "shorter").unwrap();
        let res = ensure_unchanged(&path, &before);
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("changed on disk"));
    }

    #[test]
    fn replace_consumes_a_trailing_comma_after_the_entry() {
        // `},\n` style: the comma belongs to the entry, otherwise replacing
        // would leave a stray comma on its own line.
        let dir = tempdir().unwrap();
        let content = "@misc{a,\n  title = {A},\n},\n\n@misc{b,\n  title = {B},\n},\n";
        let path = write_temp(&dir, "trailing-comma-replace.bib", content);

        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "a",
            "data": { "title": "New" }
        });
        replace_whole_bib_source(&path, "a", &json).unwrap();

        let out = fs::read_to_string(&path).unwrap();
        assert!(!out.contains("\n,\n"), "stray comma left behind: {out:?}");
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].data["title"], "New");
        assert_eq!(entries[1].data["title"], "B");
    }

    #[test]
    fn delete_consumes_a_trailing_comma_after_the_entry() {
        let dir = tempdir().unwrap();
        let content = "@misc{a,\n  title = {A},\n},\n\n@misc{b,\n  title = {B},\n},\n";
        let path = write_temp(&dir, "trailing-comma-delete.bib", content);

        delete_whole_bib_source(&path, "a").unwrap();

        let out = fs::read_to_string(&path).unwrap();
        assert!(!out.contains("\n,\n"), "stray comma left behind: {out:?}");
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].cite_key, "b");
    }

    // ---------------------------------------------------------------------
    // BibTeX syntax the scanner used to mis-read (regressions of 07cb65b)
    // ---------------------------------------------------------------------

    #[test]
    fn parses_hash_concatenation() {
        let content = concat!(
            "@misc{concat,\n",
            "  title = \"a\" # \"b\",\n",
            "  year = 2020 # {suffix},\n",
            "  month = jan # \"~1\" # feb,\n",
            "  note = {T},\n",
            "}\n",
        );
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        let data = &entries[0].entry.data;
        assert_eq!(data["title"], "ab");
        assert_eq!(data["year"], "2020suffix");
        assert_eq!(data["month"], "jan~1feb");
        assert_eq!(data["note"], "T");
        assert_eq!(
            &content[entries[0].start..entries[0].end],
            content.trim_end_matches('\n'),
            "the whole entry must be consumed, not just the first element"
        );
    }

    #[test]
    fn parses_percent_comments_between_fields() {
        let content = concat!(
            "@misc{commented,  % after the key\n",
            "  title = {T},  % after a field\n",
            "  year = {2020}, % before the closing brace\n",
            "}\n",
        );
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["title"], "T");
        assert_eq!(entries[0].entry.data["year"], "2020");

        // `%` inside a value is text, not a comment.
        let content = "@misc{percent,\n  note = {50% off},\n  title = \"100% sure\",\n}\n";
        let entries = parse_entries(content);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["note"], "50% off");
        assert_eq!(entries[0].entry.data["title"], "100% sure");
    }

    #[test]
    fn parses_escaped_braces_and_quotes() {
        let content = concat!(
            "@misc{escapes,\n",
            "  title = {a \\{ b},\n",
            "  note = {x \\} y},\n",
            "  author = {\\{},\n",
            "  quoted = \"a \\\" b\",\n",
            "  year = {2020},\n",
            "}\n",
        );
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        let data = &entries[0].entry.data;
        assert_eq!(data["title"], "a \\{ b");
        assert_eq!(data["note"], "x \\} y");
        assert_eq!(data["author"], "\\{");
        assert_eq!(data["quoted"], "a \\\" b");
        assert_eq!(data["year"], "2020");
    }

    #[test]
    fn quoted_value_may_contain_braces() {
        let content = "@misc{q,\n  title = \"a {b} c\",\n  note = \"x {y {z}} w\",\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["title"], "a {b} c");
        assert_eq!(entries[0].entry.data["note"], "x {y {z}} w");
    }

    #[test]
    fn parses_string_macros_and_bare_values() {
        let content = concat!(
            "@string{jan = \"January\"}\n",
            "@string{feb = \"February\"}\n",
            "@misc{macros,\n",
            "  month = jan # \"~\" # feb,\n",
            "  year = 2020,\n",
            "  volume = 12.5,\n",
            "  pages = 1--2,\n",
            "}\n",
        );
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "macros");
        assert_eq!(entries[0].entry.data["month"], "jan~feb");
        assert_eq!(entries[0].entry.data["year"], "2020");
        assert_eq!(entries[0].entry.data["volume"], "12.5");
        assert_eq!(entries[0].entry.data["pages"], "1--2");
    }

    #[test]
    fn parses_multibyte_text_without_panicking() {
        let content = "@misc{clé-é,\n  title = {Café — déjà vu},\n  author = {Müller, Jörg},\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.cite_key, "clé-é");
        assert_eq!(entries[0].entry.data["title"], "Café — déjà vu");
        assert_eq!(entries[0].entry.data["author"], "Müller, Jörg");
        assert_eq!(
            &content[entries[0].start..entries[0].end],
            content.trim_end_matches('\n')
        );
    }

    #[test]
    fn parses_crlf_entries_with_exact_ranges() {
        let content = "@misc{a,\r\n  title = {A},\r\n}\r\n@misc{b,\r\n  title = {B},\r\n}\r\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 2);
        assert_eq!(
            &content[entries[0].start..entries[0].end],
            "@misc{a,\r\n  title = {A},\r\n}"
        );
        assert_eq!(
            &content[entries[1].start..entries[1].end],
            "@misc{b,\r\n  title = {B},\r\n}"
        );
    }

    #[test]
    fn field_names_are_case_insensitive() {
        let content = "@ARTICLE{Case,\n  TITLE = {T},\n  Year = {2020},\n}\n";
        let entries = parse_entries(content);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.entry_type, "ARTICLE");
        assert_eq!(entries[0].entry.data["title"], "T");
        assert_eq!(entries[0].entry.data["year"], "2020");
        assert!(
            !entries[0].entry.data.contains_key("TITLE"),
            "field names must be normalised like BibTeX does"
        );
    }

    // ---------------------------------------------------------------------
    // Values the writer must not corrupt
    // ---------------------------------------------------------------------

    #[test]
    fn build_keeps_escaped_braces_and_quotes_valid() {
        let data = serde_json::json!({
            "title": "a \\{ b",
            "note": "x \\} y",
            "author": "\\{",
            "quoted": "she said \"hi\"",
        });
        let text = build_bib_entry("misc", "escapes", &data).unwrap();

        assert!(text.contains(r"title = {a \{ b},"), "unexpected: {text}");
        assert!(text.contains(r"note = {x \} y},"), "unexpected: {text}");
        assert!(text.contains(r"author = {\{},"), "unexpected: {text}");
        assert!(
            text.contains(r#"quoted = {she said "hi"},"#),
            "unexpected: {text}"
        );

        let entries = parse_entries(&text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry.data["title"], "a \\{ b");
        assert_eq!(entries[0].entry.data["note"], "x \\} y");
        assert_eq!(entries[0].entry.data["author"], "\\{");
    }

    #[test]
    fn rejects_a_trailing_backslash() {
        // `{value\}` would escape the closing brace and make the file
        // unparsable for Typst, so it must be rejected before writing.
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "trailing-backslash.bib", content);

        let err = add_entry_to_bib(&path, "misc", "bs", &object_with("title", "trailing \\"))
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert!(err.to_string().contains("backslash"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn accepts_non_ascii_cite_keys() {
        // Biblatex allows non-ASCII letters in cite keys; rejecting them made
        // existing entries impossible to edit.
        let content = "@misc{seed, title = {Seed}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "non-ascii-key.bib", content);

        add_entry_to_bib(&path, "misc", "müller:2020", &object_with("title", "T")).unwrap();
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries[1].cite_key, "müller:2020");

        // Renaming to another non-ASCII key works too.
        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "clé",
            "data": { "title": "Edited" }
        });
        replace_whole_bib_source(&path, "müller:2020", &json).unwrap();
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries[1].cite_key, "clé");
        assert_eq!(entries[1].data["title"], "Edited");
    }

    #[test]
    fn replace_round_trips_escaped_braces_and_quotes() {
        let content = "@misc{esc,\n  title = {Old},\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "escaped-roundtrip.bib", content);

        let value = "a \\{ b and x \\} y and \\\"z\\\"";
        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "esc",
            "data": { "title": value }
        });
        replace_whole_bib_source(&path, "esc", &json).unwrap();

        let before = fs::read_to_string(&path).unwrap();
        assert!(
            before.contains(r#"title = {a \{ b and x \} y and \"z\"},"#),
            "unexpected encoding: {before:?}"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries[0].data["title"], value);

        // Editing again with the same value must be byte-for-byte stable.
        replace_whole_bib_source(&path, "esc", &json).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    // ---------------------------------------------------------------------
    // Mutations: duplicates, case, CRLF and multibyte text
    // ---------------------------------------------------------------------

    #[test]
    fn delete_removes_every_occurrence_of_a_duplicated_field() {
        let content = "@misc{dup,\n  title = {First},\n  year = {2020},\n  title = {Second},\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "dup-field.bib", content);

        delete_bib_source_value(&path, "dup", "title").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{dup,\n  year = {2020},\n}\n",
            "deleting a field must not leave an earlier duplicate behind"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert!(!entries[0].data.contains_key("title"));
    }

    #[test]
    fn deleting_only_duplicated_fields_removes_the_entry() {
        let content = "@misc{dup,\n  title = {A},\n  title = {B},\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "dup-only.bib", content);

        delete_bib_source_value(&path, "dup", "title").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        assert!(parse_bib_file(&path).unwrap().is_empty());
    }

    #[test]
    fn delete_field_is_case_insensitive() {
        let content = "@misc{case,\n  TITLE = {T},\n  year = {2020},\n}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "case-delete.bib", content);

        delete_bib_source_value(&path, "case", "title").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{case,\n  year = {2020},\n}\n"
        );
    }

    #[test]
    fn delete_field_keeps_crlf_line_endings() {
        let content = "@misc{a,\r\n  title = {A},\r\n  year = {2020},\r\n}\r\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "crlf-delete.bib", content);

        delete_bib_source_value(&path, "a", "title").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{a,\r\n  year = {2020},\r\n}\r\n"
        );
    }

    #[test]
    fn delete_handles_multibyte_values_and_keys() {
        let content = concat!(
            "@misc{clé,\n  title = {Café — 日本},\n  year = {2020},\n}\n",
            "@misc{autre,\n  title = {Über},\n}\n",
        );
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "multibyte-delete.bib", content);

        delete_bib_source_value(&path, "clé", "title").unwrap();
        delete_whole_bib_source(&path, "autre").unwrap();

        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "@misc{clé,\n  year = {2020},\n}\n"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].cite_key, "clé");
        assert_eq!(entries[0].data["year"], "2020");
    }

    #[test]
    fn replace_preserves_untouched_entries_byte_for_byte() {
        let content = concat!(
            "% header\r\n",
            "@string{jan = \"January\"}\r\n",
            "@misc{target,\r\n",
            "  title = {Old},\r\n",
            "}\r\n",
            "@misc{other,\r\n",
            "  author = {Müller},\r\n",
            "  note = {a \\{ b},\r\n",
            "}\r\n",
        );
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "preserve-bytes.bib", content);

        let json = serde_json::json!({
            "entry_type": "misc",
            "cite_key": "target",
            "data": { "title": "New" }
        });
        replace_whole_bib_source(&path, "target", &json).unwrap();

        let out = fs::read_to_string(&path).unwrap();
        assert!(
            out.starts_with("% header\r\n@string{jan = \"January\"}\r\n"),
            "header changed: {out:?}"
        );
        assert!(
            out.ends_with("@misc{other,\r\n  author = {Müller},\r\n  note = {a \\{ b},\r\n}\r\n"),
            "untouched entry changed: {out:?}"
        );
        assert!(
            out.contains("@misc{target,\n\ttitle = {New},\n}\n"),
            "target not rewritten: {out:?}"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].data["title"], "New");
    }

    #[test]
    fn add_after_a_percent_comment_without_newline_starts_a_new_line() {
        let content = "@misc{seed, title = {Seed}}\n% trailing comment";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "comment-eof.bib", content);

        add_entry_to_bib(&path, "misc", "added", &object_with("title", "A")).unwrap();

        let out = fs::read_to_string(&path).unwrap();
        assert!(
            out.contains("% trailing comment\n@misc{added,"),
            "the new entry must not be swallowed by the comment: {out:?}"
        );
        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].cite_key, "added");
    }

    #[test]
    fn duplicate_cite_keys_are_all_parsed_and_add_is_refused() {
        let content = "@misc{dup, title = {A}}\n@misc{dup, title = {B}}\n";
        let dir = tempdir().unwrap();
        let path = write_temp(&dir, "duplicate-keys.bib", content);

        let entries = parse_bib_file(&path).unwrap();
        assert_eq!(entries.len(), 2, "hand-written duplicates must be listed");

        let err = add_entry_to_bib(&path, "misc", "dup", &object_with("title", "C")).unwrap_err();
        assert!(err.to_string().contains("Entry already exists"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }

    #[test]
    fn parsed_entries_serialize_to_the_shape_the_frontend_expects() {
        let dir = tempdir().unwrap();
        let path = write_temp(
            &dir,
            "shape.bib",
            "@misc{shape,\n  title = {T},\n  year = {2020},\n}\n",
        );

        let json = serde_json::to_value(parse_bib_file(&path).unwrap()).unwrap();
        let entry = &json[0];
        assert_eq!(entry["entry_type"], "misc");
        assert_eq!(entry["cite_key"], "shape");
        assert_eq!(entry["data"]["title"], "T");
        assert_eq!(entry["data"]["year"], "2020");
        assert!(entry["data"].is_object());
    }

    /// End-to-end proof that an escaped brace survives the writer and is valid
    /// for Typst: `\{` must render as a literal `{`.
    #[test]
    fn typst_compiles_a_value_with_an_escaped_brace() {
        let dir = tempdir().unwrap();
        let data = serde_json::json!({
            "author": "Doe, Jane",
            "title": "a \\{ b",
            "year": "2024",
        });
        let bib = build_bib_entry("misc", "escaped-key", &data).unwrap();
        fs::write(dir.path().join("refs.bib"), &bib).unwrap();

        let doc = "#bibliography(\"refs.bib\", style: \"ieee\")\n#cite(<escaped-key>)\n";
        let world = typst_as_library::TypstWrapperWorld::new(
            dir.path().to_string_lossy().to_string(),
            doc.to_string(),
        );
        let document = typst::compile(&world)
            .output
            .unwrap_or_else(|errors| panic!("typst compile failed: {errors:?}"));
        let pdf = typst_pdf::pdf(&document, &typst_pdf::PdfOptions::default())
            .expect("PDF export failed");
        let pdf_path = dir.path().join("out.pdf");
        fs::write(&pdf_path, pdf).unwrap();

        let text = pdf_extract::extract_text(&pdf_path).expect("text extraction failed");
        assert!(
            text.contains("a { b"),
            "the escaped brace must be rendered, got: {text:?}"
        );
    }
}
