//! Select process entries once per request and validate their existing semantic declaration facts.

use std::collections::HashSet;
use std::path::Path;

use incan_frontend::ast::{Declaration, ImportKind};
use incan_frontend::diagnostics::CompileError;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeCheckInfo;
use incan_lang::lang::conventions::ENTRYPOINT_NAME;

use super::NamespaceAdmission;
use crate::unit::{ProgramEntryCheck, UnitDescription, UnitKind};
use incan_frontend::checker_records::{NamespaceReceiverDemand, NamespaceReceiverRow};

/// Borrow a request's resolved program source, or the same source paths that seed unit collection. Imported functions
/// named `main`, library declarations and tests keep ordinary callable signatures. A source-module request selects
/// no process entry. Selection performs no filesystem lookup or path copy.
pub(super) fn selected_sources<'a>(unit: &'a UnitDescription, entry_check: &'a ProgramEntryCheck) -> HashSet<&'a Path> {
    match entry_check {
        ProgramEntryCheck::SourceModule => return HashSet::new(),
        ProgramEntryCheck::Program(source) => return HashSet::from([source.as_path()]),
        ProgramEntryCheck::Selected if unit.kind != UnitKind::Program => return HashSet::new(),
        ProgramEntryCheck::Selected => {}
    }
    let sources = if unit.program_entries.is_empty() {
        std::slice::from_ref(&unit.source)
    } else {
        &unit.program_entries
    };
    sources.iter().map(|source| source.as_path()).collect()
}

/// Read a fresh or editor-retained entry's resolved signature, never its body or authored type spelling.
pub(super) fn signature_errors(module: &ParsedModule, info: &TypeCheckInfo) -> Vec<CompileError> {
    module
        .ast
        .declarations
        .iter()
        .filter_map(|declaration| {
            let Declaration::Function(function) = &declaration.node else {
                return None;
            };
            if function.name != ENTRYPOINT_NAME {
                return None;
            }
            let binding = info.declarations.function_bindings_by_span.get(&declaration.span)?;
            incan_frontend::typechecker::program_entry::checked_entry_error(
                function,
                binding,
                declaration.span,
                info.declarations.invalid_exit_status,
            )
        })
        .collect()
}

/// A library-backed entry is a synthetic import, not a local declaration. Read its already loaded package-internal
/// export even when the import namespace was replayed; entry selection is a request consumer of that signature.
pub(super) fn linked_signature_errors(
    module: &ParsedModule,
    unit: &UnitDescription,
    loaves: &LoafIndex,
) -> Vec<CompileError> {
    if !unit.program_entries.is_empty() {
        return Vec::new();
    }
    let [declaration] = module.ast.declarations.as_slice() else {
        return Vec::new();
    };
    let Declaration::Import(import) = &declaration.node else {
        return Vec::new();
    };
    let ImportKind::PubFrom { library, path, items } = &import.kind else {
        return Vec::new();
    };
    if unit.project_library.as_ref() != Some(library)
        || path != &module.path_segments
        || !matches!(items.as_slice(), [item] if item.name == ENTRYPOINT_NAME && item.alias.is_none())
    {
        return Vec::new();
    }
    let Some(entry) = loaves
        .manifest(library)
        .and_then(|manifest| manifest.package_internal.as_ref())
        .and_then(|section| section.program_entry(path))
    else {
        return Vec::new();
    };
    incan_frontend::typechecker::program_entry::published_entry_error(&entry.function)
        .or_else(|| {
            entry.invalid_exit_status.map(|value| {
                incan_frontend::typechecker::program_entry::literal_exit_status_error(value, declaration.span)
            })
        })
        .map(|mut error| {
            error.span = declaration.span;
            error
        })
        .into_iter()
        .collect()
}

/// A kept entry reads its exact declaration row, including a private `main`. The planning reader retains that row
/// for native preparation, so checking neither installs a namespace nor decodes a declaration twice.
pub(super) fn retained_signature_errors(
    module: &ParsedModule,
    admitted: &NamespaceAdmission,
    package: Option<&str>,
) -> Result<Vec<CompileError>, String> {
    let mut errors = Vec::new();
    for declaration in &module.ast.declarations {
        let Declaration::Function(function) = &declaration.node else {
            continue;
        };
        if function.name != ENTRYPOINT_NAME {
            continue;
        }
        let error = match admitted {
            NamespaceAdmission::Record(record) => {
                let body = record
                    .body_ir
                    .bodies
                    .iter()
                    .find(|body| {
                        body.span == declaration.span
                            && body.canonical.as_ref().is_some_and(|identity| {
                                identity.kind == incan_semantics_core::SemanticSourceTargetKind::Function
                                    && identity.declaration_name == ENTRYPOINT_NAME
                            })
                    })
                    .ok_or("selected entry has no checked declaration")?;
                incan_frontend::typechecker::program_entry::body_entry_error(body)
            }
            NamespaceAdmission::Header(header) => {
                let planning = header
                    .planning
                    .as_ref()
                    .ok_or("selected entry has no declaration reader")?;
                let row = planning
                    .read_receiver_declaration(NamespaceReceiverDemand::ProgramEntry {
                        module_path: &module.path_segments,
                        package,
                        declaration: declaration.span,
                    })
                    .map_err(|error| error.to_string())?
                    .ok_or("selected entry has no indexed declaration")?;
                match row.as_ref() {
                    NamespaceReceiverRow::Body(body) => {
                        incan_frontend::typechecker::program_entry::body_entry_error(body)
                    }
                    NamespaceReceiverRow::Legacy(body_ir) => {
                        let body = body_ir
                            .bodies
                            .iter()
                            .find(|body| body.span == declaration.span)
                            .ok_or("selected entry has no checked declaration")?;
                        incan_frontend::typechecker::program_entry::body_entry_error(body)
                    }
                    _ => return Err("selected entry declaration is not a free function".into()),
                }
            }
        };
        let error = error.or_else(|| {
            admitted.header().invalid_exit_status.map(|value| {
                incan_frontend::typechecker::program_entry::literal_exit_status_error(value, function.return_type.span)
            })
        });
        if let Some(error) = error {
            errors.push(error);
        }
    }
    Ok(errors)
}
