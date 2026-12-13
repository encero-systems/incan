//! Check the standard Restriction constructor without turning capability declarations into runtime values.

use super::{CallArg, DirectCallSite, Expr, ResolvedType, TypeChecker};
use crate::diagnostics::CompileError;
use crate::typechecker::collect::dotted_path_segments;
use incan_lang::lang::stdlib;
use incan_semantics_core::SymbolOrigin;
use incan_semantics_core::authority::{CapabilityGrantDeclaration, ScopeValueKind};
use std::collections::BTreeSet;

impl TypeChecker {
    /// Resolve a source restriction against the checked capability and its declared scope dimensions.
    pub(super) fn check_restriction_call(&mut self, call: &DirectCallSite<'_>) -> Option<ResolvedType> {
        let Expr::Ident(name) = &call.callee.node else {
            return None;
        };
        let binding = self.symbols.lookup(name)?;
        let identity = self.symbols.identity_of(binding)?;
        let SymbolOrigin::Package { library, module_path } = &identity.origin else {
            return None;
        };
        let runtime = stdlib::STDLIB_NAMESPACES
            .iter()
            .find(|module| module.name == stdlib::STDLIB_RUNTIME)?;
        if identity.declaration_name != stdlib::RESTRICTION_TYPE_NAME
            || runtime.package != Some(library.as_str())
            || !module_path.iter().any(|segment| segment == stdlib::STDLIB_RUNTIME)
        {
            return None;
        }
        self.type_info
            .record_resolved_identity(call.callee.span, identity.clone());
        Some(
            if self.check_restriction_arguments(call.type_args, call.args, call.span) {
                ResolvedType::Named(name.clone())
            } else {
                ResolvedType::Unknown
            },
        )
    }

    /// Admit only the bundled restriction context until general context managers are available (#560).
    pub(in crate::typechecker) fn check_restriction_context(&mut self, manager: &crate::ast::Spanned<Expr>) {
        if let Expr::MethodCall(module, name, types, arguments) = &manager.node
            && name == stdlib::RESTRICT_MANAGER
            && let Some((_, path)) = self.imported_module_for_expr(module)
            && path.iter().map(String::as_str).eq([
                stdlib::STDLIB_ROOT,
                stdlib::STDLIB_RUNTIME,
                stdlib::CAPABILITIES_MODULE,
            ])
            && (self.owns_standard_module(&path)
                || self
                    .loaves
                    .admitted_owner_of(&path)
                    .is_some_and(|owner| owner.name == stdlib::HOST_AUTHORITY_PACKAGE))
        {
            self.record_module_namespace_reference(module.span, &path);
            self.check_restriction_arguments(types, arguments, manager.span);
            return;
        }
        self.errors.push(CompileError::type_error(
            "with requires the standard capabilities.restrict context manager".into(),
            manager.span,
        ));
    }

    /// Bind the checked capability and scope identically for lexical scopes and restriction values.
    fn check_restriction_arguments(
        &mut self,
        types: &[crate::ast::Spanned<crate::ast::Type>],
        arguments: &[CallArg],
        span: crate::ast::Span,
    ) -> bool {
        let [CallArg::Positional(capability), scope @ ..] = arguments else {
            self.errors.push(CompileError::type_error(
                "Restriction requires a capability followed by named scope".into(),
                span,
            ));
            return false;
        };
        let Some(path) = dotted_path_segments(&capability.node) else {
            self.errors.push(CompileError::type_error(
                "Restriction requires a checked capability reference".into(),
                capability.span,
            ));
            return false;
        };
        let Some(identity) = self.check_capability_requirement(&path, capability.span) else {
            return false;
        };
        self.type_info
            .record_resolved_identity(capability.span, identity.clone());
        let Some(declaration) = self.restriction_declaration(&identity) else {
            self.errors.push(CompileError::type_error(
                "Restriction capability has no checked scope declaration".into(),
                capability.span,
            ));
            return false;
        };
        if !types.is_empty() || !self.check_restriction_scope(&declaration, scope, span) {
            self.errors.push(CompileError::type_error(
                "invalid Restriction constructor arguments".into(),
                span,
            ));
            return false;
        }
        match serde_json::to_string(&declaration) {
            Ok(encoded) => {
                self.type_info
                    .expressions
                    .restriction_declarations
                    .insert(span, encoded);
                true
            }
            Err(error) => {
                self.errors.push(CompileError::type_error(
                    format!("cannot retain Restriction declaration: {error}"),
                    span,
                ));
                false
            }
        }
    }

    /// Read the declaration fact from its source checking pass or its admitting Loaf.
    fn restriction_declaration(
        &self,
        identity: &incan_semantics_core::CanonicalSymbolId,
    ) -> Option<CapabilityGrantDeclaration> {
        self.type_info
            .declarations
            .capabilities
            .get(identity)
            .map(|checked| checked.grant_declaration(identity.clone()))
            .or_else(|| self.loaves.capability_declaration(identity).cloned())
    }

    /// Check each authored named scope exactly once before the values enter Body IR.
    fn check_restriction_scope(
        &mut self,
        declaration: &CapabilityGrantDeclaration,
        scope: &[CallArg],
        span: crate::ast::Span,
    ) -> bool {
        let mut names = BTreeSet::new();
        for argument in scope {
            let CallArg::Named(name, value) = argument else {
                return false;
            };
            let name = name.node.as_str();
            let Some(kind) = declaration.scope.get(name) else {
                self.errors.push(CompileError::type_error(
                    format!("Restriction capability has no `{name}` scope"),
                    span,
                ));
                return false;
            };
            if !names.insert(name) {
                self.errors
                    .push(CompileError::type_error(format!("Restriction repeats `{name}`"), span));
                return false;
            }
            let expected = match kind {
                ScopeValueKind::Text | ScopeValueKind::PhysicalPath => ResolvedType::Str,
                ScopeValueKind::Integer => ResolvedType::Int,
                ScopeValueKind::Boolean => ResolvedType::Bool,
            };
            let actual = self.check_expr_with_expected(value, Some(&expected));
            if !self.types_compatible(&actual, &expected) {
                self.errors.push(CompileError::type_error(
                    format!("invalid value for Restriction scope `{name}`"),
                    value.span,
                ));
                return false;
            }
        }
        true
    }
}
