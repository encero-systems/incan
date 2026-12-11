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
        let [CallArg::Positional(capability), scope @ ..] = call.args else {
            self.errors.push(CompileError::type_error(
                "Restriction requires a capability followed by named scope".into(),
                call.span,
            ));
            return Some(ResolvedType::Unknown);
        };
        let Some(path) = dotted_path_segments(&capability.node) else {
            self.errors.push(CompileError::type_error(
                "Restriction requires a checked capability reference".into(),
                capability.span,
            ));
            return Some(ResolvedType::Unknown);
        };
        let Some(identity) = self.check_capability_requirement(&path, capability.span) else {
            return Some(ResolvedType::Unknown);
        };
        self.type_info
            .record_resolved_identity(capability.span, identity.clone());
        let Some(declaration) = self.restriction_declaration(&identity) else {
            self.errors.push(CompileError::type_error(
                "Restriction capability has no checked scope declaration".into(),
                capability.span,
            ));
            return Some(ResolvedType::Unknown);
        };
        if !call.type_args.is_empty() || !self.check_restriction_scope(&declaration, scope, call.span) {
            self.errors.push(CompileError::type_error(
                "invalid Restriction constructor arguments".into(),
                call.span,
            ));
            return Some(ResolvedType::Unknown);
        }
        match serde_json::to_string(&declaration) {
            Ok(encoded) => {
                self.type_info
                    .expressions
                    .restriction_declarations
                    .insert(call.span, encoded);
                Some(ResolvedType::Named(name.clone()))
            }
            Err(error) => {
                self.errors.push(CompileError::type_error(
                    format!("cannot retain Restriction declaration: {error}"),
                    call.span,
                ));
                Some(ResolvedType::Unknown)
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
