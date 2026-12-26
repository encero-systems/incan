//! The `map_entry` preview lint finds a presence test that guards an insert or an index of the same key, and nothing
//! else. The survey entry at the end runs the rule over every Incan source of the repository and prints the sites.

use super::map_entry_sites;
use crate::diagnostics::CompileError;

/// The lint sites of `source`, with every tested value taken as a dict.
fn sites(source: &str) -> Result<Vec<CompileError>, String> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    Ok(map_entry_sites(&program, &|_| true))
}

#[test]
fn a_test_then_insert_names_setdefault() -> Result<(), String> {
    let found = sites(
        "def bump(mut counts: dict[str, int], word: str) -> None:\n    if word not in counts:\n        counts[word] = 0\n    counts[word] += 1\n",
    )?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains("`word not in counts`"), "{found:?}");
    assert!(
        found[0]
            .hints()
            .iter()
            .any(|hint| hint.contains("counts.setdefault(word, default)")),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn a_test_then_index_names_get() -> Result<(), String> {
    let found = sites(
        "def read(table: dict[str, int], key: str) -> int:\n    if key in table:\n        return table[key] + 1\n    return 0\n\ndef grow(mut table: dict[str, int]) -> None:\n    for key in [\"a\"]:\n        if \"a\" in table:\n            table[\"a\"] += 1\n",
    )?;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found
            .iter()
            .all(|site| site.hints().iter().any(|hint| hint.contains(".get("))),
        "{found:?}"
    );
    Ok(())
}

/// A different key, a different dict, a test that guards neither, and a key that a second evaluation could change are
/// not sites.
#[test]
fn other_keys_dicts_and_computed_keys_are_not_sites() -> Result<(), String> {
    let found = sites(
        "def other(mut a: dict[str, int], mut b: dict[str, int], k: str, j: str) -> int:\n    if k not in a:\n        a[j] = 0\n    if k not in a:\n        b[k] = 0\n    if k in a:\n        return 1\n    if key(k) in a:\n        return a[key(k)]\n    return 0\n",
    )?;
    assert!(found.is_empty(), "{found:?}");
    Ok(())
}

/// Each site carries the lint's stable code and is advisory.
#[test]
fn sites_are_preview_lints_with_their_code() -> Result<(), String> {
    let found = sites("def f(mut d: dict[int, int]) -> None:\n    if 1 not in d:\n        d[1] = 2\n")?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].kind, crate::diagnostics::ErrorKind::Lint);
    assert_eq!(found[0].stable_code(), Some("INCAN-T0152"));
    Ok(())
}

/// The repository survey: run the rule over every `.incn` file under the repository root and print one line per site
/// as `path:line: message`. Run it by name; it is ignored in an ordinary test run.
#[test]
#[ignore = "repository survey for the map_entry preview lint"]
fn survey_the_repository_for_map_entry_sites() -> Result<(), Box<dyn std::error::Error>> {
    let start = std::env::current_dir()?;
    let root = start
        .ancestors()
        .find(|folder| folder.join("loaves").is_dir() && folder.join("workspaces").is_dir())
        .ok_or("no repository root above the test's folder")?
        .to_path_buf();
    let mut pending = vec![root.clone()];
    let mut files = Vec::new();
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let path = entry?.path();
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            if path.is_dir() && !name.starts_with('.') && name != "target" {
                pending.push(path);
            } else if name.ends_with(".incn") {
                files.push(path);
            }
        }
    }
    files.sort();
    let (mut total, mut unparsed) = (0, 0);
    for path in files {
        let source = std::fs::read_to_string(&path)?;
        let Ok(found) = sites(&source) else {
            unparsed += 1;
            continue;
        };
        for site in found {
            let line = source[..site.span.start.min(source.len())].matches('\n').count() + 1;
            let shown = path.strip_prefix(&root).unwrap_or(&path).display();
            println!("map_entry {shown}:{line}: {}", site.message);
            total += 1;
        }
    }
    println!("map_entry sites: {total}; files that did not parse: {unparsed}");
    Ok(())
}
