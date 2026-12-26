//! Incan Code Formatter
//!
//! This module provides code formatting functionality for Incan source files. It follows Ruff/Black conventions with
//! customizations:
//! - 4-space indentation
//! - 120 character line length (target, not strictly enforced)
//! - Double quotes for strings
//! - Trailing commas in multi-line constructs
//!
//! ## Parse-required
//!
//! The formatter operates on the parsed AST, so it **requires valid syntax**. Files with lexer or parser errors cannot
//! be formatted.

#![deny(clippy::unwrap_used)]
#![deny(clippy::expect_used)]
mod comments;
mod config;
mod formatter;
mod writer;

use std::fmt::Write as _;

#[cfg(test)]
use comments::buffer::NormalizedLineBuffer;
use comments::{count_line_comments, reattach_comments};
pub use config::{FormatConfig, QuoteStyle};
pub use formatter::Formatter;

use incan_syntax::ast::Program;
use incan_syntax::{diagnostics, lexer, parser};
use thiserror::Error;

/// Errors that occur during formatting
#[derive(Debug, Error)]
pub enum FormatError {
    #[error("syntax error (formatting requires valid syntax):\\n{0}")]
    SyntaxError(String),

    #[error("formatter would remove comments (before: {before}, after: {after}); refusing to rewrite source")]
    CommentLoss { before: usize, after: usize },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Format Incan source code with default settings.
///
/// Returns an error if the source has syntax errors (formatting requires parsing).
///
/// # Examples
///
/// ```
/// use incan_format::format_source;
/// # fn main() -> Result<(), incan_format::FormatError> {
///
/// let source = "def add(a: int, b: int) -> int:\n    return a + b\n";
/// let formatted = format_source(source)?;
/// assert!(formatted.contains("def add"));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns [`FormatError::SyntaxError`] if the source cannot be parsed.
pub fn format_source(source: &str) -> Result<String, FormatError> {
    format_source_with_config(source, FormatConfig::default())
}

/// Render one parsed expression as canonical source text, as an assertion failure names the condition it checked.
pub fn expression_text(expr: &incan_syntax::ast::Spanned<incan_syntax::ast::Expr>) -> String {
    Formatter::new(FormatConfig::default()).format_expression(expr)
}

/// Format Incan source code with custom configuration.
///
/// Vertical spacing follows the documented formatter contract and is not configurable through [`FormatConfig`].
///
/// Returns an error if the source has syntax errors (formatting requires parsing).
///
/// # Examples
///
/// ```
/// use incan_format::{FormatConfig, format_source_with_config};
/// # fn main() -> Result<(), incan_format::FormatError> {
///
/// let config = FormatConfig::default();
/// let source = "def greet(name: str) -> str:\n    return name\n";
/// let formatted = format_source_with_config(source, config)?;
/// assert!(formatted.contains("def greet"));
/// # Ok(())
/// # }
/// ```
pub fn format_source_with_config(source: &str, config: FormatConfig) -> Result<String, FormatError> {
    // Parse the source - formatter requires valid syntax
    let tokens = lexer::lex(source).map_err(|errs| {
        let mut msg = String::new();
        for err in &errs {
            msg.push_str(&diagnostics::format_error("<input>", source, err));
        }
        FormatError::SyntaxError(msg)
    })?;

    let ast = parser::parse(&tokens).map_err(|errs| {
        let mut msg = String::new();
        for err in &errs {
            msg.push_str(&diagnostics::format_error("<input>", source, err));
        }
        FormatError::SyntaxError(msg)
    })?;

    format_parsed_source_with_config(source, &ast, config)
}

/// Format a parsed program with custom configuration.
///
/// Project-aware callers such as `incan fmt` may need dependency-provided vocabulary active during parsing. They can
/// parse through `CompilationSession` and still use the same formatting and comment-preservation contract as
/// context-free formatting.
pub fn format_parsed_source_with_config(
    source: &str,
    ast: &Program,
    config: FormatConfig,
) -> Result<String, FormatError> {
    let formatter = Formatter::new(config).with_source(source);
    let formatted = SourceLayout::of(source).apply(&reattach_comments(source, &formatter.format(ast)));

    // Safety guard: never allow the formatter to silently drop comments.
    let source_comments = count_line_comments(source);
    let formatted_comments = count_line_comments(&formatted);
    if formatted_comments < source_comments {
        return Err(FormatError::CommentLoss {
            before: source_comments,
            after: formatted_comments,
        });
    }

    Ok(formatted)
}

/// What a formatted file keeps of its source's layout: its line breaks, as its first line break spells them (CRLF or
/// LF), and a byte-order mark at its start.
#[derive(Debug, Clone, Copy)]
struct SourceLayout {
    /// The source's first line break is CRLF.
    crlf: bool,
    /// The source starts with a UTF-8 byte-order mark.
    mark: bool,
}

impl SourceLayout {
    /// The layout of `source`. A source without a line break is written with LF.
    fn of(source: &str) -> Self {
        Self {
            crlf: source
                .find('\n')
                .is_some_and(|line_break| source[..line_break].ends_with('\r')),
            mark: source.starts_with('\u{FEFF}'),
        }
    }

    /// Spell every line break of `formatted` as this layout does, whatever text the formatter copied from the source,
    /// and start it with the source's byte-order mark.
    fn apply(self, formatted: &str) -> String {
        let body = formatted.strip_prefix('\u{FEFF}').unwrap_or(formatted);
        let ending = if self.crlf { "\r\n" } else { "\n" };
        let mut written = String::with_capacity(body.len() + body.len() / 32 + 3);
        if self.mark {
            written.push('\u{FEFF}');
        }
        for line in body.split_inclusive('\n') {
            match line.strip_suffix('\n') {
                Some(text) => {
                    written.push_str(text.strip_suffix('\r').unwrap_or(text));
                    written.push_str(ending);
                }
                None => written.push_str(line),
            }
        }
        written
    }
}

/// Check if source code is already formatted.
///
/// # Examples
///
/// ```
/// use incan_format::check_formatted;
/// # fn main() -> Result<(), incan_format::FormatError> {
///
/// // Check returns a boolean (true = already formatted)
/// let source = "def foo() -> int:\n    return 42\n";
/// let is_formatted = check_formatted(source)?;
/// // Result depends on exact formatting rules
/// assert!(is_formatted == true || is_formatted == false);
/// # Ok(())
/// # }
/// ```
pub fn check_formatted(source: &str) -> Result<bool, FormatError> {
    let formatted = format_source(source)?;
    Ok(source == formatted)
}

/// Get the diff between original and formatted source.
///
/// Returns `None` if the source is already formatted.
///
/// # Examples
///
/// ```
/// use incan_format::format_diff;
///
/// // Returns Ok with optional diff
/// let source = "def foo() -> int:\n    return 42\n";
/// let diff_result = format_diff(source);
/// assert!(diff_result.is_ok());
/// ```
pub fn format_diff(source: &str) -> Result<Option<String>, FormatError> {
    let formatted = format_source(source)?;
    Ok(format_diff_from_formatted(source, &formatted))
}

/// Build the formatter diff for an already-computed formatted source, including blank lines and terminators.
pub fn format_diff_from_formatted(source: &str, formatted: &str) -> Option<String> {
    if source == formatted {
        return None;
    }

    let mut diff = String::from("--- original\n+++ formatted\n");
    if formatted.strip_suffix('\n') == Some(source) && !source.ends_with('\n') {
        diff.push_str("@@ trailing-newline @@\n-<no trailing newline>\n+<adds trailing newline>\n");
        return Some(diff);
    }
    if source.strip_suffix('\n') == Some(formatted) && !formatted.ends_with('\n') {
        diff.push_str("@@ trailing-newline @@\n+<no trailing newline>\n");
        return Some(diff);
    }

    let mut original = source.split_inclusive('\n');
    let mut replacement = formatted.split_inclusive('\n');
    for number in 1.. {
        let before = original.next();
        let after = replacement.next();
        if before.is_none() && after.is_none() {
            break;
        }
        if before != after {
            if let Some(line) = before {
                write_diff_line(&mut diff, '-', number, line);
            }
            if let Some(line) = after {
                write_diff_line(&mut diff, '+', number, line);
            }
        }
    }
    Some(diff)
}

/// Write one changed line, displaying noncanonical terminators without sending carriage returns to the terminal.
fn write_diff_line(diff: &mut String, marker: char, number: usize, line: &str) {
    let (text, ending) = if let Some(text) = line.strip_suffix("\r\n") {
        (text, " [CRLF]")
    } else if let Some(text) = line.strip_suffix('\n') {
        (text, "")
    } else {
        (line, " [no newline]")
    };
    let _ = writeln!(diff, "{marker}{number:4} | {text}{ending}");
}

#[cfg(test)]
mod tests;
