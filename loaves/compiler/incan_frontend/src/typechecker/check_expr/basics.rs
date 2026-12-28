//! Check basic expressions (identifiers, literals, and `self`).
//!
//! These helpers implement the low-level building blocks used throughout expression checking: name resolution against
//! the [`SymbolTable`], literal typing, and resolving `self` inside methods.

use crate::ast::{Literal, Span, Type};
use crate::diagnostics::{CompileError, errors};
use crate::symbols::{ResolvedType, Symbol, SymbolId, SymbolKind, TypeInfo, resolve_type};
use crate::typechecker::{IdentKind, SourceTargetInfo};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::SemanticSourceTargetKind;

use super::{GenericPartialTarget, TypeChecker};

impl TypeChecker {
    /// Resolve an identifier to its type, including type-receiver `Self` in an owning method, and materialize
    /// source-defined prelude values before reporting an unknown name.
    pub(in crate::typechecker::check_expr) fn check_ident(&mut self, name: &str, span: Span) -> ResolvedType {
        if name == "Self" && self.is_type_receiver_span(span) {
            let ty = self.current_method_owner_type().unwrap_or(ResolvedType::SelfType);
            if self.current_method_owner.is_some() || self.current_trait_name.is_some() {
                self.type_info.expressions.ident_kinds.insert(span, IdentKind::TypeName);
                return ty;
            }
        }

        // Note: `math` module requires `import math` (like Python).
        // When imported, it's registered as a Module symbol and found via normal lookup.

        if let Some(consumed_span) = self.consumed_iterator_bindings.get(name).copied() {
            self.errors.push(CompileError::type_error(
                format!(
                    "iterator binding `{name}` was consumed by an iterator operation at byte range {}..{}; clone or recreate the iterator before reusing it",
                    consumed_span.start, consumed_span.end
                ),
                span,
            ));
        }
        if let Some(transfer_span) = self.transferred_c_resource_bindings.get(name).copied() {
            self.errors.push(CompileError::type_error(
                format!(
                    "C resource binding `{name}` was transferred to native code at byte range {}..{}; it cannot be used again",
                    transfer_span.start, transfer_span.end
                ),
                span,
            ));
        }

        // The first read's use is what fixes an open constructor's type arguments; note it on any watched binding by
        // this name before anything else decides how the read resolves (#1720, #2481).
        self.mark_open_rust_generic_binding_read(name, span);

        if self.symbols.lookup(name).is_none() {
            self.materialize_implicit_prelude_value(name, span);
        }
        let Some(sym_id) = self.symbols.lookup(name) else {
            self.report_unknown_value(name, span);
            return ResolvedType::Unknown;
        };
        if let Err(failure) = self.resolve_qualified_name(&[name.to_string()]) {
            self.report_namespace_resolution_failure(failure, span);
            return ResolvedType::Unknown;
        }
        self.observe_comprehension_source_read(sym_id, span);
        self.note_mut_param_read(name, span);
        if self.symbols.identity_of(sym_id).is_some_and(|identity| {
            identity.kind == SemanticSourceTargetKind::Receiver && identity.declaration_name == "cls"
        }) {
            // `cls` is only a constructor callee. Keeping the source receiver in the symbol table gives constructor
            // calls a canonical identity without turning the class token into an ordinary runtime value.
            self.errors.push(errors::unknown_symbol(name, span));
            return ResolvedType::Unknown;
        }
        // ---- RFC 120: record which canonical identity this reference resolved to ----
        //
        // Strictly the resolved binding's own identity: import bindings carry their proven target identity (attached
        // at definition or back-filled when the proof lands — see `SymbolTable::backfill_import_identity`), so no
        // name-keyed fallback exists here that a shadowing definition could make stale.
        if let Some(identity) = self.symbols.identity_of(sym_id).cloned() {
            if let Some(SymbolKind::Variant(info)) = self.symbols.get(sym_id).map(|symbol| &symbol.kind) {
                let owner = info.enum_name.clone();
                self.record_nominal_member_identity(&owner, span, identity);
            } else {
                self.type_info.record_resolved_identity(span, identity);
            }
        }
        let Ok(source_target) = self.identifier_value_surface(name, sym_id, span) else {
            return ResolvedType::Unknown;
        };
        let ty = self.resolve_identifier_symbol(name, sym_id, span, source_target);
        self.empty_local_read_type(span, Some(&ty)).unwrap_or(ty)
    }

    /// Report an unresolved value, pointing to an enclosing chain's pattern when it bound this spelling.
    pub(in crate::typechecker) fn report_unknown_value(&mut self, name: &str, span: Span) {
        let mut error = errors::unknown_symbol(name, span);
        if let Some((_, binding)) = self
            .statement_blocks
            .branch_pattern_names
            .iter()
            .rev()
            .find(|(bound, _)| bound == name)
        {
            error = error.with_related_span(*binding, format!("`{name}` exists only in this branch's body"));
        }
        let error = self.explain_unbound_name(error, name);
        self.errors.push(error);
    }

    /// Validate a resolved binding's ordinary value surface before type dispatch. Retain the source target at its
    /// original point before output-slot checks; symbol IDs remain stable because this phase defines no bindings.
    fn identifier_value_surface(
        &mut self,
        name: &str,
        sym_id: SymbolId,
        span: Span,
    ) -> Result<Option<SourceTargetInfo>, ()> {
        let Some(sym) = self.symbols.get(sym_id) else {
            self.errors.push(errors::unknown_symbol(name, span));
            return Err(());
        };
        if let Some(span_carrier) = self.c_abi_span_bindings.get(name).copied() {
            if let Some(consumed_at) = self
                .consumed_c_abi_span_bindings
                .get(&span_carrier.binding_span)
                .copied()
            {
                self.errors.push(CompileError::type_error(
                    format!(
                        "checked mutable C span `{name}` was already consumed at byte range {}..{}; it cannot be used again",
                        consumed_at.start, consumed_at.end
                    ),
                    span,
                ));
            } else {
                self.errors.push(CompileError::type_error(
                    format!(
                        "checked C span `{name}` has no ordinary value surface; use its closed bridge methods only in the declared checked C call"
                    ),
                    span,
                ));
            }
            return Err(());
        }
        if let SymbolKind::Variable(info) = &sym.kind
            && matches!(&info.ty, ResolvedType::Named(identity) if identity == incan_lang::lang::c_abi::SCOPED_C_STRING_VIEW_TYPE_ID)
        {
            // A scoped C text view is read only as the receiver of `copy_utf8`, in the closure depth it was bound at
            // (RFC 116); any other read would let it outlive the memory it points into.
            let receiver = self.scoped_c_string_view_receivers.contains(&span);
            let bound_depth = self.scoped_c_string_view_bindings.get(&sym.span).copied().unwrap_or(0);
            if !receiver || self.closure_depth > bound_depth {
                self.errors.push(errors::scoped_c_string_view_escapes(span));
                return Err(());
            }
        }
        let source_target = self.source_target_for_symbol(name, &sym.kind);
        let slot_depth = self
            .pending_c_abi_output_slots
            .get(name)
            .filter(|_| {
                matches!(&sym.kind, SymbolKind::Variable(info)
                if info.ty == ResolvedType::Unknown || matches!(&info.ty, ResolvedType::Named(identity)
                    if incan_lang::lang::c_abi::parse_output_slot_type_identity(identity).is_some()))
            })
            .map(|slot| slot.closure_depth)
            .or_else(|| {
                let SymbolKind::Variable(info) = &sym.kind else {
                    return None;
                };
                let ResolvedType::Named(identity) = &info.ty else {
                    return None;
                };
                self.type_info
                    .c_abi
                    .output_slots
                    .iter()
                    .find(|slot| &slot.identity == identity)
                    .map(|slot| slot.closure_depth)
            });
        if let Some(depth) = slot_depth
            && (!self.c_abi_raw_argument_spans.contains(&span) || self.closure_depth > depth)
        {
            self.errors.push(CompileError::type_error(
                "C output slots have no ordinary value surface and cannot be captured; use the checked raw call and take()".to_string(), span,
            ));
            return Err(());
        }
        Ok(source_target)
    }

    /// Dispatch an already validated symbol ID without snapshotting its potentially large declaration metadata.
    /// Type tokens and Rust items use their own value boundaries; ordinary symbols publish their retained kind/type.
    fn resolve_identifier_symbol(
        &mut self,
        name: &str,
        sym_id: SymbolId,
        span: Span,
        source_target: Option<SourceTargetInfo>,
    ) -> ResolvedType {
        let Some(sym) = self.symbols.get(sym_id) else {
            self.errors.push(errors::unknown_symbol(name, span));
            return ResolvedType::Unknown;
        };
        if let Some((kind, ty)) = self.module_identifier_facts(name) {
            // A name that denotes a namespace has no type: its one fact is the namespace, read where a member is
            // resolved through it. It cannot be bound, passed, returned or stored.
            if !self.is_namespace_position_span(span) {
                self.errors.push(errors::module_used_as_value(name, span));
                self.type_info.expressions.ident_kinds.insert(span, kind);
                return ResolvedType::Unknown;
            }
            self.type_info.expressions.namespace_name_spans.insert(span);
            return self.finish_identifier_read(span, kind, ty, source_target);
        }
        let (kind, ty) = match &sym.kind {
            SymbolKind::Variable(info) => (IdentKind::Value, info.ty.clone()),
            SymbolKind::Static(info) => (IdentKind::Static, info.ty.clone()),
            SymbolKind::Function(info) => {
                if let Some(error) = self
                    .type_info
                    .resolved_identity(span)
                    .and_then(|identity| self.erased_reader_source_error(identity, &info.return_type, span))
                {
                    self.errors.push(error);
                    return ResolvedType::Unknown;
                }
                if self.decorator_callable_span == Some(span) {
                    self.decorator_callable_type_params = info.type_params.clone();
                    self.decorator_callable_result_dependency = info.result_dependency;
                }
                if !info.type_params.is_empty() {
                    // A partial instantiates the function, and reflection can describe its still-open declaration.
                    if !self.is_generic_partial_target_span(span)
                        && self.decorator_callable_span != Some(span)
                        && self.signature_query_receiver != Some(span)
                    {
                        self.errors.push(errors::generic_function_reference(name, span));
                        return ResolvedType::Unknown;
                    }
                    if self.is_generic_partial_target_span(span) {
                        self.generic_partial_target = Some(GenericPartialTarget::of_function(name, info));
                    }
                }
                (
                    IdentKind::Value,
                    ResolvedType::Function(info.params.clone(), Box::new(info.return_type.clone())),
                )
            }
            SymbolKind::FunctionOverloads(_) => {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Cannot use overloaded function '{name}' as a value; call it directly so an overload can be selected"
                    ),
                    span,
                ));
                return ResolvedType::Unknown;
            }
            SymbolKind::Type(_) => {
                return self.check_type_identifier(name, sym_id, span, source_target);
            }
            SymbolKind::Variant(info) => (IdentKind::Variant, ResolvedType::Named(info.enum_name.clone())),
            SymbolKind::Field(info) => (IdentKind::Value, info.ty.clone()),
            SymbolKind::Property(info) => (IdentKind::Value, info.return_type.clone()),
            SymbolKind::Capability(_) => {
                // RFC 104 capabilities name an authority to perform an operation. Nothing in the language holds one as
                // a value, so a bare reference is always a mistake rather than a use this stage should type.
                self.errors.push(CompileError::type_error(
                    format!(
                        "Capability '{name}' names a runtime authority, not a value; grant it or list it under `requires` instead of referencing it directly"
                    ),
                    span,
                ));
                return ResolvedType::Unknown;
            }
            SymbolKind::Trait(_) => {
                if self.is_type_token_value_span(span) {
                    let Some(identity) = self.symbols.identity_of(sym_id).cloned() else {
                        self.errors.push(errors::type_name_used_as_value(name, span));
                        return ResolvedType::Unknown;
                    };
                    return self.finish_identifier_read(
                        span,
                        IdentKind::Value,
                        ResolvedType::TypeToken(Box::new(ResolvedType::Trait(identity.into()))),
                        source_target,
                    );
                }
                if !self.is_type_receiver_span(span) {
                    self.errors.push(errors::type_name_used_as_value(name, span));
                    self.type_info.expressions.ident_kinds.insert(span, IdentKind::Trait);
                    return ResolvedType::Unknown;
                }
                (IdentKind::Trait, ResolvedType::Named(name.to_string()))
            }
            SymbolKind::RustItem(_) => {
                return self.check_rust_identifier(name, sym_id, span, source_target);
            }
            _ => unreachable!("module bindings are classified before ordinary expression symbols"),
        };
        self.finish_identifier_read(span, kind, ty, source_target)
    }

    /// Check a type binding as a receiver or explicit type-token value. Scoped builtin placeholders retain their
    /// type-variable meaning; a bare type name remains a named refusal and records no successful source target.
    fn check_type_identifier(
        &mut self,
        name: &str,
        sym_id: SymbolId,
        span: Span,
        source_target: Option<SourceTargetInfo>,
    ) -> ResolvedType {
        let Some(sym) = self.symbols.get(sym_id) else {
            self.errors.push(errors::unknown_symbol(name, span));
            return ResolvedType::Unknown;
        };
        let SymbolKind::Type(info) = &sym.kind else {
            self.errors.push(errors::unknown_symbol(name, span));
            return ResolvedType::Unknown;
        };
        if !self.is_type_receiver_span(span) {
            if !self.is_type_token_value_span(span) {
                self.errors.push(errors::type_name_used_as_value(name, span));
                self.type_info.expressions.ident_kinds.insert(span, IdentKind::TypeName);
                return ResolvedType::Unknown;
            }
            let ty = if matches!(info, TypeInfo::Builtin) && sym.scope > 0 {
                ResolvedType::TypeVar(name.to_string())
            } else {
                self.expand_type_aliases(resolve_type(&Type::Simple(name.to_string()), &self.symbols))
            };
            return self.finish_identifier_read(
                span,
                IdentKind::Value,
                ResolvedType::TypeToken(Box::new(ty)),
                source_target,
            );
        }
        let ty = if matches!(info, TypeInfo::Builtin) && sym.scope > 0 {
            ResolvedType::TypeVar(name.to_string())
        } else {
            ResolvedType::Named(name.to_string())
        };
        self.finish_identifier_read(span, IdentKind::TypeName, ty, source_target)
    }

    /// Resolve a Rust item through its stable symbol and checked canonical provider, including a facade collected
    /// before native metadata was demanded. Retain constant reads and publish function-value metadata only after
    /// immutable symbol inspection has finished.
    fn check_rust_identifier(
        &mut self,
        name: &str,
        sym_id: SymbolId,
        span: Span,
        source_target: Option<SourceTargetInfo>,
    ) -> ResolvedType {
        let Some(Symbol {
            kind: SymbolKind::RustItem(info),
            ..
        }) = self.symbols.get(sym_id)
        else {
            self.errors.push(errors::unknown_symbol(name, span));
            return ResolvedType::Unknown;
        };
        // A source facade can bind the path before its native declaration has been requested. Read the same
        // canonical provider now, as constant evaluation does; cloning this Arc shares the immutable metadata.
        let metadata = info
            .metadata
            .clone()
            .or_else(|| self.rust_item_metadata_for_path(&info.path));
        let mut native_function_value = None;
        if let Some(meta) = &metadata
            && meta.visibility == incan_lang::interop::RustVisibility::Restricted
        {
            self.errors
                .push(errors::rust_item_not_public(name, meta.canonical_path.as_str(), span));
            self.type_info
                .expressions
                .ident_kinds
                .insert(span, IdentKind::RustImport);
            return ResolvedType::Unknown;
        }
        let kind = match &metadata {
            Some(meta) if matches!(meta.kind, incan_lang::interop::RustItemKind::Constant { .. }) => {
                IdentKind::RustValue
            }
            _ => IdentKind::RustImport,
        };
        let ty = match &metadata {
            Some(meta) => match &meta.kind {
                incan_lang::interop::RustItemKind::Function(sig) => {
                    native_function_value = Some((info.path.clone(), sig.clone()));
                    self.resolved_function_type_from_rust_sig_for_owner_path(sig, false, info.path.as_str())
                }
                incan_lang::interop::RustItemKind::Constant { type_display } => {
                    let (path, display) = (info.path.clone(), type_display.clone());
                    self.checked_rust_constant(span, path.clone(), &display, &path)
                }
                incan_lang::interop::RustItemKind::Unsupported { description } => {
                    self.errors.push(errors::rust_item_shape_not_supported(
                        info.path.as_str(),
                        description.as_str(),
                        span,
                    ));
                    ResolvedType::Unknown
                }
                _ => ResolvedType::RustPath(info.path.clone()),
            },
            None => ResolvedType::RustPath(info.path.clone()),
        };
        let ty = native_function_value
            .and_then(|(path, signature)| self.retain_rust_function_value(&path, &signature, span))
            .unwrap_or(ty);
        self.finish_identifier_read(span, kind, ty, source_target)
    }

    /// Retain one Rust constant read and return its source type. A `&'static str` constant reads as Incan text, while
    /// Body IR keeps its native borrow and converts it where the text is used, as it does a native `&str` result.
    pub(in crate::typechecker) fn checked_rust_constant(
        &mut self,
        span: Span,
        path: String,
        type_display: &str,
        owner: &str,
    ) -> ResolvedType {
        self.type_info.rust.checked_constants.insert(span, path);
        let native = self.native_rust_signature_type(type_display, owner);
        if !matches!(&native, ResolvedType::Ref(inner) if **inner == ResolvedType::RustPath("str".into())) {
            return native;
        }
        self.type_info.expressions.body_ir_expr_types.insert(span, native);
        ResolvedType::Str
    }

    /// Publish a successful identifier read's classification before its source target, returning the already
    /// resolved type unchanged. Refused reads retain responsibility for their own narrower metadata.
    fn finish_identifier_read(
        &mut self,
        span: Span,
        kind: IdentKind,
        ty: ResolvedType,
        source_target: Option<SourceTargetInfo>,
    ) -> ResolvedType {
        self.type_info.expressions.ident_kinds.insert(span, kind);
        if let Some(target) = source_target {
            self.record_source_target(span, target.module_path, target.name, target.kind);
        }
        ty
    }

    /// Resolve a literal value to its type.
    pub(in crate::typechecker::check_expr) fn check_literal(&mut self, lit: &Literal, span: Span) -> ResolvedType {
        match lit {
            Literal::Int(value) => match value.suffix {
                Some(_) => self.check_suffixed_int_literal(value, false, span),
                None => ResolvedType::Int,
            },
            Literal::Float(value) => match value.suffix {
                Some(_) => self.check_suffixed_float_literal(value, span),
                None => ResolvedType::Float,
            },
            Literal::Decimal(value) => {
                self.errors.push(
                    CompileError::type_error(
                        format!("Decimal literal {} requires a decimal destination", value.repr),
                        span,
                    )
                    .with_hint("Declare a destination such as `value: decimal[10, 2] = 19.99d`"),
                );
                ResolvedType::Unknown
            }
            Literal::String(_) => ResolvedType::Str,
            Literal::Bytes(_) => ResolvedType::Bytes,
            Literal::Bool(_) => ResolvedType::Bool,
            Literal::None => ResolvedType::Generic(
                collections::as_str(CollectionTypeId::Option).to_string(),
                vec![ResolvedType::Unknown],
            ),
        }
    }

    /// Resolve the `self` expression inside a method body.
    pub(in crate::typechecker::check_expr) fn check_self(&mut self, span: Span) -> ResolvedType {
        if let Some(symbol_id) = self.symbols.lookup("self") {
            let identity = self
                .symbols
                .identity_of(symbol_id)
                .filter(|identity| {
                    identity.kind == SemanticSourceTargetKind::Receiver && identity.declaration_name == "self"
                })
                .cloned();
            let ty = self.symbols.get(symbol_id).and_then(|symbol| match &symbol.kind {
                SymbolKind::Variable(info) if identity.is_some() => Some(info.ty.clone()),
                _ => None,
            });
            if let Some(identity) = identity {
                self.type_info.record_resolved_identity(span, identity);
            }
            if let Some(ty) = ty {
                return ty;
            }
        }
        self.errors.push(errors::unknown_symbol("self", span));
        ResolvedType::Unknown
    }
}
