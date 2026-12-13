//! Project authored Rust caller references and their checked Incan declaration identities for Oven.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use incan_frontend::library_manifest::LibraryManifest;
use rustc_lexer::{FrontmatterAllowed, TokenKind};
use serde_json::json;

const CALLER_MODULE: &str = "caller";
const INCAN_MODULE: &str = "incan";
const CALLEE_CRATE: &str = "__incan_callee";

/// Read only the Rust files Oven selected for the request. The compiler's lexer owns identifier, literal and comment
/// boundaries so references in documentation and string data cannot reserve a caller export.
pub(crate) fn references(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut references = BTreeMap::<String, BTreeMap<String, String>>::new();
    for path in arguments {
        let source = fs::read_to_string(path)?;
        collect_references(&source, path, &mut references);
    }
    println!("{}", serde_json::to_string(&references)?);
    Ok(())
}

/// Validate the requested exports against the ordinary checked native facade, and select their canonical source map.
/// The generated projection uses these names through Rust's native types and carries no frontend or HIR state.
pub(crate) fn exports(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, names @ ..] = arguments else {
        return Err("caller projection needs a compiled Incan library".into());
    };
    let manifest = LibraryManifest::read_from_path(Path::new(path))?;
    let public = crate::library_exports::public_names(&manifest);
    let graph = &manifest.contract_metadata.identity_graph;
    let mut source_map = BTreeMap::new();
    for name in names {
        if !public.contains(name.as_str()) {
            return Err(format!(
                "Loaf `{}` has no representable public caller item `{name}`",
                manifest.name
            )
            .into());
        }
        let canonical = graph
            .entry_for_public_name(name)
            .and_then(|entry| entry.canonical.as_ref())
            .filter(|_| graph.canonical_for_public_name(name).is_some())
            .ok_or_else(|| format!("Loaf `{}` has no unique checked caller item `{name}`", manifest.name))?;
        source_map.insert(name, canonical);
    }
    let source = carrier_source(names);
    println!(
        "{}",
        json!({
            "package": manifest.name,
            "version": manifest.version,
            "compiler": manifest.incan_version,
            "manifest_format": manifest.manifest_format,
            "source_map": source_map,
            "source": source,
            "callee_extern": CALLEE_CRATE,
        })
    );
    Ok(())
}

/// Generate the Rust carrier for the selected checked names. Legacy native references keep the original exports
/// under their root spelling when one Rust unit uses the ordinary and caller projections together.
fn carrier_source(names: &[String]) -> String {
    let mut source =
        format!("pub use {CALLEE_CRATE}::*;\npub mod {CALLER_MODULE} {{\n    pub mod {INCAN_MODULE} {{\n",);
    for name in names {
        source.push_str(&format!("        pub use {CALLEE_CRATE}::r#{name};\n"));
    }
    source.push_str("    }\n}\n");
    source
}

/// Select direct paths and nested use trees under the reserved caller module.
fn collect_references(source: &str, file: &str, references: &mut BTreeMap<String, BTreeMap<String, String>>) {
    let mut rest = source;
    let tokens = rustc_lexer::tokenize(source, FrontmatterAllowed::No)
        .filter_map(|token| {
            let (text, next) = rest.split_at(token.len as usize);
            rest = next;
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => None,
                TokenKind::Literal { .. } => Some(""),
                _ => Some(text),
            }
        })
        .collect::<Vec<_>>();
    for (index, token) in tokens.iter().copied().enumerate() {
        if token == "use" {
            visit_use_tree(&mut &tokens[index + 1..], &mut Vec::new(), file, references);
        }
        let Some(
            [
                name,
                ":",
                ":",
                CALLER_MODULE,
                ":",
                ":",
                INCAN_MODULE,
                ":",
                ":",
                item,
                ..,
            ],
        ) = tokens.get(index..)
        else {
            continue;
        };
        remember(&[name, CALLER_MODULE, INCAN_MODULE, item], file, references);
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
    let [library, CALLER_MODULE, INCAN_MODULE, item, ..] = path else {
        return;
    };
    if is_name(library) && (is_name(item) || *item == "*") && *item != "self" {
        references
            .entry(library.trim_start_matches("r#").to_owned())
            .or_default()
            .entry(item.trim_start_matches("r#").to_owned())
            .or_insert_with(|| file.to_owned());
    }
}

/// Accept Rust lexer identifier tokens without accepting punctuation or numbers as names.
fn is_name(text: &str) -> bool {
    matches!(
        rustc_lexer::tokenize(text, FrontmatterAllowed::No)
            .next()
            .map(|token| token.kind),
        Some(TokenKind::Ident | TokenKind::RawIdent)
    )
}
