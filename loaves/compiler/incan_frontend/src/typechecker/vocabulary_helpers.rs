//! Check helper references against the ordinary public names of the vocabulary's own package.

use std::collections::BTreeSet;
use std::sync::Arc;

use incan_lang::lang::stdlib::find_namespace;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

use super::namespace_resolution::ResolvedNamespaceMemberKind;
use super::{SymbolKind, TypeChecker};
use crate::ast::{CallArg, Expr, Span, Spanned};
use crate::diagnostics::CompileError;

/// The authored source-module scope shared by the checkers of one vocabulary provider.
pub struct VocabularyPackage {
    /// The package publishing the referenced declarations.
    pub name: String,
    /// The modules the library can publish, identified by their source-root-relative paths.
    pub modules: BTreeSet<Vec<String>>,
}

impl TypeChecker {
    /// Allow the checked helper constructor to name this unit's authored public modules.
    pub fn set_vocabulary_package(&mut self, package: Arc<VocabularyPackage>) {
        self.vocabulary_package = Some(package);
    }

    /// Validate the static constructor's reference and retain its exact declaration for ordinary literal lowering.
    pub(in crate::typechecker) fn check_vocabulary_helper(
        &mut self,
        receiver: &Spanned<Expr>,
        method: &str,
        args: &[CallArg],
    ) -> Result<(), CompileError> {
        if method == "Helper"
            && self.is_vocabulary_expression_type(receiver.span, "IncanExprKind")
            && self.symbols.package_identity() != find_namespace("primitives").and_then(|namespace| namespace.package)
        {
            return Err(CompileError::new(
                "construct a checked helper with IncanExpr.helper".into(),
                receiver.span,
            ));
        }
        if method != "helper" || !self.is_vocabulary_expression_type(receiver.span, "IncanExpr") {
            return Ok(());
        }
        let [CallArg::Positional(reference), CallArg::Positional(_)] = args else {
            return Err(CompileError::new(
                "IncanExpr.helper requires a public callable reference and a span".into(),
                receiver.span,
            ));
        };
        let identity = self.vocabulary_helper_identity(reference)?;
        let encoded = serde_json::to_vec(&identity)
            .map_err(|error| CompileError::new(format!("cannot encode vocabulary helper: {error}"), reference.span))?;
        self.type_info
            .expressions
            .vocabulary_helper_tokens
            .insert(reference.span, encoded);
        self.type_info.record_resolved_identity(reference.span, identity);
        Ok(())
    }

    /// Recognize the actual standard expression model, including a locally renamed import of it.
    fn is_vocabulary_expression_type(&self, receiver: Span, name: &str) -> bool {
        self.type_info.resolved_identity(receiver).is_some_and(|identity| {
            identity.declaration_name == name
                && matches!(&identity.origin, SymbolOrigin::Package { library, module_path }
                    if find_namespace("primitives").and_then(|namespace| namespace.package) == Some(library.as_str())
                    && module_path.as_slice() == ["primitives", "vocab", "_syntax"])
        })
    }

    /// Resolve a checked namespace member and project its origin into the library's publication coordinates.
    fn vocabulary_helper_identity(&mut self, reference: &Spanned<Expr>) -> Result<CanonicalSymbolId, CompileError> {
        let refused = |message| CompileError::new(message, reference.span);
        let package = self
            .vocabulary_package
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| refused("IncanExpr.helper is only available in a vocabulary provider".into()))?;
        let Expr::Field(base, name) = &reference.node else {
            return Err(refused(
                "a vocabulary helper must name a public member of a package module".into(),
            ));
        };
        let Expr::Ident(namespace) = &base.node else {
            return Err(refused(
                "import the vocabulary helper's module and qualify the member with that binding".into(),
            ));
        };
        let path = self
            .module_namespace_path(namespace)
            .filter(|path| package.modules.contains(path))
            .ok_or_else(|| {
                refused(format!(
                    "vocabulary helper namespace `{namespace}` is not a module of `{}`",
                    package.name
                ))
            })?;
        let selected = self
            .resolve_module_namespace_member(&path, name)
            .map_err(|_| refused(format!("no public vocabulary helper `{namespace}.{name}`")))?;
        match selected.kind {
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Function(_)) => {}
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::FunctionOverloads(_)) => {
                return Err(refused(format!("duplicate vocabulary helper `{namespace}.{name}`")));
            }
            _ => {
                return Err(refused(format!(
                    "vocabulary helper `{namespace}.{name}` is not callable"
                )));
            }
        }
        let mut identity = selected.canonical.ok_or_else(|| {
            refused(format!(
                "vocabulary helper `{namespace}.{name}` has no checked declaration"
            ))
        })?;
        let module = match &identity.origin {
            SymbolOrigin::Module(path) => path,
            SymbolOrigin::Package { library, module_path } if library == &package.name => module_path,
            _ => {
                return Err(refused(format!(
                    "vocabulary helper `{namespace}.{name}` belongs to another package"
                )));
            }
        };
        if !package.modules.contains(module)
            || !matches!(
                identity.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Partial
            )
        {
            return Err(refused(format!(
                "vocabulary helper `{namespace}.{name}` is outside the public package"
            )));
        }
        let path = if module.as_slice() == ["lib"] {
            vec!["main".into()]
        } else {
            module.clone()
        };
        identity.origin = SymbolOrigin::Package {
            library: package.name.clone(),
            module_path: path,
        };
        Ok(identity)
    }
}
