//! Project the public API from its admitted editable namespace without exposing source-only member rows.

use std::collections::{BTreeMap, BTreeSet};

use super::{CheckedApiMetadata, NamespacePublicationInputs, Program};
use crate::api_metadata::ApiDeclaration;
use crate::ast::{Declaration, MethodAliasDecl, MethodDecl, Span, Spanned};
use crate::library_exports::{CheckedExportKind, CheckedMethod, CheckedNamedExport};
use crate::typechecker::NamespaceMemberIdentities;

#[path = "api_contracts.rs"]
mod contracts;

impl NamespacePublicationInputs {
    /// Preserve the source API's checked presentation, limiting members and parent names to the ordinary public
    /// collector's contract. The exact source AST and retained export facts decide this; no body is checked.
    pub(crate) fn public_api(
        &self,
        api: &CheckedApiMetadata,
        members: &BTreeMap<String, NamespaceMemberIdentities>,
        program: &Program,
        package: &str,
    ) -> Result<CheckedApiMetadata, String> {
        let sources: BTreeMap<_, _> = program
            .declarations
            .iter()
            .filter_map(|source| nominal_name(&source.node).map(|name| (name, &source.node)))
            .collect();
        let contracts = contracts::PublicationContracts::new(&self.exports, members, package);
        // The contribution owns its public presentation while the admitted source interface remains borrowed.
        let mut public = api.clone();
        for declaration in &mut public.declarations {
            let name = declaration.name();
            let Some(source) = sources.get(name) else {
                contracts.project(declaration)?;
                continue;
            };
            let Some(export) = contracts.export(name) else {
                return Err(format!("public namespace declaration `{name}` has no checked export"));
            };
            if let (ApiDeclaration::Class(class), CheckedExportKind::Class(checked)) = (&mut *declaration, &export.kind)
            {
                class.extends = checked.extends.clone();
            }
            let methods = match declaration {
                ApiDeclaration::Model(value) => &mut value.methods,
                ApiDeclaration::Class(value) => &mut value.methods,
                ApiDeclaration::Trait(value) => &mut value.methods,
                ApiDeclaration::Enum(value) => &mut value.methods,
                ApiDeclaration::Newtype(value) => &mut value.methods,
                _ => continue,
            };
            let mut selected = authored_members(source);
            selected.extend(nominal_methods(export).iter().filter_map(|method| {
                let identity = method.canonical.as_ref()?;
                self.generated_members
                    .contains(identity)
                    .then_some((method.name.as_str(), identity.declaration_span))
            }));
            methods.retain(|method| selected.contains(&(method.name.as_str(), method.anchor.span)));
            contracts.project(declaration)?;
        }
        // Private aliases were removed from the consumer interface, but the library's inspection API keeps them.
        let mut declarations = std::mem::take(&mut public.declarations).into_iter();
        let mut restored = Vec::with_capacity(api.declarations.len() + self.private_aliases.len());
        for (position, alias) in &self.private_aliases {
            while restored.len() < *position {
                restored.push(
                    declarations
                        .next()
                        .ok_or("publication alias position exceeds its namespace")?,
                );
            }
            restored.push(ApiDeclaration::Alias(alias.clone()));
        }
        restored.extend(declarations);
        public.declarations = restored;
        Ok(crate::library_manifest::with_checked_type_origins(
            public,
            self.export_origins.as_ref(),
        ))
    }
}

/// The checked member table shared by the public collector and editable-namespace projection.
fn nominal_methods(export: &CheckedNamedExport) -> &[CheckedMethod] {
    match &export.kind {
        CheckedExportKind::Model(value) => &value.methods,
        CheckedExportKind::Class(value) => &value.methods,
        CheckedExportKind::Trait(value) => &value.methods,
        CheckedExportKind::Enum(value) => &value.methods,
        CheckedExportKind::Newtype(value) => &value.methods,
        _ => &[],
    }
}

/// The declaration name of a type whose editable namespace can contain additional member rows.
fn nominal_name(declaration: &Declaration) -> Option<&str> {
    match declaration {
        Declaration::Model(value) => Some(&value.name),
        Declaration::Class(value) => Some(&value.name),
        Declaration::Trait(value) => Some(&value.name),
        Declaration::Enum(value) => Some(&value.name),
        Declaration::Newtype(value) => Some(&value.name),
        _ => None,
    }
}

/// Authored methods and member aliases belong to the public API. A member partial and an inherited row do not;
/// generated methods join this set only through the checker's retained declaration evidence.
fn authored_members(declaration: &Declaration) -> BTreeSet<(&str, Span)> {
    let (methods, aliases): (&[Spanned<MethodDecl>], &[Spanned<MethodAliasDecl>]) = match declaration {
        Declaration::Model(value) => (&value.methods, &value.method_aliases),
        Declaration::Class(value) => (&value.methods, &value.method_aliases),
        Declaration::Trait(value) => (&value.methods, &value.method_aliases),
        Declaration::Enum(value) => (&value.methods, &[]),
        Declaration::Newtype(value) => (&value.methods, &value.method_aliases),
        _ => return BTreeSet::new(),
    };
    methods
        .iter()
        .map(|method| (method.node.name.as_str(), method.span))
        .chain(aliases.iter().map(|alias| (alias.node.name.as_str(), alias.span)))
        .collect()
}
