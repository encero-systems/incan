//! Lexically select caller paths from the Rust source files admitted by Oven.

use std::collections::BTreeMap;

use incan_lang::lang::stdlib::STDLIB_ROOT;
use rustc_lexer::{FrontmatterAllowed, TokenKind};

use crate::rust_caller::{BLOCKING_MODULE, CALLER_MODULE, INCAN_MODULE};

/// Read Rust tokens without granting strings or comments the authority to name a native item.
pub(super) fn rust_tokens(source: &str) -> Vec<&str> {
    let mut rest = source;
    rustc_lexer::tokenize(source, FrontmatterAllowed::No)
        .filter_map(|token| {
            let (text, next) = rest.split_at(token.len as usize);
            rest = next;
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => None,
                TokenKind::Literal { .. } => Some(""),
                TokenKind::RawIdent => Some(text.trim_start_matches("r#")),
                _ => Some(text),
            }
        })
        .collect()
}

/// Select direct paths and nested use trees under the reserved caller module.
pub(super) fn collect_references(
    source: &str,
    file: &str,
    references: &mut BTreeMap<String, BTreeMap<String, String>>,
) {
    let tokens = rust_tokens(source);
    for (index, token) in tokens.iter().copied().enumerate() {
        if token == "use" {
            visit_use_tree(&mut &tokens[index + 1..], &mut Vec::new(), file, references);
        }
        if let Some([INCAN_MODULE, ":", ":", STDLIB_ROOT, ..]) = tokens.get(index..) {
            remember(&[INCAN_MODULE, STDLIB_ROOT], file, references);
        }
        let Some([name, ":", ":", CALLER_MODULE, ":", ":", namespace, ":", ":", item, ..]) = tokens.get(index..) else {
            continue;
        };
        remember(&[name, CALLER_MODULE, namespace, item], file, references);
    }
}

/// Walk the path prefix shared by branches of a Rust use tree, writing only each fully specified caller item.
fn visit_use_tree<'a>(
    tokens: &mut &[&'a str],
    path: &mut Vec<&'a str>,
    file: &str,
    references: &mut BTreeMap<String, BTreeMap<String, String>>,
) {
    let prefix = path.len();
    if prefix == 0
        && let [":", ":", remaining @ ..] = *tokens
    {
        *tokens = remaining;
    }
    while let [name, ":", ":", remaining @ ..] = *tokens {
        if !is_name(name) {
            break;
        }
        path.push(name);
        *tokens = remaining;
    }
    match *tokens {
        ["{", remaining @ ..] => {
            *tokens = remaining;
            loop {
                visit_use_tree(tokens, path, file, references);
                match *tokens {
                    [",", remaining @ ..] => *tokens = remaining,
                    ["}", remaining @ ..] => {
                        *tokens = remaining;
                        break;
                    }
                    _ => break,
                }
            }
        }
        [name, remaining @ ..] if is_name(name) || *name == "*" => {
            path.push(name);
            remember(path, file, references);
            *tokens = match remaining {
                ["as", _, tail @ ..] => tail,
                _ => remaining,
            };
        }
        _ => {}
    }
    path.truncate(prefix);
}

/// Admit the Rust library spelling and one caller item. A glob is recorded so Oven can diagnose the missing item names.
fn remember(path: &[&str], file: &str, references: &mut BTreeMap<String, BTreeMap<String, String>>) {
    if let [INCAN_MODULE, STDLIB_ROOT, ..] = path {
        references
            .entry(INCAN_MODULE.into())
            .or_default()
            .entry(STDLIB_ROOT.into())
            .or_insert_with(|| file.to_owned());
        return;
    }
    let [library, CALLER_MODULE, namespace, item, ..] = path else {
        return;
    };
    if matches!(*namespace, INCAN_MODULE | BLOCKING_MODULE)
        && is_name(library)
        && (is_name(item) || *item == "*")
        && *item != "self"
    {
        let item = if *namespace == BLOCKING_MODULE {
            format!("{BLOCKING_MODULE}::{item}")
        } else {
            (*item).to_owned()
        };
        references
            .entry(library.trim_start_matches("r#").to_owned())
            .or_default()
            .entry(item)
            .or_insert_with(|| file.to_owned());
    }
}

/// Accept Rust lexer identifier tokens without accepting punctuation or numbers as names.
pub(super) fn is_name(text: &str) -> bool {
    matches!(
        rustc_lexer::tokenize(text, FrontmatterAllowed::No)
            .next()
            .map(|token| token.kind),
        Some(TokenKind::Ident | TokenKind::RawIdent)
    )
}
