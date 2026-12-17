//! What the checker established about one source document, projected for the editor: the identity under each token,
//! the values, constants and Rust facts, and the checked API, registry and C binding previews with their markdown. The
//! editor shows these rather than checking the document itself.

pub mod api_markdown;
mod callable_surfaces;
pub mod editor_loaves;
pub mod occurrences;
pub mod previews;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use incan_syntax::editor_document::{
    DocumentState, EDITOR_DOCUMENT_SCHEMA, EditorDocument, ParseContext, Preview, PreviewKind, RustBinding, RustCall,
    RustCallParameter, RustSymbol, ValueFact, ValueKind,
};
use sha2::{Digest, Sha256};

use crate::api_metadata::collect_checked_api_metadata;
use crate::ast::Declaration;
use crate::parsed_module::ParsedModule;
use crate::symbols::{ResolvedType, RustImportBindingKind, SymbolKind, TypeInfo};
use crate::typechecker::{TypeCheckInfo, TypeChecker};

/// The document one check of `module` established, from the checker that checked it, as a checked document.
///
/// The caller makes it the authored one ([`EditorDocument::into_authored`]) once the module's own check reports an
/// error, which the checker it observes does not yet know, and adds the active features, the parse context and the
/// declaration sources, which belong to the compilation session rather than to the checker.
pub fn editor_document(module: &ParsedModule, checker: &TypeChecker) -> EditorDocument {
    let type_info = checker.type_info();
    let (consts, rusttypes) = declared_types(module, checker);
    EditorDocument {
        schema: EDITOR_DOCUMENT_SCHEMA.to_string(),
        state: DocumentState::Checked,
        module_path: module.path_segments.clone(),
        source_sha256: format!("{:x}", Sha256::digest(module.source.as_bytes())),
        active_features: Vec::new(),
        parse_context: ParseContext::default(),
        sources: Vec::new(),
        loaves_digest: String::new(),
        occurrences: occurrences::occurrences(module, type_info),
        values: values(checker),
        consts,
        rusttypes,
        rust_symbols: rust_symbols(checker),
        rust_calls: rust_calls(type_info),
        callable_surfaces: callable_surfaces::checked_callable_surfaces(module, type_info),
        previews: checked_previews(module, checker),
    }
}

/// Add the invocation guarantee after the complete declaring compilation has checked. The editor displays these
/// exact facts at both declarations and selected references.
pub fn append_stored_callable_previews(
    document: &mut EditorDocument,
    type_info: &TypeCheckInfo,
    contracts: &crate::typechecker::StoredCallableContracts,
    loaves: &crate::loaf_index::LoafIndex,
) {
    use incan_lang::interop::capabilities::CallableReceiver;
    use incan_semantics_core::SemanticSourceTargetKind;

    let added = document.occurrences.iter().filter_map(|occurrence| {
        let identity = &occurrence.identity;
        let stored = type_info.declarations.callable_view_fields.contains(identity);
        let mode = contracts
            .mode(identity)
            .or_else(|| {
                loaves.stored_callable_witness(identity).map(|witness| {
                    if witness.mutable {
                        CallableReceiver::Mutable
                    } else {
                        CallableReceiver::Shared
                    }
                })
            })
            .or_else(|| stored.then_some(CallableReceiver::Shared))?;
        let location = if matches!(
            identity.kind,
            SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
        ) {
            "Returned callable"
        } else {
            "Stored callable"
        };
        let guarantee = if mode == CallableReceiver::Mutable {
            "requires mutable access to call"
        } else {
            "can be called through read-only access"
        };
        Some(Preview {
            kind: PreviewKind::StoredCallable,
            span: occurrence.span,
            target: None,
            markdown: format!("`{}`\n\n{location} {guarantee}.", identity.declaration_name),
        })
    });
    document.previews.extend(added);
}

/// Every variable and static the checker declared, with the kind of its type, in span order.
fn values(checker: &TypeChecker) -> Vec<ValueFact> {
    let mut values = checker
        .symbols
        .all_symbols()
        .iter()
        .filter_map(|symbol| {
            let ty = match &symbol.kind {
                SymbolKind::Variable(info) => &info.ty,
                SymbolKind::Static(info) => &info.ty,
                _ => return None,
            };
            Some(ValueFact {
                name: symbol.name.clone(),
                span: symbol.span,
                kind: value_kind(ty),
            })
        })
        .collect::<Vec<_>>();
    values.sort_by(|left, right| (left.span, &left.name, left.kind).cmp(&(right.span, &right.name, right.kind)));
    values.dedup();
    values
}

/// How the editor presents a value of this type.
fn value_kind(ty: &ResolvedType) -> ValueKind {
    match ty {
        ResolvedType::Generic(name, _) if name == "OrdinalMap" || name.ends_with(".OrdinalMap") => {
            ValueKind::OrdinalMap
        }
        _ => ValueKind::Other,
    }
}

/// Each top-level const's and static's checked type, and each rusttype's Rust path, by name.
fn declared_types(
    module: &ParsedModule,
    checker: &TypeChecker,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut consts = BTreeMap::new();
    let mut rusttypes = BTreeMap::new();
    let symbol = |name: &str| checker.symbols.lookup(name).and_then(|id| checker.symbols.get(id));
    for declaration in &module.ast.declarations {
        match &declaration.node {
            Declaration::Const(konst) => {
                if let Some(SymbolKind::Variable(variable)) = symbol(&konst.name).map(|symbol| &symbol.kind) {
                    consts.insert(konst.name.clone(), variable.ty.to_string());
                }
            }
            Declaration::Static(static_decl) => {
                if let Some(SymbolKind::Static(info)) = symbol(&static_decl.name).map(|symbol| &symbol.kind) {
                    consts.insert(static_decl.name.clone(), info.ty.to_string());
                }
            }
            Declaration::Newtype(newtype) if newtype.is_rusttype => {
                if let Some(SymbolKind::Type(TypeInfo::Newtype(info))) =
                    symbol(&newtype.name).map(|symbol| &symbol.kind)
                    && let ResolvedType::RustPath(path) = &info.underlying
                {
                    rusttypes.insert(newtype.name.clone(), path.clone());
                }
            }
            _ => {}
        }
    }
    (consts, rusttypes)
}

/// Every name a `rust::` import bound, with the origin the binding recorded, in span order.
fn rust_symbols(checker: &TypeChecker) -> Vec<RustSymbol> {
    let mut symbols = checker
        .symbols
        .all_symbols()
        .iter()
        .filter_map(|symbol| match &symbol.kind {
            SymbolKind::RustItem(info) => Some(RustSymbol {
                local_name: symbol.name.clone(),
                span: symbol.span,
                path: info.path.clone(),
                binding: match info.binding {
                    RustImportBindingKind::CrateRoot => RustBinding::CrateRoot,
                    RustImportBindingKind::RootedPath => RustBinding::RootedPath,
                    RustImportBindingKind::FromImport => RustBinding::FromImport,
                },
                metadata: info.metadata.as_deref().cloned(),
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    symbols.sort_by(|left, right| (left.span, &left.local_name).cmp(&(right.span, &right.local_name)));
    symbols
}

/// Every checked Rust call with its instantiated signature, in span order.
fn rust_calls(type_info: &TypeCheckInfo) -> Vec<RustCall> {
    let mut calls = type_info
        .rust
        .checked_calls
        .iter()
        .map(|(span, call)| RustCall {
            span: *span,
            path: call.path.clone(),
            parameters: call
                .parameters
                .iter()
                .map(|parameter| RustCallParameter {
                    name: parameter.name.clone(),
                    ty: parameter.ty.to_string(),
                    is_mut: parameter.is_mut,
                })
                .collect(),
            return_type: call.return_type.to_string(),
            has_receiver: call.has_receiver,
        })
        .collect::<Vec<_>>();
    calls.sort_by(|left, right| (left.span, &left.path).cmp(&(right.span, &right.path)));
    calls
}

/// The checked API, registry and C binding previews, in span order. An authored document withholds them.
fn checked_previews(module: &ParsedModule, checker: &TypeChecker) -> Vec<Preview> {
    let type_info = checker.type_info();
    let api = collect_checked_api_metadata(&module.ast, checker, module.path_segments.clone());
    let api_previews = previews::api_metadata_previews(&module.ast, &api)
        .into_iter()
        .map(|preview| Preview {
            kind: PreviewKind::Api,
            span: preview.span,
            target: None,
            markdown: preview.markdown,
        });
    let registry_previews = previews::registry_previews(&type_info.registry)
        .into_iter()
        .map(|preview| Preview {
            kind: PreviewKind::Registry,
            span: preview.registration_span,
            target: Some(preview.subject_span),
            markdown: preview.markdown,
        });
    let c_previews = previews::c_binding_previews(&type_info.c_abi, &module.path_segments)
        .into_iter()
        .map(|preview| Preview {
            kind: PreviewKind::CBinding,
            span: preview.span,
            target: Some(preview.declaration_span),
            markdown: preview.markdown,
        });
    let mut previews = api_previews
        .chain(registry_previews)
        .chain(c_previews)
        .chain(callable_projection_previews(module, type_info))
        .collect::<Vec<_>>();
    previews.sort_by(|left, right| {
        (left.span, left.kind, left.target, &left.markdown).cmp(&(
            right.span,
            right.kind,
            right.target,
            &right.markdown,
        ))
    });
    previews
}

/// Render checked callable projections at their authored spans using the same reductions as diagnostics and export.
fn callable_projection_previews<'a>(
    module: &'a ParsedModule,
    facts: &'a TypeCheckInfo,
) -> impl Iterator<Item = Preview> + 'a {
    use crate::typechecker::signature_projections::CallableProjectionOutput;

    facts
        .declarations
        .callable_projections
        .iter()
        .filter_map(move |(span, projection)| {
            let written = module.source.get(span.start..span.end)?;
            let describe = |ty| facts.checked_signature_type_name(ty);
            let result = match &projection.output {
                CallableProjectionOutput::Pending => {
                    format!(
                        "Pending a checked callable signature for `{}`.",
                        describe(&projection.input)
                    )
                }
                CallableProjectionOutput::Signature(parameters, result) => {
                    let (signature, _) = callable_surfaces::signature_label(parameters, result, facts);
                    format!("Checked signature component `{signature}`.")
                }
                CallableProjectionOutput::Return(ty) => format!("Checked result type `{}`.", describe(ty)),
                CallableProjectionOutput::Arguments(fields) if fields.is_empty() => {
                    "Checked argument model with no caller-facing fields.".to_owned()
                }
                CallableProjectionOutput::Arguments(fields) => {
                    let fields = fields
                        .iter()
                        .map(|(name, ty)| format!("{name}: {}", describe(ty)))
                        .collect::<Vec<_>>();
                    format!("Checked argument model fields\n\n```incan\n{}\n```", fields.join("\n"))
                }
            };
            Some(Preview {
                kind: PreviewKind::CallableProjection,
                span: *span,
                target: None,
                markdown: format!("```incan\n{written}\n```\n\n{result}"),
            })
        })
}
