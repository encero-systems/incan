//! Native trait adoption follows checked imports and refuses each unsupported declaration shape explicitly.

use super::{NativeTraitOwner, TypeChecker};
use crate::ast::{Declaration, Program, Span};
use crate::loaf_index::LoafIndex;
use crate::symbols::{RustImportBindingKind, RustItemInfo, Symbol, SymbolKind};
use incan_lang::interop::{
    RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustTraitAssoc, RustTraitInfo, RustTypeInfo,
    RustVisibility,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Parse a standalone declaration fixture without introducing a second import or type authority.
fn program(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// One method-only trait, supplied through the same admitted metadata table as a compiled Rust dependency.
fn native_trait() -> RustItemMetadata {
    RustItemMetadata {
        canonical_path: "native::Reader".into(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Trait(RustTraitInfo {
            is_in_prelude: false,
            is_auto_trait: Some(false),
            compiler_provided: false,
            implementation_templates_complete: true,
            type_params: Vec::new(),
            bounds: Vec::new(),
            items: vec![RustTraitAssoc::Function {
                name: "read".into(),
                signature: RustFunctionSig {
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: vec![RustParam {
                        name: Some("self".into()),
                        type_display: "&Self".into(),
                    }],
                    return_type: "i64".into(),
                    is_async: false,
                    is_unsafe: false,
                    receiver_contract: None,
                },
            }],
            implementations: Vec::new(),
            derive_macro: None,
        }),
    }
}

/// Check a direct or reexported trait adoption against its admitted native declaration.
fn adoption(source: &str, metadata: RustItemMetadata) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(&BTreeSet::new(), BTreeMap::from([("native::Reader".into(), metadata)]));
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let facade = program("pub from rust::native import Reader\n")?;
    if let Err(errors) = checker.check_test_program_with_imports(&program(source)?, &[("facade", &facade)]) {
        checker.errors = errors;
    }
    Ok(checker)
}

/// Direct, forwarded and renamed bindings adopt one declaration; unsupported member shapes stay refused.
#[test]
fn native_trait_adoptions_keep_checked_imports() -> Result<(), Box<dyn std::error::Error>> {
    for import in [
        "from rust::native import Reader",
        "from facade import Reader",
        "from facade import Reader as Contract",
    ] {
        let bound = if import.ends_with("Contract") {
            "Contract"
        } else {
            "Reader"
        };
        let source = format!("{import}\nclass Source with {bound}:\n    def read(self) -> int:\n        return 1\n");
        let checker = adoption(&source, native_trait())?;
        assert!(checker.errors.is_empty(), "{source}: {:?}", checker.errors);
        let adopted = checker
            .type_info
            .declarations
            .body_ir_trait_adoptions
            .get("Source")
            .ok_or("missing adoption")?;
        assert_eq!(adopted.len(), 1);
        assert_eq!(adopted[0].trait_identity.declaration_name, "Reader");
        assert_eq!(adopted[0].methods.as_ref().map(Vec::len), Some(1));
    }
    forwarded_bindings_read_admitted_trait_metadata()?;
    adoption_refusals_name_the_failed_input()?;
    Ok(())
}

/// Every refusal names the guard input without treating missing identity as a generic-trait declaration.
fn adoption_refusals_name_the_failed_input() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        "from rust::native import Reader\nclass Source with Reader:\n    def read(self) -> int:\n        return 1\n";
    let parsed = program(source)?;
    let Declaration::Class(class) = &parsed.declarations[1].node else {
        return Err("missing adopting class".into());
    };
    let bound = &class.traits[0];

    // ---- Adoption guard inputs ----
    for (input, reason) in [
        ("metadata", "missing admitted trait metadata"),
        ("Reader", "missing checked trait symbol identity"),
        ("Source", "missing checked adopter symbol identity"),
        ("generic owner", "the adopting type has type parameters"),
        ("generic trait", "the trait has type parameters"),
        ("associated type", "the trait declares associated types or constants"),
        (
            "associated constant",
            "the trait declares associated types or constants",
        ),
    ] {
        let mut checker = adoption(source, native_trait())?;
        let mut metadata = native_trait();
        if matches!(input, "Reader" | "Source") {
            let id = checker.symbols.lookup(input).ok_or("missing checked symbol")?;
            checker.symbols.clear_identity(id);
        }
        if let RustItemKind::Trait(info) = &mut metadata.kind {
            match input {
                "generic trait" => info.type_params.push("T".into()),
                "associated type" => info.items.push(RustTraitAssoc::TypeAlias { name: "Output".into() }),
                "associated constant" => info.items.push(RustTraitAssoc::Constant {
                    name: "ID".into(),
                    type_display: "i64".into(),
                }),
                _ => {}
            }
        }
        let selected = checker.check_native_trait_adoption(
            NativeTraitOwner {
                kind: "Class",
                name: "Source",
                generic: input == "generic owner",
                methods: &class.methods,
            },
            &bound.node,
            bound.span,
            "native::Reader",
            (input != "metadata").then_some(&metadata),
        );
        assert!(selected.is_none(), "{input} was admitted");
        let error = checker.errors.last().ok_or("missing guard diagnostic")?;
        assert!(
            error.hints().iter().any(|hint| hint.contains(reason)),
            "{input}: {error:?}"
        );
    }

    // ---- Implementing method requirements ----
    for (method, reason) in [
        (
            "    def read[T](self) -> int:\n        return 1\n",
            "the implementing method has type parameters",
        ),
        (
            "    @staticmethod\n    def read() -> int:\n        return 1\n",
            "the implementing method has no instance receiver",
        ),
    ] {
        let source = format!("from rust::native import Reader\nclass Source with Reader:\n{method}");
        let checker = adoption(&source, native_trait())?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.hints().iter().any(|hint| hint.contains(reason))),
            "{source}: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// A forwarded binding's absent projection is read from admitted facts. Missing facts and a conflicting attached
/// item remain refusals. Rehydrating metadata does not mint or repair either checked symbol identity.
fn forwarded_bindings_read_admitted_trait_metadata() -> Result<(), Box<dyn std::error::Error>> {
    for (available, wrong_attachment) in [(true, false), (false, false), (true, true)] {
        let mut loaves = LoafIndex::default();
        if available {
            loaves.add_rust_facts(
                &BTreeSet::new(),
                BTreeMap::from([("native::Reader".into(), native_trait())]),
            );
        }
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(loaves));

        // ---- Selected import authority ----
        let attached = wrong_attachment.then(|| {
            Arc::new(RustItemMetadata {
                kind: RustItemKind::Type(RustTypeInfo::default()),
                ..native_trait()
            })
        });
        let id = checker.symbols.define_import_binding_with_inferred_target(Symbol {
            name: "Reader".into(),
            kind: SymbolKind::RustItem(RustItemInfo {
                crate_name: "native".into(),
                path: "native::Reader".into(),
                binding: RustImportBindingKind::FromImport,
                metadata: attached,
            }),
            span: Span::default(),
            scope: 0,
        });
        let identity = checker
            .symbols
            .identity_of(id)
            .cloned()
            .ok_or("missing forwarded identity")?;

        // ---- Checked adoption and refusal ----
        let source = program("class Source with Reader:\n    def read(self) -> int:\n        return 1\n")?;
        let errors = checker.check_test_program(&source).err().unwrap_or_default();
        assert_eq!(checker.symbols.identity_of(id), Some(&identity));
        if available && !wrong_attachment {
            assert!(errors.is_empty(), "{errors:?}");
            assert!(checker.observed_rust_metadata_queries().contains("native::Reader"));
            assert_eq!(checker.type_info.declarations.native_trait_implementations.len(), 1);
        } else {
            assert!(
                errors
                    .iter()
                    .any(|error| error.message.contains("cannot implement Rust trait")),
                "{errors:?}"
            );
        }
    }
    Ok(())
}
