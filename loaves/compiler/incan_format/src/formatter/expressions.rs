//! Expression formatting: expressions, literals, operators, patterns, match arms, and types.

use incan_lang::lang::keywords;
use incan_semantics_core::SurfaceFeatureKey;
use incan_syntax::ast::{
    BinaryOp, CallArg, ComprehensionClause, DictComp, DictEntry, Expr, FStringFormat, FStringPart, GeneratorExpr,
    IfExpr, ListComp, ListEntry, Literal, LoopExpr, MatchArm, MatchBody, Param, PartialArg, PartialExpr, Pattern,
    PatternArg, RaceForBody, RaceForExpr, SliceExpr, Span, Spanned, Statement, SurfaceExpr, SurfaceExprPayload, Type,
    UnaryOp,
};

use super::Formatter;

mod calls_and_chains;
mod expression_forms;
mod literals_patterns_types;

struct MethodChainSegment<'a> {
    method: &'a str,
    type_args: &'a [Spanned<Type>],
    args: &'a [CallArg],
}

/// Escape a structured string value for the requested delimiter.
fn escape_string(s: &str, delimiter: &str) -> String {
    let mut result = String::new();
    for c in s.chars() {
        match c {
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            '\\' => result.push_str("\\\\"),
            c if delimiter.starts_with(c) => {
                result.push('\\');
                result.push(c);
            }
            c if incan_syntax::source_security::bidirectional_control_name(c).is_some() => {
                result.push_str(&incan_syntax::source_security::unicode_scalar_escape(c));
            }
            c => result.push(c),
        }
    }
    result
}

/// Escape an f-string literal segment so formatter output stays parseable and semantically stable.
///
/// Unlike ordinary strings, `{` and `}` are control characters in f-strings and must be doubled when emitted as
/// literal text. We also preserve escaped control characters (`\n`, `\r`, `\t`) as textual escapes instead of
/// materializing physical whitespace in formatter output.
fn escape_fstring_literal(s: &str) -> String {
    let mut result = String::new();
    for c in s.chars() {
        match c {
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            '\\' => result.push_str("\\\\"),
            '"' => result.push_str("\\\""),
            '{' => result.push_str("{{"),
            '}' => result.push_str("}}"),
            c if incan_syntax::source_security::bidirectional_control_name(c).is_some() => {
                result.push_str(&incan_syntax::source_security::unicode_scalar_escape(c));
            }
            c => result.push(c),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{escape_fstring_literal, escape_string};

    /// Structured string values keep bidirectional controls visible when the formatter emits source.
    #[test]
    fn string_escapes_never_emit_raw_bidirectional_controls() {
        let value = "left\u{202e}{right}";
        assert_eq!(escape_string(value, "\""), "left\\u{202e}{right}");
        assert_eq!(escape_fstring_literal(value), "left\\u{202e}{{right}}");
    }
}
