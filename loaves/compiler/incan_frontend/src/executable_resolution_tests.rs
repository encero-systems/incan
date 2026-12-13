//! Diagnostic and dependency-chain tests for executable declaration resolution.

use super::{ExecutableResolutionError, dependency_chain, package_entries, resolve_loaf_declarations};
use crate::loaf_index::LoafIndex;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};
use std::collections::{BTreeMap, BTreeSet};

/// Construct a governed identity without source files, so diagnostics must retain its actual package owner.
fn declaration(package: &str, name: &str) -> CanonicalSymbolId {
    let mut identity = CanonicalSymbolId::module_declaration(
        vec!["api".to_owned()],
        name,
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(10, 20),
    );
    identity.origin = SymbolOrigin::Package {
        library: package.to_owned(),
        module_path: vec!["api".to_owned()],
    };
    identity
}

/// Missing providers must identify the selected declaration, not only the package that contains it.
#[test]
fn missing_provider_retains_canonical_requirement() -> Result<(), Box<dyn std::error::Error>> {
    let wanted = declaration("absent_provider", "read_bytes");
    let outcome = resolve_loaf_declarations(
        &LoafIndex::default(),
        &BTreeSet::from([wanted.clone()]),
        &BTreeSet::new(),
    );
    let error = match outcome {
        Err(error) => error,
        Ok(_) => return Err("absent provider unexpectedly resolved".into()),
    };
    let rendered = error.to_string();
    let ExecutableResolutionError::Required { source, root, .. } = error else {
        return Err("missing provider lost its checked request".into());
    };
    assert_eq!(*root, wanted);
    match *source {
        ExecutableResolutionError::UnknownPackage {
            library,
            declaration,
            chain,
        } => {
            assert_eq!(library, "absent_provider");
            assert_eq!(*declaration, wanted);
            assert_eq!(chain, vec![wanted]);
        }
        _ => return Err("missing provider lost its structured requirement".into()),
    }
    assert!(rendered.contains("pub::absent_provider::api::read_bytes"));
    assert!(rendered.contains("dependency chain"));
    Ok(())
}

/// A native identity reached as a requirement, such as a Rust trait's method that an adopter implements or a
/// Rust trait's provided default, has no Incan fragment: it resolves to nothing rather than to a missing package
/// declaration.
#[test]
fn a_native_requirement_needs_no_package_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let native = CanonicalSymbolId {
        namespace: incan_semantics_core::SymbolNamespace::Member,
        origin: SymbolOrigin::RustCrate(vec!["records".into(), "RecordSource".into(), "read".into()]),
        declaration_name: "read".into(),
        kind: SemanticSourceTargetKind::Method,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(0, 0),
    };
    let resolved = resolve_loaf_declarations(&LoafIndex::default(), &BTreeSet::from([native]), &BTreeSet::new())
        .map_err(|error| error.to_string())?;
    assert!(resolved.modules.is_empty());
    Ok(())
}

/// Cyclic declaration requirements remain finite diagnostics and retain each canonical owner once.
#[test]
fn cyclic_requester_chain_stops_without_losing_the_required_declaration() {
    let first = declaration("first", "read");
    let second = declaration("second", "read");
    let parents = BTreeMap::from([(first.clone(), second.clone()), (second.clone(), first.clone())]);
    assert_eq!(dependency_chain(&first, &parents), vec![second, first]);
}

/// A package's entries are its roots and the declarations another package requested; same-package edges stay
/// inside the entry that reached them, and a package selected only by an uncovered root keeps an empty entry.
#[test]
fn package_entries_list_only_declarations_that_cross_into_a_package() {
    let root = declaration("codecs", "hexlify");
    let helper = declaration("codecs", "nibble");
    let runtime = declaration("runtime", "append_list");
    let parents = BTreeMap::from([(helper.clone(), root.clone()), (runtime.clone(), helper.clone())]);
    let visited = BTreeSet::from([root.clone(), helper.clone(), runtime.clone()]);
    let packages = BTreeMap::from([
        ("codecs".to_owned(), "1".to_owned()),
        ("runtime".to_owned(), "1".to_owned()),
        ("uncovered".to_owned(), "1".to_owned()),
    ]);
    let entries = package_entries(&packages, &visited, &parents);
    assert_eq!(entries["codecs"], vec![vec![root.clone()]]);
    assert_eq!(entries["runtime"], vec![vec![root, helper, runtime]]);
    assert!(entries["uncovered"].is_empty());
}
