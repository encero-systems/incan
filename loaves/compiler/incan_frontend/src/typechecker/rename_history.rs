//! Check stored rename histories at their source owners and index declarations across the current package.

use std::collections::{BTreeMap, HashMap};

use incan_semantics_core::record_identity::{CheckedRename, RecordPackageIdentity, qualify_rename_name};

use crate::ast::{Declaration, Program, RenameMetadata, Span};
use crate::diagnostics::CompileError;
use crate::module::canonicalize_source_module_segments;
use crate::symbols::checked_rename_lifecycle;

use super::TypeChecker;

impl TypeChecker {
    /// Record declaration histories during header checking, before body work or publication.
    pub(super) fn check_declaration_rename_facts(&mut self, program: &Program) {
        let path = self.current_module_path.as_deref().unwrap_or_default();
        self.errors.extend(
            declaration_rename_conflicts(
                std::iter::once((path, program)),
                self.record_package_identity.as_ref(),
                false,
            )
            .into_iter()
            .map(|(_, error)| error),
        );
        for declaration in &program.declarations {
            if let Some((_, Some(rename))) = declaration_name_and_rename(&declaration.node)
                && let Some(fact) = self.check_rename_fact(rename, true)
            {
                self.type_info
                    .declarations
                    .record_renames
                    .insert(declaration.span, fact);
            }
        }
    }

    /// Strip source spans after validating one declared history at its owning header.
    pub(super) fn check_rename_fact(&mut self, rename: &RenameMetadata, declaration: bool) -> Option<CheckedRename> {
        let checked = CheckedRename {
            names: rename.names.iter().map(|name| name.node.clone()).collect(),
            package: rename.package.as_ref().map(|package| package.node.clone()),
            registry: rename.registry.as_ref().map(|registry| registry.node.clone()),
            lifecycle: checked_rename_lifecycle(rename.lifecycle.as_ref()),
        };
        if let Err(reason) = checked.validate_spelling(declaration) {
            self.errors.push(rename_error(reason, rename.span));
            return None;
        }
        Some(checked)
    }
}

/// Report a rename refusal at its source claim, with the RFC 085 descriptor named in the message.
pub(super) fn rename_error(reason: &str, span: Span) -> CompileError {
    CompileError::type_error(format!("Invalid renamed_from: {reason}"), span)
}

/// Inspect declaration headers as one package, including modules the claimant never imports. The driver
/// checks cross-module conflicts even when it restores individual checked modules from prior publications.
/// Each module's checker handles local conflicts, including single-source callers without a driver.
pub fn declaration_rename_conflicts<'a>(
    modules: impl Iterator<Item = (&'a [String], &'a Program)> + Clone,
    package: Option<&RecordPackageIdentity>,
    cross_module_only: bool,
) -> Vec<(usize, CompileError)> {
    let declarations = modules.enumerate().flat_map(|(index, (module, program))| {
        program.declarations.iter().filter_map(move |declaration| {
            let (name, rename) = declaration_name_and_rename(&declaration.node)?;
            Some((index, module, name, rename))
        })
    });
    let histories = declarations.clone().filter_map(|(index, module, _, rename)| {
        rename.map(|rename| (index, canonicalize_source_module_segments(module), rename))
    });
    if histories.clone().next().is_none() {
        return Vec::new();
    }

    let mut live = BTreeMap::new();
    for (index, module, name, _) in declarations {
        let module = canonicalize_source_module_segments(module);
        live.insert(qualify_rename_name(&module, name), index);
    }
    let current_package = package.map(|package| package.scoped_name.as_str());
    let current_registry = package.map(|package| package.registry_id.as_str());
    let mut claimed: HashMap<_, Vec<_>> = HashMap::new();
    let mut errors = Vec::new();
    for (index, module, rename) in histories {
        let package = rename
            .package
            .as_ref()
            .map(|value| value.node.as_str())
            .or(current_package);
        let registry = rename
            .registry
            .as_ref()
            .map(|value| value.node.as_str())
            .or(current_registry);
        for earlier in &rename.names {
            let name = qualify_rename_name(&module, &earlier.node);
            if package == current_package
                && registry == current_registry
                && live
                    .get(&name)
                    .is_some_and(|owner| (*owner != index) == cross_module_only)
            {
                let reason = format!("earlier name '{name}' is still declared in this package");
                errors.push((index, rename_error(&reason, earlier.span)));
            }
            let previous = claimed.entry((registry, package, name.clone())).or_default();
            if previous.iter().any(|owner| (*owner != index) == cross_module_only) {
                let reason = format!("earlier name '{name}' is claimed twice");
                errors.push((index, rename_error(&reason, earlier.span)));
            }
            if !previous.contains(&index) {
                previous.push(index);
            }
        }
    }
    errors
}

/// Select source declarations in the type namespace and identify the kinds that can carry a rename history.
fn declaration_name_and_rename(declaration: &Declaration) -> Option<(&str, Option<&RenameMetadata>)> {
    let (name, rename) = match declaration {
        Declaration::Model(model) => (&model.name, model.rename.as_ref()),
        Declaration::Enum(en) => (&en.name, en.rename.as_ref()),
        Declaration::Class(class) => (&class.name, None),
        Declaration::Trait(trait_) => (&trait_.name, None),
        Declaration::Newtype(newtype) => (&newtype.name, None),
        Declaration::TypeAlias(alias) => (&alias.name, None),
        _ => return None,
    };
    Some((name, rename))
}
