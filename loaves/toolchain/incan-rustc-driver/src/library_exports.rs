//! The `pub use` items a library unit publishes its re-exported names with.
//!
//! The Incan lowering resolves each name to a planned item of this crate (`crate::item`) or a Rust item (`::path`);
//! this module only spells those resolutions as items at the crate root.

use rustc_ast as ast;
use rustc_span::{Ident, Span, kw};
use std::collections::BTreeSet;
use thin_vec::ThinVec;

use crate::ast_build::ident;
use crate::error::PlanError;
use crate::native_declarations::{CallableDeclarations, NativeUnitDeclarations};
use incan_frontend::library_manifest::{LibraryManifest, TypeRef};
use incan_frontend::loaf_index::LoafIndex;
use incan_mir_plan_native::{EnumDeclaration, ModelDeclaration, PlanExport};
use incan_semantics_core::body_ir::{loaf_crate_name, loaf_item_path};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin, encode_checked_declaration_property};

/// One checked public facade reduced to the native alias the adapter declares at the crate root. The positioned
/// handoff carries its two declared facts.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct LibraryFacade {
    name: String,
    path: String,
}

impl LibraryFacade {
    /// Move the checked alias facts into the positioned handoff without serializing an opaque facade object.
    pub(crate) fn into_handoff(self) -> (String, String) {
        (self.name, self.path)
    }

    /// Restore a checked alias selected by the preparing compiler; native declarations still resolve its target.
    pub(crate) fn from_handoff(name: String, path: String) -> Self {
        Self { name, path }
    }

    /// A facade publishing `name` as the item at `path`.
    #[cfg(test)]
    pub(crate) fn new(name: &str, path: &str) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
        }
    }

    /// The crate this facade's `::` path names, which the unit declares as it declares the crate a body calls into: a
    /// root re-export of a Rust item names that item's own crate, which a library reaching it through another Loaf does
    /// not declare. `None` for an item of this crate.
    pub(crate) fn native_root(&self) -> Option<&str> {
        self.path
            .strip_prefix("::")?
            .split("::")
            .next()
            .filter(|root| !root.is_empty())
    }
}

/// The native root declarations consulted for an already checked public alias.
pub(crate) struct FacadeDeclarations<'a> {
    functions: CallableDeclarations<'a>,
    models: &'a [ModelDeclaration],
    enums: &'a [EnumDeclaration],
    exports: &'a [PlanExport],
}

impl<'a> FacadeDeclarations<'a> {
    /// Borrow the native names and their tables without admitting any executable statements.
    pub(crate) fn new(
        unit: NativeUnitDeclarations<'a>,
        functions: CallableDeclarations<'a>,
        exports: &'a [PlanExport],
    ) -> Self {
        Self {
            functions,
            models: unit.models,
            enums: unit.enums,
            exports,
        }
    }
}

/// Resolve checked library metadata into the compact aliases rustc needs, releasing the manifest before compilation.
pub(crate) fn resolve_facades(
    declarations: &FacadeDeclarations<'_>,
    manifest: Option<&LibraryManifest>,
    loaves: &LoafIndex,
) -> Result<Vec<LibraryFacade>, PlanError> {
    let Some(manifest) = manifest else {
        return Ok(Vec::new());
    };
    let candidates: Vec<_> = public_names(manifest)
        .into_iter()
        .filter_map(|name| {
            manifest
                .contract_metadata
                .identity_graph
                .canonical_for_public_name(name)
                .map(|identity| (name, identity))
        })
        .collect();
    let imported = candidates
        .iter()
        .filter(|(_, identity)| {
            matches!(&identity.origin, SymbolOrigin::Package { library, .. } if library != &manifest.name)
                && matches!(
                    identity.kind,
                    SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Partial
                )
        })
        .map(|(_, identity)| identity.clone())
        .collect();
    let symbols =
        incan_frontend::executable_resolution::resolve_loaf_native_symbols(loaves, &imported).map_err(|error| {
            PlanError::Invalid {
                function: manifest.name.clone(),
                reason: error.to_string(),
            }
        })?;
    let mut facades = Vec::new();
    for (name, canonical) in candidates {
        let path = match &canonical.origin {
            SymbolOrigin::RustCrate(path) => format!("::{}", path.join("::")),
            SymbolOrigin::Package { library, .. } if library == &manifest.name => {
                let Some(export) = declarations
                    .exports
                    .iter()
                    .find(|export| export.declaration.as_ref() == Some(&canonical))
                else {
                    continue;
                };
                export.path.clone()
            }
            SymbolOrigin::Package { library, .. } if imported.contains(&canonical) => {
                let Some(symbol) = symbols.get(&canonical) else {
                    continue;
                };
                format!("::{}::{symbol}", loaf_crate_name(library))
            }
            _ => {
                let Some(native) = loaf_item_path(&canonical) else {
                    continue;
                };
                format!("::{native}")
            }
        };
        if let Some(existing) = root_target(declarations, name) {
            if existing.trim_start_matches("::") != path.trim_start_matches("::") {
                return Err(PlanError::Invalid {
                    function: name.into(),
                    reason: "checked public facade collides with another native root item".into(),
                });
            }
            continue;
        }
        facades.push(LibraryFacade {
            name: name.into(),
            path,
        });
    }
    Ok(facades)
}

/// Publish canonical ABI items, nongeneric public Loaf facades and checked Rust item reexports. Facade aliases point
/// to those same items; they introduce neither layouts nor callable implementations. An executable has no manifest.
pub(crate) fn items(
    exports: &[incan_mir_plan_native::PlanExport],
    facades: &[LibraryFacade],
    static_names: &crate::static_native_names::StaticNativeNames,
    generator: &ast::attr::AttrIdGenerator,
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut items = exports
        .iter()
        .map(|export| {
            let hidden = export
                .name
                .starts_with(incan_semantics_core::body_ir::LINKED_STATIC_ACCESSOR_PREFIX);
            let path = if hidden {
                static_names.export_path(&export.path)
            } else {
                &export.path
            };
            let mut item = public_use(&export.name, path, span);
            if hidden {
                item.attrs.push(ast::attr::mk_attr_nested_word(
                    generator,
                    ast::AttrStyle::Outer,
                    ast::Safety::Default,
                    rustc_span::sym::doc,
                    rustc_span::Symbol::intern("hidden"),
                    span,
                ));
            }
            item
        })
        .collect::<Vec<_>>();
    for facade in facades {
        items.push(public_use(&facade.name, &facade.path, span));
    }
    Ok(items)
}

/// Select native Loaf facades and aliases of checked Rust items. Generic functions require an open publication
/// outcome; overload ambiguity remains the identity graph's decision. Package-owned source traits use checked
/// metadata. Checked Rust traits reexport their original native items.
pub(crate) fn public_names(manifest: &LibraryManifest) -> BTreeSet<&str> {
    let exports = &manifest.exports;
    let mut names = BTreeSet::new();
    names.extend(
        exports
            .traits
            .iter()
            .filter(|item| native_open(manifest, &item.name).is_some_and(str::is_empty))
            .map(|item| item.name.as_str()),
    );
    names.extend(
        exports
            .functions
            .iter()
            .filter(|item| item.type_params.is_empty() || native_open(manifest, &item.name).is_some_and(str::is_empty))
            .map(|item| item.name.as_str()),
    );
    names.extend(
        exports
            .models
            .iter()
            .filter(|item| item.type_params.is_empty())
            .map(|item| item.name.as_str()),
    );
    names.extend(
        exports
            .classes
            .iter()
            .filter(|item| item.type_params.is_empty())
            .map(|item| item.name.as_str()),
    );
    names.extend(
        exports
            .enums
            .iter()
            .filter(|item| item.type_params.is_empty())
            .map(|item| item.name.as_str()),
    );
    names.extend(
        exports
            .newtypes
            .iter()
            .filter(|item| item.type_params.is_empty())
            .map(|item| item.name.as_str()),
    );
    for alias in &exports.aliases {
        let canonical = manifest
            .contract_metadata
            .identity_graph
            .canonical_for_public_name(&alias.name);
        if canonical.as_ref().is_some_and(|identity| {
            identity.kind == SemanticSourceTargetKind::Trait && matches!(identity.origin, SymbolOrigin::Package { .. })
        }) {
            if native_open(manifest, &alias.name).is_some_and(str::is_empty) {
                names.insert(alias.name.as_str());
            }
            continue;
        }
        let nominal = canonical
            .as_ref()
            .is_some_and(|identity| nominal_declaration(&identity.kind));
        let rust_item = canonical.is_some_and(|identity| matches!(identity.origin, SymbolOrigin::RustCrate(_)));
        if nominal
            || rust_item
            || alias.projected_function.as_ref().is_some_and(|function| {
                function.type_params.is_empty() || native_open(manifest, &alias.name).is_some_and(str::is_empty)
            })
            || matches!(alias.projected_type, Some(TypeRef::Named { .. }))
        {
            names.insert(alias.name.as_str());
        }
    }
    names
}

/// Whether a canonical declaration supplies a nominal native item, independently of its public alias's optional
/// spelling projection.
fn nominal_declaration(kind: &SemanticSourceTargetKind) -> bool {
    matches!(
        kind,
        SemanticSourceTargetKind::Model
            | SemanticSourceTargetKind::Class
            | SemanticSourceTargetKind::Enum
            | SemanticSourceTargetKind::Newtype
    )
}

/// Read the open item's outcome for this exact checked export, including through a public alias.
pub(crate) fn native_open<'a>(manifest: &'a LibraryManifest, name: &str) -> Option<&'a str> {
    let identity = manifest
        .contract_metadata
        .identity_graph
        .canonical_for_public_name(name)?;
    manifest
        .contract_metadata
        .provider
        .open_native_callables
        .get(&encode_checked_declaration_property(&identity))
        .map(String::as_str)
}

/// Resolve an already injected root's retained target so identical checked aliases need no duplicate Rust binding.
fn root_target(declarations: &FacadeDeclarations<'_>, name: &str) -> Option<String> {
    if declarations.functions.contains(name) {
        return Some(format!("crate::{name}"));
    }
    if let Some(model) = declarations.models.iter().find(|model| model.name == name) {
        return Some(if model.library_item.is_empty() {
            format!("crate::{name}")
        } else {
            format!("::{}", model.library_item)
        });
    }
    declarations.enums.iter().find(|value| value.name == name).map(|value| {
        if value.library_item.is_empty() {
            format!("crate::{name}")
        } else {
            format!("::{}", value.library_item)
        }
    })
}

/// Spell a checked alias as one Rust item, shared by canonical exports and public facade projections.
pub(crate) fn public_use(name: &str, path: &str, span: Span) -> Box<ast::Item> {
    let tree = ast::UseTree {
        prefix: export_path(path, span),
        kind: ast::UseTreeKind::Simple(Some(ident(name, span))),
    };
    crate::declarations::item(ast::ItemKind::Use(tree), span)
}

/// Spell `crate::a::b` or `::a::b` as a path; the lowering emits only these two forms.
fn export_path(path: &str, span: Span) -> ast::Path {
    let mut segments = ThinVec::new();
    let rest = if let Some(rest) = path.strip_prefix("::") {
        segments.push(ast::PathSegment::path_root(span));
        rest
    } else if let Some(rest) = path.strip_prefix("crate::") {
        segments.push(ast::PathSegment::from_ident(Ident::new(kw::Crate, span)));
        rest
    } else {
        path
    };
    for segment in rest.split("::") {
        segments.push(ast::PathSegment::from_ident(ident(segment, span)));
    }
    ast::Path {
        span,
        segments,
        tokens: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{FacadeDeclarations, LibraryFacade, public_names, resolve_facades};
    use crate::native_declarations::{CallableDeclarations, CallableHeader, NativeUnitDeclarations};
    use incan_frontend::library_manifest::{
        AliasExport, CanonicalIdentityExport, ExportIdentity, ExportIdentityKind, ExportIdentityProjection,
        LibraryManifest, TypeRef,
    };
    use incan_mir_plan_native::{PlanType, source_span};
    use incan_semantics_core::{
        CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
    };
    use std::collections::BTreeSet;

    /// The fixture names the physical Rust formatting trait, independently of Incan derive vocabulary.
    const RUST_STD_FMT_DEBUG_SYMBOL: &str = "Debug";

    /// Retain checked aliases with deliberately identical nominal projections but different canonical owners/kinds.
    fn add_alias(
        manifest: &mut LibraryManifest,
        name: &str,
        origin: SymbolOrigin,
        kind: SemanticSourceTargetKind,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let identity = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin,
            declaration_name: "Target".into(),
            kind,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(1, 2),
        };
        let target_path = vec!["owner".into(), "Target".into()];
        manifest.exports.aliases.push(AliasExport {
            name: name.into(),
            target_path: target_path.clone(),
            projected_function: None,
            projected_type: Some(TypeRef::Named {
                name: name.into(),
                origin: None,
            }),
        });
        manifest.contract_metadata.identity_graph.exports.push(ExportIdentity {
            public_name: name.into(),
            public_path: vec!["facade".into(), name.into()],
            source_path: target_path.clone(),
            kind: ExportIdentityKind::Alias,
            projection: ExportIdentityProjection::Reexport { target_path },
            canonical: Some(CanonicalIdentityExport::from_canonical("facade", &identity).ok_or("missing identity")?),
            source_signature: None,
        });
        Ok(())
    }

    /// Source trait aliases remain metadata; native nominal and real Rust trait facades still name native items.
    #[test]
    fn native_aliases_follow_checked_kind_and_origin() -> Result<(), Box<dyn std::error::Error>> {
        let mut manifest = LibraryManifest::new("facade", "0.1.0");
        let package = |name: &str| SymbolOrigin::Package {
            library: name.into(),
            module_path: vec!["contracts".into()],
        };
        add_alias(
            &mut manifest,
            "Unary",
            package("std/primitives"),
            SemanticSourceTargetKind::Trait,
        )?;
        add_alias(
            &mut manifest,
            "OtherUnary",
            package("other"),
            SemanticSourceTargetKind::Trait,
        )?;
        add_alias(
            &mut manifest,
            "Record",
            package("records"),
            SemanticSourceTargetKind::Model,
        )?;
        add_alias(
            &mut manifest,
            "NativeDebug",
            SymbolOrigin::RustCrate(vec!["std".into(), "fmt".into(), RUST_STD_FMT_DEBUG_SYMBOL.into()]),
            SemanticSourceTargetKind::Trait,
        )?;
        assert_eq!(public_names(&manifest), BTreeSet::from(["NativeDebug", "Record"]));
        assert_eq!(manifest.exports.aliases.len(), 4);
        assert_eq!(manifest.contract_metadata.identity_graph.exports.len(), 4);

        let unit = || NativeUnitDeclarations {
            models: &[],
            enums: &[],
            externals: &[],
            zip_carriers: &[],
        };
        let declarations = FacadeDeclarations::new(unit(), CallableDeclarations::Headers(&[]), &[]);
        let facades = resolve_facades(&declarations, Some(&manifest), &Default::default())?;
        assert_eq!(
            facades.iter().map(|facade| facade.name.as_str()).collect::<Vec<_>>(),
            ["NativeDebug", "Record"]
        );
        let collision = [CallableHeader {
            native_effects: Vec::new(),
            abi: crate::native_declarations::CallableHeaderAbi {
                name: "NativeDebug".into(),
                parameters: Vec::new(),
                return_type: PlanType::Unit,
                is_async: false,
                span: source_span("facade.incn", 1, 1),
                future_callee: None,
                injected_call: None,
                rust_items: Vec::new(),
                attributes: Vec::new(),
                signature_lifetimes: Vec::new(),
                generic_loans: Vec::new(),
                retained_result_source: -1,
                open_parameters: Vec::new(),
                open_owner: None,
                leading_slots: [Some(PlanType::Unit), None],
            },
        }];
        let declarations = FacadeDeclarations::new(unit(), CallableDeclarations::Headers(&collision), &[]);
        assert!(matches!(
            resolve_facades(&declarations, Some(&manifest), &Default::default()),
            Err(crate::error::PlanError::Invalid { function, reason })
                if function == "NativeDebug"
                    && reason == "checked public facade collides with another native root item"
        ));
        Ok(())
    }

    /// A root re-export of a Rust item names that item's own crate, which the library declares as it declares a crate
    /// its bodies call; an item of this crate or of a Loaf names its own root the same way, and `crate::` names none.
    #[test]
    fn root_reexports_name_the_crate_they_need_declared() {
        let facade = |path: &str| LibraryFacade {
            name: "read_key".into(),
            path: path.into(),
        };
        assert_eq!(facade("::native::read_key").native_root(), Some("native"));
        assert_eq!(facade("::models::__incan_symbol").native_root(), Some("models"));
        assert_eq!(facade("crate::read_key").native_root(), None);
    }

    /// A reexport's declaration identity supplies its native name even without a nominal spelling projection.
    #[test]
    fn nominal_facade_names_follow_declaration_identity() -> Result<(), Box<dyn std::error::Error>> {
        let mut manifest = LibraryManifest::new("facade", "0.1.0");
        for name in ["Direct", "Middle", "Deep", "Renamed"] {
            add_alias(
                &mut manifest,
                name,
                SymbolOrigin::Package {
                    library: "records".into(),
                    module_path: vec!["declarations".into()],
                },
                SemanticSourceTargetKind::Model,
            )?;
        }
        for alias in manifest.exports.aliases.iter_mut().skip(1) {
            alias.projected_type = None;
        }
        assert_eq!(
            public_names(&manifest),
            BTreeSet::from(["Direct", "Middle", "Deep", "Renamed"])
        );
        let declarations = FacadeDeclarations::new(
            NativeUnitDeclarations {
                models: &[],
                enums: &[],
                externals: &[],
                zip_carriers: &[],
            },
            CallableDeclarations::Headers(&[]),
            &[],
        );
        let facades = resolve_facades(&declarations, Some(&manifest), &Default::default())?;
        assert_eq!(facades.len(), 4);
        assert!(facades.iter().all(|facade| facade.path == facades[0].path));
        Ok(())
    }
}
