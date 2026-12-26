use std::collections::HashMap;

use incan_lang::lang::builtins;
use incan_lang::lang::derives;
use incan_lang::lang::errors;
use incan_lang::lang::keywords;
use incan_lang::lang::magic_methods;
use incan_lang::lang::operators;
use incan_lang::lang::punctuation;
use incan_lang::lang::registry::{RFC, Since};
use incan_lang::lang::surface::types::{SurfaceTypeCategory, SurfaceTypeId, SurfaceTypeOwner};
use incan_lang::lang::surface::{
    bytes_methods, constructors, dict_methods, functions, iterator_methods, result_methods, string_methods,
    types as surface_types,
};
use incan_lang::lang::testing;
use incan_lang::lang::trait_bounds;
use incan_lang::lang::traits;
use incan_lang::lang::types::{collections, numerics, stringlike};
use std::path::{Path, PathBuf};

struct RegistryRoundTrip<'a, Id, Info> {
    label: &'a str,
    expected_len: usize,
    items: &'a [Info],
    id_of: fn(&Info) -> Id,
    canonical_of: fn(&Info) -> &'static str,
    aliases_of: fn(&Info) -> &'static [&'static str],
    from_str: fn(&str) -> Option<Id>,
    as_str: fn(Id) -> &'static str,
}

fn assert_registry_round_trip<Id, Info>(registry: RegistryRoundTrip<'_, Id, Info>) -> Result<(), String>
where
    Id: Copy + Eq + std::fmt::Debug,
{
    let RegistryRoundTrip {
        label,
        expected_len,
        items,
        id_of,
        canonical_of,
        aliases_of,
        from_str,
        as_str,
    } = registry;

    assert_eq!(items.len(), expected_len, "{label} table length changed");

    let mut seen: HashMap<&'static str, Id> = HashMap::new();

    for info in items {
        let id = id_of(info);
        let canonical = canonical_of(info);
        assert_eq!(
            from_str(canonical),
            Some(id),
            "{label} canonical spelling not resolvable: {canonical}"
        );
        assert_eq!(as_str(id), canonical, "{label} as_str mismatch for {:?}", id);

        if let Some(prev) = seen.insert(canonical, id) {
            return Err(format!(
                "duplicate {label} spelling {:?}: {:?} and {:?}",
                canonical, prev, id
            ));
        }

        for &alias in aliases_of(info) {
            assert_eq!(from_str(alias), Some(id), "{label} alias not resolvable: {alias}");
            if let Some(prev) = seen.insert(alias, id) {
                return Err(format!(
                    "duplicate {label} alias spelling {:?}: {:?} and {:?}",
                    alias, prev, id
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn keywords_spellings_unique_and_resolvable() -> Result<(), String> {
    let mut seen: HashMap<&'static str, keywords::KeywordId> = HashMap::new();

    for info in keywords::KEYWORDS {
        assert_eq!(
            keywords::from_str(info.canonical),
            Some(info.id),
            "keyword canonical spelling not resolvable: {}",
            info.canonical
        );
        assert_eq!(
            keywords::as_str(info.id),
            info.canonical,
            "keyword as_str mismatch for {:?}",
            info.id
        );

        if let Some(prev) = seen.insert(info.canonical, info.id) {
            return Err(format!(
                "duplicate keyword spelling {:?}: {:?} and {:?}",
                info.canonical, prev, info.id
            ));
        }

        for &alias in info.aliases {
            assert_eq!(
                keywords::from_str(alias),
                Some(info.id),
                "keyword alias not resolvable: {}",
                alias
            );
            if let Some(prev) = seen.insert(alias, info.id) {
                return Err(format!(
                    "duplicate keyword alias spelling {:?}: {:?} and {:?}",
                    alias, prev, info.id
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn punctuation_provenance_matches_introducing_release() {
    let expected = [
        (punctuation::PunctuationId::Comma, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::Colon, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::Question, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::At, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::Pipe, RFC::_040, Since(0, 3)),
        (punctuation::PunctuationId::Dot, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::ColonColon, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::Arrow, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::FatArrow, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::Ellipsis, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::LParen, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::RParen, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::LBracket, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::RBracket, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::LBrace, RFC::_000, Since(0, 1)),
        (punctuation::PunctuationId::RBrace, RFC::_000, Since(0, 1)),
    ];

    assert_eq!(expected.len(), punctuation::PUNCTUATION.len());

    for (id, introduced_in_rfc, since) in expected {
        let info = punctuation::info_for(id);
        assert_eq!(info.introduced_in_rfc, introduced_in_rfc, "wrong RFC for {id:?}");
        assert_eq!(info.since, since, "wrong since-version for {id:?}");
    }
}

#[test]
fn collection_rust_display_bases_are_not_ordinary_source_aliases() {
    assert_eq!(
        collections::from_rust_display_base("std::collections::HashSet"),
        Some(collections::CollectionTypeId::Set)
    );
    assert_eq!(
        collections::from_rust_display_base("HashMap"),
        Some(collections::CollectionTypeId::Dict)
    );
    assert_eq!(collections::from_str("HashSet"), None);
}

/// A derive implements the Rust trait, so a bound spelled with the same name must lower to that Rust trait.
///
/// A source-owned builtin trait (one with a `std.derives` source module) otherwise lowers to the generated
/// `__incan_std` trait, which no derived type implements and which a plain program never materializes (#1374).
#[test]
fn derivable_source_owned_traits_have_rust_bound_mappings() {
    for derive in derives::DERIVES {
        let Some(trait_id) = traits::from_str(derive.canonical) else {
            continue;
        };
        if traits::source_module(trait_id).is_none() {
            continue;
        }
        assert!(
            trait_bounds::incan_to_rust(derive.canonical).is_some(),
            "derivable source-owned trait `{}` has no Rust trait-bound mapping",
            derive.canonical
        );
    }
    assert_eq!(
        trait_bounds::incan_to_rust(traits::as_str(traits::TraitId::Default)),
        Some(trait_bounds::rust::DEFAULT)
    );
    assert_eq!(
        trait_bounds::rust_path(trait_bounds::TraitBoundId::Default),
        Some(trait_bounds::rust::DEFAULT)
    );
}

/// `Awaitable` is a builtin trait with no source module, so nothing else would route the bound to a Rust trait; the
/// async runtime's `Awaitable<T>` is where `F with Awaitable[T]` must land for `await` inside such a function to
/// compile (RFC 039, #1711).
#[test]
fn awaitable_bound_lowers_to_the_async_runtime_trait() {
    assert_eq!(traits::source_module(traits::TraitId::Awaitable), None);
    assert_eq!(
        trait_bounds::incan_to_rust(traits::as_str(traits::TraitId::Awaitable)),
        Some(trait_bounds::rust::AWAITABLE)
    );
    assert_eq!(
        trait_bounds::rust_to_incan(trait_bounds::rust::AWAITABLE),
        Some(traits::as_str(traits::TraitId::Awaitable))
    );
}

#[test]
fn surface_types_have_explicit_ownership_metadata() {
    for info in surface_types::SURFACE_TYPES {
        let id = info.item.id;

        assert_eq!(surface_types::owner(id), info.ownership.owner);
        assert_eq!(surface_types::category(id), info.ownership.category);
        assert_eq!(surface_types::stdlib_module_path(id), info.ownership.stdlib_module_path);
        assert!(
            !info.ownership.rationale.trim().is_empty(),
            "surface type {:?} must explain why incan_lang owns its spelling",
            id
        );
    }

    let globally_available: Vec<SurfaceTypeId> = surface_types::SURFACE_TYPES
        .iter()
        .filter(|info| surface_types::is_global(info.item.id))
        .map(|info| info.item.id)
        .collect();
    assert_eq!(
        globally_available,
        vec![
            SurfaceTypeId::Vec,
            SurfaceTypeId::HashMap,
            SurfaceTypeId::ValidationError
        ]
    );

    let interop_types: Vec<SurfaceTypeId> = surface_types::types_for_owner(SurfaceTypeOwner::Interop)
        .map(|info| info.item.id)
        .collect();
    assert_eq!(interop_types, vec![SurfaceTypeId::Vec, SurfaceTypeId::HashMap]);

    let web_types: Vec<SurfaceTypeId> = surface_types::types_in_category(SurfaceTypeCategory::Web)
        .map(|info| info.item.id)
        .collect();
    assert_eq!(
        web_types,
        vec![
            SurfaceTypeId::App,
            SurfaceTypeId::Response,
            SurfaceTypeId::Html,
            SurfaceTypeId::Json,
            SurfaceTypeId::Query,
            SurfaceTypeId::Path,
            SurfaceTypeId::Body,
            SurfaceTypeId::Request,
        ]
    );

    let validation_types: Vec<SurfaceTypeId> = surface_types::types_in_category(SurfaceTypeCategory::Validation)
        .map(|info| info.item.id)
        .collect();
    assert_eq!(validation_types, vec![SurfaceTypeId::ValidationError]);
}

// -------------------------------------------------------------------------------------------------
// Drift guardrails for closed-set vocabulary (string literals).
// -------------------------------------------------------------------------------------------------

/// The repository root: the crate lives at `loaves/kernel/incan_lang`, three levels below it.
fn repo_root() -> Result<PathBuf, String> {
    let Some(root) = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return Err("INVARIANT: repo root missing — CARGO_MANIFEST_DIR chain must resolve during tests".to_string());
    };
    Ok(root.to_path_buf())
}

/// Collect the production Rust sources beneath one ring directory.
///
/// A `tests` directory, a directory whose name ends in `_tests`, a `tests.rs` module and a module whose file name ends
/// in `_tests.rs` are test code and stay outside the guard, which is about product code. A root that does not exist is
/// a broken guard, not an empty one, so the walk refuses it instead of quietly scanning nothing.
fn collect_rs_files(root: &Path) -> Vec<PathBuf> {
    assert!(
        root.is_dir(),
        "guardrail scan root {} does not exist; the compiler layers moved and this test did not follow",
        root.display()
    );
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            if path.is_dir() {
                if !is_test_directory(name) {
                    stack.push(path);
                }
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
                && name != "tests.rs"
                && !name.ends_with("_tests.rs")
            {
                files.push(path);
            }
        }
    }
    files
}

/// Whether a directory named `name` holds test code: `tests`, or a name ending in `_tests`.
fn is_test_directory(name: &str) -> bool {
    name == "tests" || name.ends_with("_tests")
}

/// Recognize a single physical Rust symbol bound to a named owner, never an inline vocabulary decision.
///
/// These constants belong beside Rust path/protocol construction. The declaration must have one literal value and
/// an explicit RUST_<OWNER>_SYMBOL name; ordinary constants, expressions and matches retain strict enforcement.
fn is_owned_rust_symbol(line: &str, literal: &str) -> bool {
    let declaration = line.trim().strip_prefix("pub(crate) ").unwrap_or(line.trim());
    let Some(declaration) = declaration.strip_prefix("const RUST_") else {
        return false;
    };
    let Some((owner, value)) = declaration.split_once("_SYMBOL: &str = ") else {
        return false;
    };
    !owner.is_empty()
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        && value == format!("\"{literal}\";")
}

/// Find unowned Incan vocabulary literals; physical Rust symbols must name their owner at a constant declaration.
fn find_string_literals(paths: &[PathBuf], literals: &[&str]) -> Vec<String> {
    /// Whole-line comments describe spellings without supplying compiler decisions.
    fn is_comment_line(line: &str) -> bool {
        let trimmed = line.trim_start();
        trimmed.starts_with("//") || trimmed.starts_with("///") || trimmed.starts_with("//!")
    }

    let mut hits: Vec<String> = Vec::new();
    for path in paths {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            if is_comment_line(line) {
                continue;
            }
            for &literal in literals {
                let needle = format!("\"{literal}\"");
                if line.contains(&needle) && !is_owned_rust_symbol(line, literal) {
                    hits.push(format!("{}:{}: {}", path.display(), idx + 1, line.trim()));
                }
            }
        }
    }
    hits
}

/// The active Rust compiler layers: checking, native planning, session orchestration, MIR adaptation and the LSP.
fn compiler_layer_rs_files() -> Result<Vec<PathBuf>, String> {
    let root = repo_root()?;
    let targets = [
        root.join("loaves/compiler/incan_frontend/src"),
        root.join("loaves/compiler/incan_mir_plan/src"),
        root.join("loaves/compiler/incan_driver/src"),
        root.join("loaves/toolchain/incan-rustc-driver/src"),
        root.join("loaves/toolchain/incan-lsp/src"),
    ];
    let mut files = Vec::new();
    for dir in &targets {
        files.extend(collect_rs_files(dir));
    }
    Ok(files)
}

/// Incan trait/derive decisions use registry identities; physical Rust traits name their ABI owner explicitly.
#[test]
fn no_builtin_trait_string_literals_in_compiler_layers() -> Result<(), String> {
    assert!(is_owned_rust_symbol(
        "const RUST_CLONE_SYMBOL: &str = \"Clone\";",
        "Clone"
    ));
    assert!(!is_owned_rust_symbol("const CLONE_SYMBOL: &str = \"Clone\";", "Clone"));
    assert!(!is_owned_rust_symbol("derive == \"Clone\"", "Clone"));
    let files = compiler_layer_rs_files()?;

    let trait_literals = [
        "Copy",
        "Debug",
        "Display",
        "Eq",
        "PartialEq",
        "Ord",
        "PartialOrd",
        "Hash",
        "Clone",
        "Default",
        "From",
        "Into",
        "TryFrom",
        "TryInto",
        "Iterator",
        "IntoIterator",
        "Error",
        "Iterable",
        "Sum",
    ];

    let hits = find_string_literals(&files, &trait_literals);
    assert!(
        hits.is_empty(),
        "Incan trait/derive choices must come from incan_lang registries; physical Rust symbols must name their owners; found:\n{}",
        hits.join("\n")
    );
    Ok(())
}

/// Lowering and the native plan read derive lists through `incan_lang::lang::derives`, never by spelling a trait name.
///
/// The wire-shape descriptions under `records/schema_*` name plan record variants, one of which is spelled `Copy`;
/// those are data about the plan's own records rather than derive decisions, so the scan leaves them out.
#[test]
fn no_derive_name_string_literals_in_lowering_and_native_plan() -> Result<(), String> {
    let root = repo_root()?;
    let mut files = Vec::new();
    for dir in [
        "loaves/compiler/incan_lowering/src",
        "loaves/compiler/incan_mir_plan_native/src",
    ] {
        files.extend(collect_rs_files(&root.join(dir)));
    }
    files.retain(|path| {
        !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("schema_"))
    });
    let derive_literals = [
        "Clone",
        "Copy",
        "Debug",
        "Default",
        "Display",
        "Eq",
        "PartialEq",
        "Ord",
        "PartialOrd",
        "Hash",
    ];

    let hits = find_string_literals(&files, &derive_literals);
    assert!(
        hits.is_empty(),
        "derive and trait names must come from incan_lang::lang::derives; found:\n{}",
        hits.join("\n")
    );
    Ok(())
}

/// Constructors come from Incan's registry, while named physical Rust symbols retain their distinct owners.
#[test]
fn no_constructor_string_literals_in_compiler_layers() -> Result<(), String> {
    assert!(is_owned_rust_symbol(
        "const RUST_RESULT_OK_SYMBOL: &str = \"Ok\";",
        "Ok"
    ));
    assert!(!is_owned_rust_symbol("const RESULT_OK_SYMBOL: &str = \"Ok\";", "Ok"));
    assert!(!is_owned_rust_symbol(
        "const RUST_RESULT_OK_SYMBOL: &str = \"Some\";",
        "Ok"
    ));
    assert!(!is_owned_rust_symbol("let name = \"Ok\";", "Ok"));
    assert!(!is_owned_rust_symbol("\"Ok\" => true,", "Ok"));
    let files = compiler_layer_rs_files()?;

    let constructor_literals = ["Ok", "Err", "Some", "None"];
    let hits = find_string_literals(&files, &constructor_literals);
    assert!(
        hits.is_empty(),
        "constructor spellings must come from incan_lang::lang::surface::constructors; found:\n{}",
        hits.join("\n")
    );
    Ok(())
}

#[test]
fn no_frozen_collection_string_literals_in_compiler_layers() -> Result<(), String> {
    let files = compiler_layer_rs_files()?;

    let frozen_literals = ["FrozenList", "FrozenSet", "FrozenDict"];
    let hits = find_string_literals(&files, &frozen_literals);
    assert!(
        hits.is_empty(),
        "frozen collection spellings must come from incan_lang::lang::types::collections; found:\n{}",
        hits.join("\n")
    );
    Ok(())
}

/// A registry round trip with its identifier and item types erased, so registries of different types share one table.
trait RoundTrip: Sync {
    fn check(&self) -> Result<(), String>;
}

impl<Id, Info> Clone for RegistryRoundTrip<'_, Id, Info> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Id, Info> Copy for RegistryRoundTrip<'_, Id, Info> {}

impl<Id, Info: Sync> RoundTrip for RegistryRoundTrip<'static, Id, Info>
where
    Id: Copy + Eq + std::fmt::Debug,
{
    fn check(&self) -> Result<(), String> {
        assert_registry_round_trip(*self)
    }
}

/// Every registry's spellings are unique and resolve, canonical and alias alike; each row is named after the test it
/// replaces.
#[test]
fn registry_spellings_are_unique_and_resolvable() {
    let failures: Vec<String> = REGISTRIES
        .iter()
        .filter_map(|(name, registry)| {
            let problem = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| registry.check())) {
                Ok(Ok(())) => return None,
                Ok(Err(problem)) => problem,
                Err(payload) => payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
                    .unwrap_or_default(),
            };
            Some(format!("{name}: {problem}"))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} registry row(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Method registries resolve the spellings their tests named, beyond the round trip.
#[test]
fn method_registries_resolve_their_named_spellings() {
    // string_methods_spellings_unique_and_resolvable
    assert_eq!(
        string_methods::from_str("encode"),
        Some(string_methods::StringMethodId::Encode),
        "the #1668 text return trip starts at str.encode"
    );
    // bytes_methods_spellings_unique_and_resolvable
    assert_eq!(
        bytes_methods::from_str("decode"),
        Some(bytes_methods::BytesMethodId::Decode),
        "the #1668 text return trip ends at bytes.decode"
    );
    // dict_methods_spellings_unique_and_resolvable
    assert_eq!(
        dict_methods::from_str("contains_key"),
        Some(dict_methods::DictMethodId::ContainsKey),
        "mutable Dict answers contains_key like FrozenDict (#1668)"
    );
}

const REGISTRIES: &[(&str, &dyn RoundTrip)] = &[
    (
        "builtins_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "builtin",
            expected_len: 18,
            items: builtins::BUILTIN_FUNCTIONS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: builtins::from_str,
            as_str: builtins::as_str,
        },
    ),
    (
        "exceptions_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "exception",
            expected_len: 7,
            items: errors::EXCEPTIONS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: errors::from_str,
            as_str: errors::as_str,
        },
    ),
    (
        "operators_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "operator",
            expected_len: 42,
            items: operators::OPERATORS,
            id_of: |info| info.id,
            canonical_of: |info| info.spellings[0],
            aliases_of: |info| &info.spellings[1..],
            from_str: operators::from_str,
            as_str: |id| operators::info_for(id).spellings[0],
        },
    ),
    (
        "punctuation_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "punctuation",
            expected_len: 16,
            items: punctuation::PUNCTUATION,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: punctuation::from_str,
            as_str: punctuation::as_str,
        },
    ),
    (
        "types_spellings_unique_and_resolvable: stringlike",
        &RegistryRoundTrip {
            label: "stringlike",
            expected_len: 5,
            items: stringlike::STRING_LIKE_TYPES,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: stringlike::from_str,
            as_str: stringlike::as_str,
        },
    ),
    (
        "types_spellings_unique_and_resolvable: numeric",
        &RegistryRoundTrip {
            label: "numeric",
            expected_len: 15,
            items: numerics::NUMERIC_TYPES,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: numerics::from_str,
            as_str: numerics::as_str,
        },
    ),
    (
        "types_spellings_unique_and_resolvable: collection",
        &RegistryRoundTrip {
            label: "collection",
            expected_len: 10,
            items: collections::COLLECTION_TYPES,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: collections::from_str,
            as_str: collections::as_str,
        },
    ),
    (
        "derives_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "derive",
            expected_len: 12,
            items: derives::DERIVES,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |_| &[],
            from_str: derives::from_str,
            as_str: derives::as_str,
        },
    ),
    (
        "traits_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "trait",
            expected_len: 19,
            items: traits::TRAITS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |_| &[],
            from_str: traits::from_str,
            as_str: traits::as_str,
        },
    ),
    (
        "magic_methods_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "magic method",
            expected_len: 13,
            items: magic_methods::MAGIC_METHODS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |_| &[],
            from_str: magic_methods::from_str,
            as_str: magic_methods::as_str,
        },
    ),
    (
        "comparison_dunders_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "comparison dunder",
            expected_len: 6,
            items: magic_methods::COMPARISON_DUNDERS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |_| &[],
            from_str: magic_methods::comparison_from_str,
            as_str: magic_methods::comparison_as_str,
        },
    ),
    (
        "constructors_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "constructor",
            expected_len: 4,
            items: constructors::CONSTRUCTORS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: constructors::from_str,
            as_str: constructors::as_str,
        },
    ),
    (
        "surface_functions_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "surface function",
            expected_len: 10,
            items: functions::SURFACE_FUNCTIONS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: functions::from_str,
            as_str: functions::as_str,
        },
    ),
    (
        "iterator_methods_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "iterator method",
            expected_len: 21,
            items: iterator_methods::ITERATOR_METHODS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: iterator_methods::from_str,
            as_str: iterator_methods::as_str,
        },
    ),
    (
        "string_methods_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "string method",
            expected_len: 14,
            items: string_methods::STRING_METHODS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: string_methods::from_str,
            as_str: string_methods::as_str,
        },
    ),
    (
        "bytes_methods_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "bytes method",
            expected_len: 3,
            items: bytes_methods::BYTES_METHODS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: bytes_methods::from_str,
            as_str: bytes_methods::as_str,
        },
    ),
    (
        "dict_methods_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "dict method",
            expected_len: 9,
            items: dict_methods::DICT_METHODS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: dict_methods::from_str,
            as_str: dict_methods::as_str,
        },
    ),
    (
        "result_methods_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "result method",
            expected_len: 10,
            items: result_methods::RESULT_METHODS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: result_methods::from_str,
            as_str: result_methods::as_str,
        },
    ),
    (
        "testing_assert_helpers_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "testing assert helper",
            expected_len: 9,
            items: testing::TESTING_ASSERT_HELPERS,
            id_of: |info| info.id,
            canonical_of: |info| info.canonical,
            aliases_of: |info| info.aliases,
            from_str: testing::assert_helper_from_str,
            as_str: testing::assert_helper_as_str,
        },
    ),
    (
        "surface_types_spellings_unique_and_resolvable",
        &RegistryRoundTrip {
            label: "surface type",
            expected_len: 23,
            items: surface_types::SURFACE_TYPES,
            id_of: |info| info.item.id,
            canonical_of: |info| info.item.canonical,
            aliases_of: |info| info.item.aliases,
            from_str: surface_types::from_str,
            as_str: surface_types::as_str,
        },
    ),
];
