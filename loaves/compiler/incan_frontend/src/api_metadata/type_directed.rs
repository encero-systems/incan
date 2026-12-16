//! Type-directed facts from the same checked declarations that dispatch calls.

use internal_models_native::library_callable_api::{decode_callable_api, encode_callable_api};
use internal_models_native::library_fact_families::{CompilerRecord, RecordFamily};

use super::{ApiDeclaration, CheckedApiMetadata, CheckedApiMetadataPackage, DecoratorMetadata, SourceAnchor};
use crate::checked_document::api_markdown::format_type_ref;
use crate::library_exports::{CheckedExportKind, CheckedNamedExport};
use crate::library_manifest::{
    CallableApiEntry, CallableApiExport, LibraryManifestError, ParamExport, ReturnMapping, TypeParamExport, TypeRef,
    type_ref_from_resolved,
};
use crate::typechecker::TypeChecker;

/// Append authored callable facts in the package's checked declaration order. The position distinguishes overloads
/// with the same source name and remains independent of their generated backend names.
pub fn collect_type_directed_api(
    module: &CheckedApiMetadata,
    exports: &[CheckedNamedExport],
    checker: &TypeChecker,
    position: &mut usize,
    output: &mut Vec<CallableApiEntry>,
) {
    for slot in callable_slots(module) {
        let type_token_parameters = slot
            .params
            .iter()
            .filter(|param| type_token_parameter(&param.ty))
            .map(|param| param.name.clone())
            .collect();
        let mut facts = CallableApiExport {
            type_token_parameters,
            return_mappings: return_mappings(&slot, checker),
            ..CallableApiExport::default()
        };
        super::decorator_metadata::record_decorated_name(
            &mut facts,
            slot.decorators,
            slot.name,
            emitted_name(&slot, exports),
        );
        if !facts.is_empty() {
            output.push(CallableApiEntry {
                position: *position,
                anchor: slot.anchor.id.clone(),
                facts,
            });
        }
        *position += 1;
    }
}

/// A declaration row's existing checked fields needed for the tooling projection.
struct CallableSlot<'a> {
    name: &'a str,
    anchor: &'a SourceAnchor,
    decorators: &'a [DecoratorMetadata],
    type_params: &'a [TypeParamExport],
    params: &'a [ParamExport],
    return_type: &'a TypeRef,
}

/// Ask the checker whether each explicit bound is an exact type bound. Trait obligations and inferred bounds
/// supply no return mapping.
fn return_mappings(slot: &CallableSlot<'_>, checker: &TypeChecker) -> Vec<ReturnMapping> {
    use crate::library_manifest::resolved_type_from_manifest_type_ref;
    use crate::resolved_type_subst::substitute_resolved_type;

    let exact = slot
        .type_params
        .iter()
        .flat_map(|parameter| {
            parameter
                .bounds
                .iter()
                .filter(|bound| !bound.inferred)
                .filter_map(|bound| {
                    let input = checker.bound_names_a_type(&bound.name)?;
                    Some((
                        &parameter.name,
                        bound.source_name.as_ref().unwrap_or(&bound.name),
                        input,
                    ))
                })
        })
        .collect::<Vec<_>>();
    if exact.is_empty() {
        return Vec::new();
    }
    let bindings = exact
        .iter()
        .map(|(name, _, input)| ((*name).clone(), input.clone()))
        .collect();
    let result = resolved_type_from_manifest_type_ref(slot.return_type);
    let result = format_type_ref(&type_ref_from_resolved(&substitute_resolved_type(&result, &bindings)));
    exact
        .into_iter()
        .map(|(parameter, source, input)| ReturnMapping {
            parameter: parameter.clone(),
            source: source.clone(),
            input_type: format_type_ref(&type_ref_from_resolved(&input)),
            return_type: result.clone(),
        })
        .collect()
}

/// Preserve the emitted name only from the decorated function's exact checked export.
fn emitted_name<'a>(slot: &CallableSlot<'_>, exports: &'a [CheckedNamedExport]) -> Option<&'a str> {
    if slot.decorators.is_empty() {
        return None;
    }
    exports.iter().find_map(|export| {
        let CheckedExportKind::Function(function) = &export.kind else {
            return None;
        };
        let identity = export.identity.canonical.as_ref()?;
        (identity.declaration_name == slot.name && super::source_span(identity.declaration_span) == slot.anchor.span)
            .then_some(function.emitted_name.as_deref())
            .flatten()
    })
}

/// Access obligations may wrap the declared parameter type without changing its role.
fn type_token_parameter(ty: &TypeRef) -> bool {
    match ty {
        TypeRef::TypeToken { .. } => true,
        TypeRef::Ownership { inner, .. } => type_token_parameter(inner),
        _ => false,
    }
}

/// Move callable tooling data out of the legacy checked API carrier into independently typed records.
pub(crate) fn take_callable_api(
    api: Option<&mut CheckedApiMetadataPackage>,
) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let Some(api) = api else {
        return Ok(Vec::new());
    };
    std::mem::take(&mut api.callable_api)
        .into_iter()
        .map(|entry| {
            let value = encode_callable_api(entry.position, &entry.anchor, &entry.facts)
                .map_err(LibraryManifestError::Serialize)?;
            Ok(CompilerRecord {
                family: RecordFamily::CallableApi,
                index: entry.position,
                name: entry.anchor,
                value,
            })
        })
        .collect()
}

/// Restore typed records to their checked declaration addresses. Reject repeated or misaddressed rows.
pub(crate) fn restore_callable_api<'a>(
    api: &mut CheckedApiMetadataPackage,
    records: impl IntoIterator<Item = &'a [u8]>,
) -> Result<(), LibraryManifestError> {
    let mut bindings = api.modules.iter().flat_map(callable_slots).enumerate();
    for record in records {
        let (position, anchor, facts) = decode_callable_api(record).map_err(LibraryManifestError::Parse)?;
        let matches = bindings
            .find(|(index, _)| *index >= position)
            .is_some_and(|(index, slot)| index == position && slot.anchor.id == anchor);
        if !matches || facts.is_empty() {
            return Err(LibraryManifestError::Invalid(format!(
                "invalid callable API slot for `{anchor}`"
            )));
        }
        api.callable_api.push(CallableApiEntry {
            position,
            anchor,
            facts,
        });
    }
    Ok(())
}

/// Visit source callable slots in declaration order.
fn callable_slots(module: &CheckedApiMetadata) -> Vec<CallableSlot<'_>> {
    let mut slots = Vec::new();
    for declaration in &module.declarations {
        let methods = match declaration {
            ApiDeclaration::Function(function) => {
                slots.push(CallableSlot {
                    name: &function.name,
                    anchor: &function.anchor,
                    decorators: &function.decorators,
                    type_params: &function.type_params,
                    params: &function.params,
                    return_type: &function.return_type,
                });
                continue;
            }
            ApiDeclaration::Model(item) => &item.methods,
            ApiDeclaration::Class(item) => &item.methods,
            ApiDeclaration::Trait(item) => &item.methods,
            ApiDeclaration::Enum(item) => &item.methods,
            ApiDeclaration::Newtype(item) => &item.methods,
            _ => continue,
        };
        slots.extend(methods.iter().map(|method| CallableSlot {
            name: &method.name,
            anchor: &method.anchor,
            decorators: &method.decorators,
            type_params: &method.type_params,
            params: &method.params,
            return_type: &method.return_type,
        }));
    }
    slots
}
