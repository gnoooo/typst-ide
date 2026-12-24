//! Document formatting with typstyle, the formatter of the Typst community
//! (the one of Tinymist and of the `typstyle` command).
//!
//! Only the syntax is read: formatting needs no compile, no project and no
//! package. A document with syntax errors is refused rather than guessed at.

use typstyle_core::{Config, Error, Typstyle};

/// Width of the formatted lines, typstyle's default.
pub const FORMAT_WIDTH: usize = 80;

/// Why a document was not formatted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatError {
    /// The document has syntax errors (they are shown in the editor).
    Syntax,
    /// typstyle failed on this document (an error or a panic inside it).
    Failed,
}

/// `text` formatted with `indent` spaces per level (1 to 8) and lines of
/// [`FORMAT_WIDTH`] columns. Line endings are kept as they are in `text`.
pub fn format_source(text: &str, indent: usize) -> Result<String, FormatError> {
    let config = Config::new()
        .with_width(FORMAT_WIDTH)
        .with_tab_spaces(indent.clamp(1, 8));
    // typstyle is young: one of its panics must not take the app down.
    std::panic::catch_unwind(|| Typstyle::new(config).format_text(text).render())
        .map_err(|_| FormatError::Failed)?
        .map_err(|error| match error {
            Error::SyntaxError => FormatError::Syntax,
            Error::RenderError => FormatError::Failed,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_code_and_keeps_the_text() {
        let text = "#let  x=1\n#set text(size:11pt,lang:\"fr\")\n= Titre\nDu   texte.\n";
        assert_eq!(
            format_source(text, 2).unwrap(),
            "#let x = 1\n#set text(size: 11pt, lang: \"fr\")\n= Titre\nDu   texte.\n"
        );
    }

    #[test]
    fn indents_with_the_given_width() {
        let text = "#let f(x) = {\nlet y = x\ny\n}\n";
        assert_eq!(
            format_source(text, 2).unwrap(),
            "#let f(x) = {\n  let y = x\n  y\n}\n"
        );
        assert_eq!(
            format_source(text, 4).unwrap(),
            "#let f(x) = {\n    let y = x\n    y\n}\n"
        );
        // Out of range widths are brought back to 1 to 8.
        assert_eq!(
            format_source(text, 0).unwrap(),
            "#let f(x) = {\n let y = x\n y\n}\n"
        );
    }

    #[test]
    fn already_formatted_text_is_unchanged() {
        let text = "#import \"utils.typ\": helper\n\n= Intro\n\n#helper\n";
        assert_eq!(format_source(text, 2).unwrap(), text);
    }

    #[test]
    fn sorts_imports_and_leaves_typstyle_off_parts() {
        // The blank lines of the text stay, `// @typstyle off` keeps the
        // element after it as written.
        let text =
            "#import \"utils.typ\": b, a\n\n\n= Titre\n// @typstyle off\n#let  keep=( 1,2 )\n";
        assert_eq!(
            format_source(text, 2).unwrap(),
            "#import \"utils.typ\": a, b\n\n\n= Titre\n// @typstyle off\n#let  keep=( 1,2 )\n"
        );
    }

    #[test]
    fn syntax_errors_are_refused() {
        assert_eq!(
            format_source("#let x = (1, 2\n", 2),
            Err(FormatError::Syntax)
        );
        assert_eq!(format_source("#text(", 2), Err(FormatError::Syntax));
    }

    #[test]
    fn windows_line_endings_are_kept() {
        let formatted = format_source("#let  x=1\r\n#x\r\n", 2).unwrap();
        assert_eq!(formatted, "#let x = 1\r\n#x\r\n");
    }
}
