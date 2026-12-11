//! Spell checking of the prose of a Typst file.
//!
//! The Hunspell dictionaries of `dictionaries/` (French from Grammalecte,
//! English from SCOWL) are checked with `spellbook`. Only the text of the
//! markup is checked: code, math, raw blocks, labels, references, links and
//! comments are left out, using Typst's own syntax tree.
//!
//! Words the user adds go to a personal word list shared by all languages
//! (kept in a file by the app, see [`load_personal_words`]).

use std::path::Path;
use std::sync::{Mutex, OnceLock, RwLock};

use serde::Serialize;
use spellbook::Dictionary;
use typst::syntax::{LinkedNode, SyntaxKind};

/// Files larger than this are not checked: the result would come too late
/// to be useful while typing.
const MAX_TEXT_SIZE: usize = 2 * 1024 * 1024;
/// Suggestions offered for a word.
const MAX_SUGGESTIONS: usize = 8;

/// A language with a dictionary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
}

impl Lang {
    /// `fr` or `en` (a region suffix such as `fr-CA` is ignored).
    pub fn parse(code: &str) -> Option<Self> {
        match code.split(['-', '_']).next()?.to_ascii_lowercase().as_str() {
            "fr" => Some(Self::Fr),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    fn files(self) -> (&'static str, &'static str) {
        match self {
            Self::Fr => (
                include_str!("../dictionaries/fr/fr.aff"),
                include_str!("../dictionaries/fr/fr.dic"),
            ),
            Self::En => (
                include_str!("../dictionaries/en/en.aff"),
                include_str!("../dictionaries/en/en.dic"),
            ),
        }
    }

    fn cell(self) -> &'static OnceLock<RwLock<Dictionary>> {
        static FR: OnceLock<RwLock<Dictionary>> = OnceLock::new();
        static EN: OnceLock<RwLock<Dictionary>> = OnceLock::new();
        match self {
            Self::Fr => &FR,
            Self::En => &EN,
        }
    }
}

/// Words the user added, in every dictionary loaded now or later.
static PERSONAL: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The dictionary of `lang`, parsed on first use (a few hundred ms).
fn dictionary(lang: Lang) -> &'static RwLock<Dictionary> {
    lang.cell().get_or_init(|| {
        let (aff, dic) = lang.files();
        let mut dictionary = Dictionary::new(aff, dic).expect("bundled dictionary parses");
        for word in PERSONAL.lock().unwrap_or_else(|p| p.into_inner()).iter() {
            let _ = dictionary.add(word);
        }
        RwLock::new(dictionary)
    })
}

/// Loads the dictionary of `lang` now (in the background at startup), so the
/// first check does not wait for it.
pub fn preload(lang: Lang) {
    dictionary(lang);
}

/// A word the dictionary does not know.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Misspelling {
    /// 1-based line.
    pub line: u32,
    /// 1-based UTF-16 column (Monaco column).
    pub column: u32,
    /// Length in UTF-16 units.
    pub length: u32,
    pub word: String,
}

/// The unknown words of the prose of the Typst source `text`.
pub fn check(lang: Lang, text: &str) -> Vec<Misspelling> {
    if text.len() > MAX_TEXT_SIZE {
        return Vec::new();
    }
    let dictionary = dictionary(lang).read().unwrap_or_else(|p| p.into_inner());
    let lines = LineIndex::new(text);
    let mut found = Vec::new();
    for (start, end) in prose_runs(text) {
        for (from, to) in words(&text[start..end]) {
            let word = &text[start + from..start + to];
            if !is_correct(&dictionary, word) {
                let (line, column) = lines.position(text, start + from);
                found.push(Misspelling {
                    line,
                    column,
                    length: word.encode_utf16().count() as u32,
                    word: word.to_owned(),
                });
            }
        }
    }
    found
}

/// Words of the prose sampled to guess the language of a file.
const DETECT_SAMPLE: usize = 300;

/// The language of the Typst source `text`, for the "automatic" spelling
/// language: the one it declares (`#set text(lang: "fr")`), else the
/// dictionary that knows clearly more of its words. `None` when neither
/// stands out (too little text, or another language).
pub fn detect(text: &str) -> Option<Lang> {
    if let Some(lang) = declared_lang(text) {
        return Some(lang);
    }
    if text.len() > MAX_TEXT_SIZE {
        return None;
    }
    let sample: Vec<&str> = prose_runs(text)
        .into_iter()
        .flat_map(|(start, end)| {
            words(&text[start..end])
                .into_iter()
                .map(move |(from, to)| &text[start + from..start + to])
        })
        .take(DETECT_SAMPLE)
        .collect();
    let known = |lang: Lang| {
        let dictionary = dictionary(lang).read().unwrap_or_else(|p| p.into_inner());
        sample.iter().filter(|w| is_correct(&dictionary, w)).count()
    };
    let (fr, en) = (known(Lang::Fr), known(Lang::En));
    // Short words exist in both languages: ask for a clear lead.
    let lead = (sample.len() / 10).max(2);
    if fr >= en + lead {
        Some(Lang::Fr)
    } else if en >= fr + lead {
        Some(Lang::En)
    } else {
        None
    }
}

/// The language set by `lang: "xx"` (as in `#set text(lang: "fr")`), if it
/// has a dictionary.
fn declared_lang(text: &str) -> Option<Lang> {
    text.match_indices("lang").find_map(|(at, _)| {
        let rest = text[at + 4..].trim_start().strip_prefix(':')?;
        let rest = rest.trim_start().strip_prefix('"')?;
        Lang::parse(&rest[..rest.find('"')?])
    })
}

/// Corrections for `word`, best first.
pub fn suggest(lang: Lang, word: &str) -> Vec<String> {
    let dictionary = dictionary(lang).read().unwrap_or_else(|p| p.into_inner());
    let mut out = Vec::new();
    dictionary.suggest(&word.replace('’', "'"), &mut out);
    out.truncate(MAX_SUGGESTIONS);
    if word.contains('’') {
        // Keep the apostrophe the user types.
        for s in &mut out {
            *s = s.replace('\'', "’");
        }
    }
    out
}

/// Reads the personal word list (one word per line) into every dictionary.
pub fn load_personal_words(path: &Path) {
    let words: Vec<String> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    for word in words {
        remember(&word);
    }
}

/// Adds `word` to the personal word list file and to every dictionary.
pub fn add_personal_word(path: &Path, word: &str) -> std::io::Result<()> {
    let word = word.trim();
    if word.is_empty() || word.contains(char::is_whitespace) {
        return Ok(());
    }
    let mut content = std::fs::read_to_string(path).unwrap_or_default();
    if !content.lines().any(|line| line.trim() == word) {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(word);
        content.push('\n');
        crate::fs::write_atomic(path, content.as_bytes())?;
    }
    remember(word);
    Ok(())
}

fn remember(word: &str) {
    let mut personal = PERSONAL.lock().unwrap_or_else(|p| p.into_inner());
    if personal.iter().any(|w| w == word) {
        return;
    }
    personal.push(word.to_owned());
    for lang in [Lang::Fr, Lang::En] {
        if let Some(dictionary) = lang.cell().get() {
            let _ = dictionary
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .add(word);
        }
    }
}

/// Whether `word` is known, also as `l'` + `arbre` (elision) or as the parts
/// of a hyphenated word.
fn is_correct(dictionary: &Dictionary, word: &str) -> bool {
    let word = word.replace('’', "'");
    if dictionary.check(&word) {
        return true;
    }
    if let Some(apostrophe) = word.find('\'') {
        let (head, tail) = word.split_at(apostrophe + 1);
        if dictionary.check(head) && (tail.is_empty() || is_correct(dictionary, tail)) {
            return true;
        }
    }
    if word.contains('-') {
        return word
            .split('-')
            .all(|part| part.chars().count() < 2 || is_correct(dictionary, part));
    }
    false
}

/// Byte ranges of the prose of `text`: the text of the markup, outside of
/// code, math, raw text, labels, references and links. Adjacent text and
/// apostrophe nodes are joined (Typst makes `'` a separate smart quote).
fn prose_runs(text: &str) -> Vec<(usize, usize)> {
    let root = typst::syntax::parse(text);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    collect(&LinkedNode::new(&root), text, &mut runs);
    runs
}

/// Nodes whose content is never prose.
fn is_excluded(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Raw
            | SyntaxKind::Equation
            | SyntaxKind::Math
            | SyntaxKind::Code
            | SyntaxKind::CodeBlock
            | SyntaxKind::Label
            | SyntaxKind::Ref
            | SyntaxKind::Link
            | SyntaxKind::Str
    )
}

fn collect(node: &LinkedNode, text: &str, runs: &mut Vec<(usize, usize)>) {
    for child in node.children() {
        let kind = child.kind();
        if is_excluded(kind) {
            continue;
        }
        let range = child.range();
        let joins_prose = kind == SyntaxKind::Text
            || (kind == SyntaxKind::SmartQuote && matches!(&text[range.clone()], "'"));
        if joins_prose {
            match runs.last_mut() {
                Some(last) if last.1 == range.start => last.1 = range.end,
                _ => runs.push((range.start, range.end)),
            }
        } else if child.children().len() > 0 {
            collect(&child, text, runs);
        }
    }
}

/// Byte ranges of the words of a run of prose: letters, joined by inner
/// apostrophes and hyphens. Words touching a digit or an underscore, single
/// letters and all-capital acronyms are skipped.
fn words(run: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = run.char_indices().collect();
    let joiner = |c: char| matches!(c, '\'' | '’' | '-');
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].1.is_alphabetic() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len()
            && (chars[i].1.is_alphabetic()
                || (joiner(chars[i].1) && chars.get(i + 1).is_some_and(|c| c.1.is_alphabetic())))
        {
            i += 1;
        }
        let from = chars[start].0;
        let to = chars.get(i).map_or(run.len(), |c| c.0);
        let word = &run[from..to];
        let touches =
            |c: Option<&(usize, char)>| c.is_some_and(|c| c.1.is_ascii_digit() || c.1 == '_');
        let acronym = word.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());
        if word.chars().count() > 1
            && !acronym
            && !touches(start.checked_sub(1).and_then(|k| chars.get(k)))
            && !touches(chars.get(i))
        {
            out.push((from, to));
        }
    }
    out
}

/// Line starts of a text, to turn byte offsets into Monaco positions.
struct LineIndex(Vec<usize>);

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self(starts)
    }

    fn position(&self, text: &str, byte: usize) -> (u32, u32) {
        let line = self.0.partition_point(|&start| start <= byte) - 1;
        let column = text[self.0[line]..byte].encode_utf16().count() + 1;
        (line as u32 + 1, column as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_language_of_a_file() {
        assert_eq!(
            detect("#set text(lang: \"en\")\nTexte du fichier."),
            Some(Lang::En)
        );
        assert_eq!(
            detect("#set text(font: \"x\", lang:\"fr-CA\")"),
            Some(Lang::Fr)
        );
        let fr = "= Introduction\n\nTexte du fichier principal. Fin du document, avec une phrase assez longue pour décider.";
        assert_eq!(detect(fr), Some(Lang::Fr));
        let en = "= Introduction\n\nText of the main file. End of the document, with a sentence long enough to decide.";
        assert_eq!(detect(en), Some(Lang::En));
        // The main file of a split project: little prose, still French.
        let main = "Texte du fichier principal.\n\n#include \"chapters/intro.typ\"\n\n= Conclusion\nFin du document.\n";
        assert_eq!(detect(main), Some(Lang::Fr));
        assert_eq!(detect("#let x = 1\n$ a + b $"), None);
        assert_eq!(detect("#set text(lang: \"de\")\nHallo"), None);
    }

    fn unknown(lang: Lang, text: &str) -> Vec<String> {
        check(lang, text).into_iter().map(|m| m.word).collect()
    }

    #[test]
    fn french_prose_with_elisions_and_hyphens() {
        let text = "Aujourd'hui, l'arbre est peut-être grand. Qu’en dit-on ? \
                    Les élèves étudièrent jusqu'à minuit. Je mange une pomnne.";
        assert_eq!(unknown(Lang::Fr, text), ["pomnne"]);
    }

    #[test]
    fn english_prose() {
        let text = "The quick brown fox doesn't jump over the lazzy dog's back.";
        assert_eq!(unknown(Lang::En, text), ["lazzy"]);
    }

    #[test]
    fn only_markup_text_is_checked() {
        let text = "= Titre avec fautte\n\
                    #let variabl = 1\n\
                    Texte $x + yy$ et `codde` <labell> @reff https://exemple.org/pagge\n\
                    // commentair\n\
                    #strong[gras mottte] *emphase* _penché_\n\
                    ```rust\nfn mainn() {}\n```\n\
                    #figure(caption: [légende fausse ici: erreurr])[x]\n";
        assert_eq!(unknown(Lang::Fr, text), ["fautte", "mottte", "erreurr"]);
    }

    #[test]
    fn acronyms_numbers_and_single_letters_are_skipped() {
        assert!(unknown(Lang::Fr, "La NASA et le CNRS, x2 et abc_def, le point A.").is_empty());
    }

    #[test]
    fn positions_are_monaco_positions() {
        let found = check(Lang::Fr, "Été\nUn élèvve ici");
        assert_eq!(
            found,
            [Misspelling {
                line: 2,
                column: 4,
                length: 6,
                word: "élèvve".into()
            }]
        );
    }

    #[test]
    fn suggestions_and_personal_words() {
        assert!(suggest(Lang::Fr, "élèvve").iter().any(|s| s == "élève"));
        assert_eq!(
            suggest(Lang::Fr, "aujourd’huii")
                .first()
                .map(String::as_str),
            Some("aujourd’hui")
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("words.txt");
        assert_eq!(unknown(Lang::En, "Typstify this"), ["Typstify"]);
        add_personal_word(&file, "Typstify").unwrap();
        add_personal_word(&file, "Typstify").unwrap();
        assert!(unknown(Lang::En, "Typstify this").is_empty());
        assert!(unknown(Lang::Fr, "Typstify ceci").is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Typstify\n");
    }

    #[test]
    fn language_codes() {
        assert_eq!(Lang::parse("fr-CA"), Some(Lang::Fr));
        assert_eq!(Lang::parse("EN"), Some(Lang::En));
        assert_eq!(Lang::parse("de"), None);
    }
}
