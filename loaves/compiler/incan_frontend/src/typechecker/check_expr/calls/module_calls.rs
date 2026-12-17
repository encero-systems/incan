//! Resolve module call spellings once, then check the selected declaration or value.

use super::{
    CallableParam, CanonicalSymbolId, Expr, IdentKind, PublicModuleConstructorContext, ResolvedCallSite, ResolvedType,
    RustItemInfo, RustItemKind, Span, Spanned, SurfaceTypeId, SymbolKind, TypeChecker, TypeInfo,
    canonical_public_library_type_name, errors, surface_types,
};
use crate::typechecker::ResolvedNamespaceMemberKind;

impl TypeChecker {
    /// Resolve a source or Loaf module qualifier and check the member on its selected call route.
    /// A qualifier that denotes a type or value is left to ordinary receiver resolution. A subscript belongs to a
    /// selected value member; declarations accept only the type reading.
    pub(in crate::typechecker::check_expr) fn check_module_call(
        &mut self,
        base: &Spanned<Expr>,
        member: &str,
        call: ResolvedCallSite<'_>,
        subscript: Option<&Spanned<Expr>>,
    ) -> Option<ResolvedType> {
        if let Some(result) = self.check_error_case(base, member, call, true) {
            return Some(result);
        }
        let (module_name, module_path) = self.imported_module_for_expr(base)?;
        self.record_module_namespace_reference(base.span, &module_path);
        if let Some((head, head_span)) = Self::dotted_namespace_head(base) {
            self.check_namespace_head(head, head_span);
        }
        let resolved = match self.resolve_module_namespace_member(&module_path, member) {
            Ok(resolved) => resolved,
            Err(failure) => {
                self.report_namespace_resolution_failure(failure, call.span);
                return Some(ResolvedType::Unknown);
            }
        };
        if let Some(subscript) = subscript {
            if let ResolvedNamespaceMemberKind::Symbol(
                SymbolKind::Variable(_) | SymbolKind::Static(_) | SymbolKind::Field(_) | SymbolKind::Property(_),
            ) = &resolved.kind
            {
                return Some(self.check_indexed_call(subscript, call));
            }
            if call.type_args.is_empty() {
                let nongeneric = match &resolved.kind {
                    ResolvedNamespaceMemberKind::Symbol(kind) => Self::bracket_target_is_nongeneric(kind),
                    ResolvedNamespaceMemberKind::Method(method) => method.type_params.is_empty(),
                    ResolvedNamespaceMemberKind::SurfaceType(_) => true,
                };
                return Some(self.refuse_expression_as_type_argument(member, nongeneric, subscript.span, call));
            }
        }
        let callee_span = call.callee_span.unwrap_or(call.span);
        let callable = format!("{module_name}.{member}");
        if matches!(&resolved.kind, ResolvedNamespaceMemberKind::Symbol(_)) {
            self.record_namespace_member_reference(callee_span, &resolved);
        }
        let kind = match resolved.kind {
            ResolvedNamespaceMemberKind::SurfaceType(surface) => {
                return Some(self.check_module_surface_constructor(
                    surface,
                    resolved.canonical,
                    resolved.surface_rust_item,
                    call,
                ));
            }
            ResolvedNamespaceMemberKind::Symbol(kind) => kind,
            ResolvedNamespaceMemberKind::Method(_) => {
                self.check_call_args(call.args);
                self.errors
                    .push(errors::namespace_member_not_found(&module_name, member, call.span));
                return Some(ResolvedType::Unknown);
            }
        };
        if let Some(library) = resolved.public_library.as_deref()
            && let Some((_, rest)) = self.loaf_module(&module_path)
            && let Some(projection) =
                self.lookup_pub_library_module_partial_projection(library, &rest, member, &callable)
        {
            self.type_info.record_partial_projection(projection);
        }
        if let Some(source) = resolved.source_module_path.as_ref()
            && let Some(source_kind) = Self::source_target_kind_for_symbol(&kind)
        {
            self.record_source_target(call.span, source.clone(), resolved.source_name.clone(), source_kind);
            if callee_span != call.span {
                self.record_source_target(callee_span, source.clone(), resolved.source_name.clone(), source_kind);
            }
        }
        Some(match &kind {
            SymbolKind::Function(info) => self.check_selected_function_call(&callable, info, call),
            SymbolKind::FunctionOverloads(overloads) => self.validate_function_overload_call_with_callee_span(
                &callable,
                overloads,
                call.type_args,
                call.args,
                call.span,
                Some(callee_span),
                call.expected_return_ty,
            ),
            SymbolKind::Type(info @ (TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Newtype(_))) => {
                let canonical = resolved.public_library.as_deref().map_or_else(
                    || resolved.source_name.clone(),
                    |library| {
                        let root_len = self.loaf_binding_root(library).len();
                        let source = resolved.source_module_path.as_deref().unwrap_or_default();
                        let path = source
                            .iter()
                            .skip(root_len)
                            .map(String::as_str)
                            .chain(std::iter::once(resolved.source_name.as_str()))
                            .collect::<Vec<_>>();
                        canonical_public_library_type_name(library, &path.join("::"))
                    },
                );
                self.check_public_module_type_constructor_call(
                    PublicModuleConstructorContext {
                        display_name: &callable,
                        canonical_name: &canonical,
                        type_info: info,
                    },
                    call,
                )
            }
            SymbolKind::RustItem(info) => {
                if let Some(result) = self.check_declared_rust_direct_call(info, call) {
                    result
                } else {
                    self.check_call_args(call.args);
                    self.errors
                        .push(errors::rust_constructor_metadata_unavailable(&info.path, call.span));
                    ResolvedType::Unknown
                }
            }
            _ => self.check_module_member_value_call(&callable, &kind, call),
        })
    }

    /// Check a compiler surface constructor through the same published identity and fixed signature as its import.
    fn check_module_surface_constructor(
        &mut self,
        surface: SurfaceTypeId,
        identity: Option<CanonicalSymbolId>,
        rust_item: Option<RustItemInfo>,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let member = surface_types::as_str(surface);
        let callee_span = call.callee_span.unwrap_or(call.span);
        if surface != SurfaceTypeId::Html {
            self.check_call_args(call.args);
            self.errors
                .push(errors::value_not_callable(Some(member), "type", call.span));
            return ResolvedType::Unknown;
        }
        if !call.type_args.is_empty() {
            self.errors
                .push(errors::explicit_call_site_type_args_not_supported(call.span));
        }
        let parameters = [CallableParam::positional(ResolvedType::Str)];
        self.check_call_arg_types_for_params(call.args, &parameters);
        self.type_info
            .record_call_site_callable_params_exact(call.span, &parameters);
        let identity = identity.or_else(|| self.surface_type_identity(surface));
        let native_path = identity
            .as_ref()
            .and_then(incan_semantics_core::body_ir::native_nominal_item);
        let checked_layout = rust_item.and_then(|info| {
            let metadata = info.metadata.as_deref()?;
            match &metadata.kind {
                RustItemKind::Type(layout) => Some((info.path, layout.clone())),
                _ => None,
            }
        });
        if let Some((path, layout)) = checked_layout {
            self.retain_rust_layout(&path, &layout);
        }
        let result = native_path.map_or_else(|| ResolvedType::Named(member.to_string()), ResolvedType::RustPath);
        if let Some(identity) = identity {
            self.record_body_ir_html_constructor_with_owner(call.args, call.span, &identity);
            if callee_span != call.span {
                self.type_info.record_resolved_identity(callee_span, identity);
            }
        }
        self.record_module_constructor_callee(call.span, callee_span, &result);
        result
    }

    /// Type a function-valued member with the ordinary value-call binder, or refuse a member without a call contract.
    fn check_module_member_value_call(
        &mut self,
        callable: &str,
        kind: &SymbolKind,
        call: ResolvedCallSite<'_>,
    ) -> ResolvedType {
        let ty = match kind {
            SymbolKind::Variable(info) => Some(&info.ty),
            SymbolKind::Static(info) => Some(&info.ty),
            _ => None,
        };
        if let Some(ResolvedType::Function(params, result)) = ty {
            if !call.type_args.is_empty() {
                self.errors
                    .push(errors::explicit_call_site_type_args_not_supported(call.span));
            }
            if let Some(callee_span) = call.callee_span {
                self.record_expr_type(callee_span, ResolvedType::Function(params.clone(), result.clone()));
            }
            return self.check_function_value_call(callable, params, result, None, call);
        }
        self.check_call_args(call.args);
        if matches!(kind, SymbolKind::Module(_)) {
            self.errors.push(errors::module_not_callable(callable, call.span));
        } else if let Some(ty) = ty {
            if !self.refuse_uncallable_value(Some(callable), ty, call.span) {
                self.errors.push(errors::value_not_callable(
                    Some(callable),
                    &self.diagnostic_source_type(ty),
                    call.span,
                ));
            }
        } else {
            self.errors.push(crate::diagnostics::CompileError::type_error(
                format!("Qualified member '{callable}' cannot be called"),
                call.span,
            ));
        }
        ResolvedType::Unknown
    }
}
