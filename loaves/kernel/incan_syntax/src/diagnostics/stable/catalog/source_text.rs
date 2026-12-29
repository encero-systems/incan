//! Stable diagnostics for source text that cannot be parsed safely.

use super::super::DiagnosticCatalogEntry;

pub(in crate::diagnostics::stable) const PARSER_SYNTAX: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: "INCAN-P0001",
    title: "Syntax error",
    severity: "error",
    phase: "parse",
    summary: "The source text does not match Incan syntax.",
    explanation: "The lexer or parser could not turn the source into a valid Incan AST. The primary span points at the token or source region where parsing stopped.",
    examples: &["def broken(:", "if value"],
    common_causes: &[
        "A missing expression, colon, delimiter, or indentation boundary.",
        "Using vocabulary syntax without the required imported vocabulary surface.",
    ],
    fixes: &[
        "Check the source around the highlighted span.",
        "Run `incan fmt --check` after the file parses if the intended syntax is valid.",
    ],
    docs_url: Some("https://encero-systems.github.io/incan/language/reference/syntax/"),
};

pub(in crate::diagnostics::stable) const BIDIRECTIONAL_CONTROL_IN_SOURCE: DiagnosticCatalogEntry =
    DiagnosticCatalogEntry {
        code: "INCAN-P0101",
        title: "Bidirectional control in source",
        severity: "error",
        phase: "parse",
        summary: "Source contains a Unicode bidirectional control that can make displayed text differ from compiled text.",
        explanation: "Incan refuses every Unicode Bidi_Control character in authored source, including code, comments, strings, f-strings and docstrings. A string value that needs one uses a visible Unicode scalar escape instead.",
        examples: &["label = \"\\u{200f}שלום\""],
        common_causes: &[
            "Text copied from a right-to-left document carried an invisible directional mark.",
            "A comment or string contains an explicit embedding, override or isolate control.",
        ],
        fixes: &[
            "Delete the control from code or a comment.",
            "In a string value, replace it with the escape named by the diagnostic, such as `\\u{202e}`.",
        ],
        docs_url: Some("https://encero-systems.github.io/incan/language/reference/source_security/"),
    };

/// Stable identity shared by source-wide lexer diagnostics and parser reconciliation.
pub(in crate::diagnostics) const BIDIRECTIONAL_CONTROL_IN_SOURCE_CODE: &str = BIDIRECTIONAL_CONTROL_IN_SOURCE.code;

pub(in crate::diagnostics::stable) const MALFORMED_UNICODE_SCALAR_ESCAPE: DiagnosticCatalogEntry =
    DiagnosticCatalogEntry {
        code: "INCAN-P0102",
        title: "Malformed Unicode scalar escape",
        severity: "error",
        phase: "parse",
        summary: "A string's `\\u{...}` escape does not name one Unicode scalar value.",
        explanation: "A Unicode scalar escape contains one to six hexadecimal digits between braces. Surrogates and values above U+10FFFF are not Unicode scalar values and are refused.",
        examples: &["label = \"\\u{1f388}\""],
        common_causes: &[
            "The braces are empty or contain a non-hexadecimal character.",
            "The number is a surrogate or exceeds U+10FFFF.",
        ],
        fixes: &["Write one to six hexadecimal digits naming a Unicode scalar, followed by `}`."],
        docs_url: Some("https://encero-systems.github.io/incan/language/reference/strings/"),
    };

pub(in crate::diagnostics::stable) const STRAY_CARRIAGE_RETURN: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: "INCAN-P0103",
    title: "Carriage return without a line feed",
    severity: "error",
    phase: "parse",
    summary: "Code or a comment contains a carriage return that no line feed follows.",
    explanation: "A line of Incan source ends with a line feed, alone or after a carriage return. Many editors also show a carriage return alone as a line break, so text after one looks like a line of its own while it still belongs to the line, or the comment, before it.",
    examples: &["# note\rtotal = 1"],
    common_causes: &[
        "The file was saved with the line breaks of the classic Mac OS.",
        "A program that converts line breaks removed a line feed.",
    ],
    fixes: &["Save the file with LF or CRLF line breaks."],
    docs_url: Some("https://encero-systems.github.io/incan/language/reference/source_security/"),
};

pub(in crate::diagnostics::stable) const CONTROL_CHARACTER_IN_CODE: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: "INCAN-P0104",
    title: "Control character in code",
    severity: "error",
    phase: "parse",
    summary: "Code contains a control character, which most editors do not show.",
    explanation: "Outside comments and strings, the only control characters that Incan source may hold are a tab and the line breaks LF and CRLF. A comment and a string may hold the others. Diagnostics show such a character as its visible Unicode scalar escape.",
    examples: &["total = 1 \\u{1b}"],
    common_causes: &[
        "Text copied from a terminal carried its color codes.",
        "The file is not UTF-8 text, or was damaged.",
    ],
    fixes: &[
        "Delete the character from the code.",
        "In a string value, write the escape named by the diagnostic, such as `\\u{1b}`.",
    ],
    docs_url: Some("https://encero-systems.github.io/incan/language/reference/source_security/"),
};
