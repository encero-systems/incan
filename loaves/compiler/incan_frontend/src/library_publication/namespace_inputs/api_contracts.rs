//! Project package-facing identities and ownership from the namespace's admitted declaration facts.

use std::collections::BTreeMap;

use crate::api_metadata::{
    ApiCallableMetadata, ApiDeclaration, ApiFunction, ApiMethod, ApiProperty, DecoratorMetadata,
};
use crate::ast::Span;
use crate::library_exports::{
    CheckedExportKind, CheckedExportProjection, CheckedFunctionExport, CheckedMethod, CheckedNamedExport,
};
use crate::library_manifest::{CanonicalIdentityExport, FieldExport};
use crate::ownership_metadata::CheckedOwnershipContract;
use crate::typechecker::NamespaceMemberIdentities;
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

/// Borrowed declaration directories for one demanded projection. Package conversion changes the public view;
/// the checked provider identities and source namespace remain untouched.
pub(super) struct PublicationContracts<'a> {
    exports: BTreeMap<&'a str, &'a CheckedNamedExport>,
    functions: BTreeMap<Span, BTreeMap<&'a str, &'a CheckedFunctionExport>>,
    members: &'a BTreeMap<String, NamespaceMemberIdentities>,
    package: &'a str,
}

impl<'a> PublicationContracts<'a> {
    /// Index the existing export buffer once without copying its names or payloads.
    pub(super) fn new(
        exports: &'a [CheckedNamedExport],
        members: &'a BTreeMap<String, NamespaceMemberIdentities>,
        package: &'a str,
    ) -> Self {
        let mut held = Self {
            exports: BTreeMap::new(),
            functions: BTreeMap::new(),
            members,
            package,
        };
        for export in exports {
            held.exports.insert(&export.name, export);
            if export.identity.projection == CheckedExportProjection::Direct
                && let (Some(identity), CheckedExportKind::Function(function)) =
                    (&export.identity.canonical, &export.kind)
            {
                held.functions
                    .entry(identity.declaration_span)
                    .or_default()
                    .insert(&export.name, function);
            }
        }
        held
    }

    /// Borrow the checked export of a nominal declaration or public alias.
    pub(super) fn export(&self, name: &str) -> Option<&'a CheckedNamedExport> {
        self.exports.get(name).copied()
    }

    /// Restore the package-facing fields that a source API intentionally omits or marks unrepresentable.
    pub(super) fn project(&self, declaration: &mut ApiDeclaration) -> Result<(), String> {
        // ---- Callable and alias contracts ----
        match declaration {
            ApiDeclaration::Function(function) => {
                let checked = self
                    .functions
                    .get(&function.anchor.span)
                    .and_then(|set| set.get(function.name.as_str()))
                    .ok_or_else(|| {
                        format!(
                            "public function `{}` has no admitted declaration contract",
                            function.name
                        )
                    })?;
                project_function(function, checked, self.package);
                return Ok(());
            }
            ApiDeclaration::Alias(alias) => {
                if let Some(export) = self.export(&alias.name)
                    && let CheckedExportKind::Alias(checked) = &export.kind
                    && let (Some(projected), Some(function)) =
                        (&mut alias.projected_function, &checked.projected_function)
                {
                    project_callable(&mut projected.callable, function.ownership.as_ref(), self.package);
                    project_decorators(&mut projected.decorators, function.ownership.as_ref(), self.package);
                }
                return Ok(());
            }
            _ => {}
        }

        // ---- Nominal fields and variants ----
        let Some(export) = self.export(declaration.name()) else {
            return Ok(());
        };
        let facts = self.members.get(export.name.as_str());
        let (methods, checked) = match (declaration, &export.kind) {
            (ApiDeclaration::Model(value), CheckedExportKind::Model(checked)) => {
                project_fields(&mut value.fields, facts, self.package);
                project_properties(&mut value.properties, facts, self.package);
                (&mut value.methods, &checked.methods)
            }
            (ApiDeclaration::Class(value), CheckedExportKind::Class(checked)) => {
                project_fields(&mut value.fields, facts, self.package);
                project_properties(&mut value.properties, facts, self.package);
                (&mut value.methods, &checked.methods)
            }
            (ApiDeclaration::Trait(value), CheckedExportKind::Trait(checked)) => (&mut value.methods, &checked.methods),
            (ApiDeclaration::Newtype(value), CheckedExportKind::Newtype(checked)) => {
                (&mut value.methods, &checked.methods)
            }
            (ApiDeclaration::Enum(value), CheckedExportKind::Enum(checked)) => {
                for variant in &mut value.variants {
                    if let Some(identity) = facts.and_then(|facts| facts.variant(&variant.name)) {
                        variant.canonical = public_identity(self.package, identity);
                    }
                }
                (&mut value.methods, &checked.methods)
            }
            _ => return Ok(()),
        };

        // ---- Selected method contracts ----
        let index = MethodContracts::new(checked);
        for method in methods {
            let identity = facts.and_then(|facts| facts.method(method).or_else(|| facts.only_method(&method.name)));
            let checked = index.select(method, identity)?;
            method.canonical = checked
                .canonical
                .as_ref()
                .and_then(|identity| public_identity(self.package, identity));
            method.ownership = checked
                .ownership
                .as_ref()
                .map(|contract| crate::library_manifest::ownership::project(self.package, contract));
            crate::library_manifest::ownership::mark_types(
                method.ownership.as_ref(),
                &mut method.params,
                &mut method.return_type,
            );
            method.read_decorators = checked
                .read_decorators
                .iter()
                .map(|application| {
                    crate::library_manifest::MethodReadDecoratorExport::from_checked(application, Some(self.package))
                })
                .collect();
            project_decorators(&mut method.decorators, checked.ownership.as_ref(), self.package);
        }
        Ok(())
    }
}

/// A name's checked methods, indexed by identity, with its sole non-source member when unambiguous.
#[derive(Default)]
struct MethodGroup<'a> {
    identities: BTreeMap<&'a CanonicalSymbolId, &'a CheckedMethod>,
    sole: Option<&'a CheckedMethod>,
    count: usize,
}

/// Borrowed method directories built once for one nominal's API rows.
struct MethodContracts<'a>(BTreeMap<&'a str, MethodGroup<'a>>);

impl<'a> MethodContracts<'a> {
    /// Index each retained method once; no signature scan is repeated for an overload row.
    fn new(methods: &'a [CheckedMethod]) -> Self {
        let mut groups = BTreeMap::<&str, MethodGroup<'a>>::new();
        for method in methods {
            let group = groups.entry(&method.name).or_default();
            group.count += 1;
            group.sole = (group.count == 1).then_some(method);
            if let Some(identity) = &method.canonical {
                group.identities.insert(identity, method);
            }
        }
        Self(groups)
    }

    /// Select the admitted source identity, or a single checked method without a source anchor. Ambiguity is refused.
    fn select(&self, row: &ApiMethod, identity: Option<&CanonicalSymbolId>) -> Result<&'a CheckedMethod, String> {
        self.0
            .get(row.name.as_str())
            .and_then(|group| match identity {
                Some(identity) => group.identities.get(identity).copied(),
                None => group.sole,
            })
            .ok_or_else(|| format!("public method `{}` has no unambiguous admitted contract", row.name))
    }
}

/// Source declarations acquire their declared package only in the public view. Rust and builtin identities remain
/// absent from API member identity fields, as in the ordinary library collector.
fn public_identity(package: &str, identity: &CanonicalSymbolId) -> Option<CanonicalIdentityExport> {
    match &identity.origin {
        SymbolOrigin::Module(_) | SymbolOrigin::Package { .. } => {
            CanonicalIdentityExport::from_canonical(package, identity)
        }
        _ => None,
    }
}

/// Project the stored field identities while preserving authored order and declaration metadata.
fn project_fields(fields: &mut [FieldExport], facts: Option<&NamespaceMemberIdentities>, package: &str) {
    for field in fields {
        if let Some(identity) = facts.and_then(|facts| facts.field(&field.name)) {
            field.canonical = public_identity(package, identity);
        }
    }
}

/// Project the stored property identities without resolving a name against a new checker.
fn project_properties(properties: &mut [ApiProperty], facts: Option<&NamespaceMemberIdentities>, package: &str) {
    for property in properties {
        if let Some(identity) = facts.and_then(|facts| facts.property(&property.name)) {
            property.canonical = public_identity(package, identity);
        }
    }
}

/// Preserve the authored signature while projecting its checked ownership contract in the declaring package.
fn project_function(function: &mut ApiFunction, checked: &CheckedFunctionExport, package: &str) {
    function.ownership = checked
        .ownership
        .as_ref()
        .map(|contract| crate::library_manifest::ownership::project(package, contract));
    crate::library_manifest::ownership::mark_types(
        function.ownership.as_ref(),
        &mut function.params,
        &mut function.return_type,
    );
    project_decorators(&mut function.decorators, checked.ownership.as_ref(), package);
}

/// Reapply a checked contract to an existing callable presentation; ownership marking is idempotent.
fn project_callable(callable: &mut ApiCallableMetadata, contract: Option<&CheckedOwnershipContract>, package: &str) {
    callable.ownership = contract.map(|contract| crate::library_manifest::ownership::project(package, contract));
    crate::library_manifest::ownership::mark_types(
        callable.ownership.as_ref(),
        &mut callable.params,
        &mut callable.return_type,
    );
}

/// Decorator metadata retains a copy of the authored callable, which needs the same public ownership projection.
fn project_decorators(
    decorators: &mut [DecoratorMetadata],
    contract: Option<&CheckedOwnershipContract>,
    package: &str,
) {
    for decorator in decorators {
        if let Some(callable) = &mut decorator.decorated_callable {
            project_callable(callable, contract, package);
        }
    }
}
