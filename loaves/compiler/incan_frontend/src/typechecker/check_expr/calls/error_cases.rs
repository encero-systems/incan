//! Select authored case constructors through the checked error namespace.

use super::{
    Expr, PublicModuleConstructorContext, ResolvedCallSite, ResolvedType, Span, Spanned, TypeChecker, TypeInfo,
};
use crate::ast::ErrorAliasRole;
use crate::diagnostics::CompileError;
use crate::typechecker::collect::dotted_path_segments;

impl TypeChecker {
    /// Resolve a case path against the same case aliases used in type position. Argument binding uses the original
    /// model payload's field identities and defaults and retains the defining case's canonical input and result.
    pub(super) fn check_error_case(
        &mut self,
        base: &Spanned<Expr>,
        member: &str,
        call: ResolvedCallSite<'_>,
        written_call: bool,
    ) -> Option<ResolvedType> {
        let mut segments = dotted_path_segments(&base.node)?;
        segments.push(member.into());
        let (written, alias) = self.qualified_error_alias(&segments)?;
        if alias.error_role != Some(ErrorAliasRole::Case) {
            return None;
        }
        let concrete = self.expand_type_aliases(alias.target.clone());
        let (name, _) = crate::typechecker::union_member_identity::nominal_parts(&concrete)?;
        let info = self.lookup_semantic_type_info(name)?;
        let TypeInfo::Model(model) = info else {
            return None;
        };
        let defining_case = if model.error_path.is_some() {
            alias
                .nominal_identities
                .get(name)
                .or_else(|| self.type_info.declarations.named_type_identities.get(name))
                .cloned()
                .or_else(|| self.named_type_reference_identity(name))
                .or_else(|| self.public_library_type_identities.get(name)?.canonical.clone())?
        } else {
            self.imported_error_case_identity(name)?
        };
        let authored_payload = model
            .fields
            .values()
            .any(|field| field.visibility == crate::ast::Visibility::Public);
        if authored_payload != written_call {
            self.check_call_args(call.args);
            let detail = if written_call {
                "is a payload-free error value"
            } else {
                "requires its payload arguments"
            };
            self.errors
                .push(CompileError::type_error(format!("'{written}' {detail}"), call.span));
            return Some(ResolvedType::Unknown);
        }
        let info = info.clone();
        let callee_span = call.callee_span.unwrap_or(call.span);
        self.type_info
            .record_resolved_identity(callee_span, defining_case.clone());
        self.type_info.record_resolved_identity(call.span, defining_case);
        Some(self.check_public_module_type_constructor_call(
            PublicModuleConstructorContext {
                display_name: &written,
                canonical_name: name,
                type_info: &info,
            },
            call,
        ))
    }

    /// Check a payload-free case value with the same construction authority as its family's other cases.
    pub(in crate::typechecker::check_expr) fn check_error_case_value(
        &mut self,
        base: &Spanned<Expr>,
        member: &str,
        span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> Option<ResolvedType> {
        self.check_error_case(
            base,
            member,
            ResolvedCallSite {
                callee_span: None,
                type_args: &[],
                args: &[],
                span,
                expected_return_ty,
            },
            false,
        )
    }
}
