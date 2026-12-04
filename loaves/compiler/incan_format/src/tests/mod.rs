//! Formatter tests: one module per subject, sharing the helpers in `helpers`.

use super::{
    FormatConfig, FormatError, NormalizedLineBuffer, check_formatted, count_line_comments, diagnostics, format_diff,
    format_parsed_source_with_config, format_source, format_source_with_config,
};
use incan_syntax::ast::{Declaration, Program};
use incan_syntax::{lexer, parser};

mod helpers;

mod comments_and_blank_lines;
mod declarations;
mod entry_points_imports_and_spacing;
mod expressions_and_calls;
mod inline_match_arms;
mod statements_and_patterns;

use helpers::{Check, FormatCase, assert_format_round_trip_lex_parse, program_from_source, run_format_cases};
