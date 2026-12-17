//! Checked type resolution and source type-annotation name validation.

use super::{
    AnnotationOwner, CallableParam, CollectionTypeId, CompileError, PUBLIC_LIBRARY_NAMESPACE, Param, ResolvedType,
    RustImportBindingKind, Span, Spanned, SymbolKind, Type, TypeChecker, TypeParam, c_abi, errors, numerics,
    resolve_type, resolve_type_with_rust_arg_renderer, runtime_errors, written_tuple_elements,
};
use incan_lang::lang::callables;
use incan_lang::lang::stdlib::signature::Operation;

impl TypeChecker {
    /// Resolve a type annotation and emit diagnostics for reserved or invalid type spellings.
    pub(super) fn resolve_type_checked(&mut self, ty: &Spanned<Type>) -> ResolvedType {
        self.resolve_type_checked_for_input(ty, false)
    }

    /// Resolve one stored field, enum payload or newtype underlying type while admitting its ownership wrappers.
    /// The enclosing nominal declaration becomes a view type; the callable that produces a value still has to prove
    /// the single source dependency through its `from` clause.
    pub(super) fn resolve_stored_type_checked(&mut self, ty: &Spanned<Type>) -> ResolvedType {
        self.resolve_type_checked_deferring(ty, |_| true, true)
    }

    /// A supported source-function parameter or local declaration may defer its outer ownership diagnostic until its
    /// body is checked. Every other annotation role, nested mode, malformed wrapper and returned dependency stays
    /// refused.
    pub(super) fn resolve_type_checked_for_input(&mut self, ty: &Spanned<Type>, defer_input: bool) -> ResolvedType {
        self.resolve_type_checked_deferring(
            ty,
            |mode| defer_input && mode != incan_lang::lang::types::ownership::OwnershipMode::Reference,
            false,
        )
    }

    /// RFC 164: `Borrowed[T]` and `&T` are one type, and so are `BorrowedMut[T]` and `&mut T`. A top-level borrow on a
    /// parameter or a local binding takes one spelling, whichever was written, so both resolve, check and lower as one
    /// type. It is the native spelling, with no contract mode and no whole-body proof, unless `explicit`: a callable
    /// whose signature already needs the proof keeps every top-level borrow parameter as its explicit contract mode
    /// ([`Self::signature_keeps_explicit_borrows`]). The annotation keeps its span; only the canonical prelude modes
    /// are respelled, never a same-named user type.
    pub(super) fn canonical_borrow_annotation(
        &self,
        annotation: &Spanned<Type>,
        explicit: bool,
    ) -> Option<Spanned<Type>> {
        let root = self.canonical_borrow_root(annotation, explicit);
        self.native_nested_borrows(root.as_ref().unwrap_or(annotation), true)
            .or(root)
    }

    /// The top-level spelling of [`Self::canonical_borrow_annotation`].
    pub(super) fn canonical_borrow_root(&self, annotation: &Spanned<Type>, explicit: bool) -> Option<Spanned<Type>> {
        use incan_lang::lang::types::ownership::OwnershipMode;
        let node = match (&annotation.node, explicit) {
            (Type::Generic(name, arguments), false) => {
                let [argument] = arguments.as_slice() else {
                    return None;
                };
                match self.explicit_ownership_mode(name)? {
                    OwnershipMode::Borrowed => Type::Ref(Box::new(argument.clone())),
                    OwnershipMode::BorrowedMut => Type::RefMut(Box::new(argument.clone())),
                    OwnershipMode::Owned | OwnershipMode::Reference => return None,
                }
            }
            (Type::Ref(inner), true) => self.explicit_borrow_spelling(OwnershipMode::Borrowed, inner)?,
            (Type::RefMut(inner), true) => self.explicit_borrow_spelling(OwnershipMode::BorrowedMut, inner)?,
            _ => return None,
        };
        Some(Spanned::new(node, annotation.span))
    }

    /// RFC 164: a borrow mode nested where no contract applies is the native reference, as `&T` is there. Rust
    /// type arguments and ordinary nested callable types allow native references in every annotation role. A
    /// supported callable input, top-level mode, returned view or stored view retains its input or view contract.
    /// `None` when nothing changes.
    pub(super) fn native_nested_borrows(&self, annotation: &Spanned<Type>, everywhere: bool) -> Option<Spanned<Type>> {
        self.respell_nested_borrows(annotation, false, everywhere)
    }

    /// One node of [`Self::native_nested_borrows`]; `native` says a borrow mode at this node is the native reference.
    fn respell_nested_borrows(
        &self,
        annotation: &Spanned<Type>,
        native: bool,
        everywhere: bool,
    ) -> Option<Spanned<Type>> {
        use incan_lang::lang::types::ownership::OwnershipMode;
        let children = |native: bool, items: &[Spanned<Type>]| -> Option<Vec<Spanned<Type>>> {
            let respelled: Vec<Option<Spanned<Type>>> = items
                .iter()
                .map(|item| self.respell_nested_borrows(item, native, everywhere))
                .collect();
            respelled.iter().any(Option::is_some).then(|| {
                respelled
                    .into_iter()
                    .zip(items)
                    .map(|(respelled, item)| respelled.unwrap_or_else(|| item.clone()))
                    .collect()
            })
        };
        let inner = |native: bool, item: &Spanned<Type>| self.respell_nested_borrows(item, native, everywhere);
        let node = match &annotation.node {
            Type::Generic(name, arguments) => {
                let mode = self.explicit_ownership_mode(name).filter(|_| arguments.len() == 1);
                match (mode, arguments.as_slice()) {
                    (Some(OwnershipMode::Borrowed), [argument]) if native => {
                        Type::Ref(Box::new(inner(true, argument).unwrap_or_else(|| argument.clone())))
                    }
                    (Some(OwnershipMode::BorrowedMut), [argument]) if native => {
                        Type::RefMut(Box::new(inner(true, argument).unwrap_or_else(|| argument.clone())))
                    }
                    _ => Type::Generic(
                        name.clone(),
                        children(native || everywhere || self.names_rust_type(name), arguments)?,
                    ),
                }
            }
            Type::DottedGeneric(segments, arguments) => {
                Type::DottedGeneric(segments.clone(), children(native || everywhere, arguments)?)
            }
            Type::Tuple(items) => Type::Tuple(children(native || everywhere, items)?),
            Type::Function(parameters, result) => {
                let respelled: Vec<_> = parameters
                    .iter()
                    .map(|parameter| {
                        let callable_input = matches!(&parameter.node, Type::Generic(name, args)
                            if args.len() == 1 && self.explicit_ownership_mode(name) == Some(OwnershipMode::Borrowed));
                        self.respell_nested_borrows(parameter, !callable_input, everywhere)
                    })
                    .collect();
                let respelled_parameters = respelled.iter().any(Option::is_some).then(|| {
                    respelled
                        .into_iter()
                        .zip(parameters)
                        .map(|(new, old)| new.unwrap_or_else(|| old.clone()))
                        .collect()
                });
                let respelled_result = inner(true, result);
                if respelled_parameters.is_none() && respelled_result.is_none() {
                    return None;
                }
                Type::Function(
                    respelled_parameters.unwrap_or_else(|| parameters.clone()),
                    Box::new(respelled_result.unwrap_or_else(|| result.as_ref().clone())),
                )
            }
            Type::SignatureParameter(parameter) => Type::SignatureParameter(Box::new(crate::ast::SignatureParameter {
                name: parameter.name.clone(),
                ty: inner(native, &parameter.ty)?,
                kind: parameter.kind,
                is_mut: parameter.is_mut,
                omittable: parameter.omittable,
            })),
            Type::Ref(item) => Type::Ref(Box::new(inner(native || everywhere, item)?)),
            Type::RefMut(item) => Type::RefMut(Box::new(inner(native || everywhere, item)?)),
            Type::MutParam(item) => Type::MutParam(Box::new(inner(native || everywhere, item)?)),
            Type::AsyncFunction(item) => Type::AsyncFunction(Box::new(inner(native, item)?)),
            _ => return None,
        };
        Some(Spanned::new(node, annotation.span))
    }

    /// Whether `name` binds an imported Rust item, whose type arguments are Rust types.
    fn names_rust_type(&self, name: &str) -> bool {
        self.lookup_symbol(name)
            .is_some_and(|symbol| matches!(symbol.kind, SymbolKind::RustItem(_)))
    }

    /// The explicit spelling of one borrow mode around `inner`, when the prelude mode is not shadowed.
    fn explicit_borrow_spelling(
        &self,
        mode: incan_lang::lang::types::ownership::OwnershipMode,
        inner: &Spanned<Type>,
    ) -> Option<Type> {
        let name = mode.as_str();
        (self.explicit_ownership_mode(name) == Some(mode)).then(|| Type::Generic(name.to_owned(), vec![inner.clone()]))
    }

    /// Whether a callable's signature already needs the whole-body proof, so its top-level borrow parameters keep their
    /// explicit contract mode: it names a `from` source, takes an `Owned[T]` input, or its result carries an explicit
    /// mode. A signature of plain borrows needs no proof (RFC 164: the whole-body proof belongs to inferred passing
    /// modes, owned inputs and returned views, not to an explicit borrow).
    pub(super) fn signature_keeps_explicit_borrows(
        &self,
        parameters: &[Spanned<Param>],
        result: &Spanned<Type>,
        source: Option<&Spanned<crate::ast::ResultSource>>,
    ) -> bool {
        let native_result = self.native_nested_borrows(result, false);
        source.is_some()
            || self.has_owned_or_reference_parameter(parameters)
            || self.annotation_mentions_ownership_mode(&native_result.as_ref().unwrap_or(result).node)
    }

    /// Whether a top-level parameter takes an `Owned[T]` or `Reference[T]` input.
    pub(super) fn has_owned_or_reference_parameter(&self, parameters: &[Spanned<Param>]) -> bool {
        use incan_lang::lang::types::ownership::OwnershipMode;
        parameters.iter().any(|parameter| {
            matches!(&parameter.node.ty.node, Type::Generic(name, arguments)
                if arguments.len() == 1
                    && matches!(self.explicit_ownership_mode(name), Some(OwnershipMode::Owned | OwnershipMode::Reference)))
        })
    }

    /// Whether an annotation names a canonical ownership mode at any depth.
    fn annotation_mentions_ownership_mode(&self, annotation: &Type) -> bool {
        match annotation {
            Type::Simple(name) => self.explicit_ownership_mode(name).is_some(),
            Type::Generic(name, arguments) => {
                self.explicit_ownership_mode(name).is_some()
                    || arguments
                        .iter()
                        .any(|argument| self.annotation_mentions_ownership_mode(&argument.node))
            }
            Type::DottedGeneric(_, arguments) | Type::Tuple(arguments) => arguments
                .iter()
                .any(|argument| self.annotation_mentions_ownership_mode(&argument.node)),
            Type::Function(parameters, result) => {
                parameters
                    .iter()
                    .any(|parameter| self.annotation_mentions_ownership_mode(&parameter.node))
                    || self.annotation_mentions_ownership_mode(&result.node)
            }
            Type::SignatureParameter(parameter) => self.annotation_mentions_ownership_mode(&parameter.ty.node),
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) | Type::AsyncFunction(inner) => {
                self.annotation_mentions_ownership_mode(&inner.node)
            }
            _ => false,
        }
    }

    /// The type a resolved top-level borrow takes when its annotation reached it through an alias (`type Input =
    /// Borrowed[int]`): the native reference, as the written spelling takes, unless `explicit`.
    pub(super) fn canonical_borrow_type(&self, ty: ResolvedType, explicit: bool) -> ResolvedType {
        use incan_lang::lang::types::ownership::OwnershipMode;
        if explicit {
            return ty;
        }
        match ty {
            ResolvedType::Generic(name, mut arguments) if arguments.len() == 1 => {
                match self.explicit_ownership_mode(&name) {
                    Some(OwnershipMode::Borrowed) => ResolvedType::Ref(Box::new(arguments.remove(0))),
                    Some(OwnershipMode::BorrowedMut) => ResolvedType::RefMut(Box::new(arguments.remove(0))),
                    _ => ResolvedType::Generic(name, arguments),
                }
            }
            other => other,
        }
    }

    /// The annotation one callable parameter resolves through; see [`Self::canonical_borrow_annotation`].
    pub(super) fn parameter_annotation<'a>(
        &self,
        parameter: &'a Spanned<Param>,
        explicit: bool,
    ) -> std::borrow::Cow<'a, Spanned<Type>> {
        match self.canonical_borrow_annotation(&parameter.node.ty, explicit) {
            Some(annotation) => std::borrow::Cow::Owned(annotation),
            None => std::borrow::Cow::Borrowed(&parameter.node.ty),
        }
    }

    /// Resolve an annotation whose outer ownership mode, when `defer` selects it, is checked by its declaration's
    /// contract instead of being refused here. With `carried`, the mode of one `Result` or `Option` payload, or of one
    /// tuple element, is deferred the same way, for a view carried in the result. Other nested modes are always
    /// refused. In the checking pass, collection key requirements are validated at their written type spans.
    pub(super) fn resolve_type_checked_deferring(
        &mut self,
        ty: &Spanned<Type>,
        defer: impl Fn(incan_lang::lang::types::ownership::OwnershipMode) -> bool,
        carried: bool,
    ) -> ResolvedType {
        self.resolve_annotation(ty, defer, carried, false)
    }

    /// Resolve a checked trait argument whose owner determines whether it describes a signature or a value.
    pub(super) fn resolve_trait_argument(&mut self, ty: &Spanned<Type>, signature_component: bool) -> ResolvedType {
        self.resolve_annotation(ty, |_| false, false, signature_component)
    }

    /// Alias targets may name a signature component without giving it a value representation.
    pub(super) fn resolve_alias_annotation(&mut self, ty: &Spanned<Type>) -> ResolvedType {
        let signature = self.is_projected_signature_annotation(&ty.node);
        self.resolve_annotation(ty, |_| false, false, signature)
    }

    /// Resolve the written type, checking a signature component's parameters and result as value annotations.
    fn resolve_annotation(
        &mut self,
        ty: &Spanned<Type>,
        defer: impl Fn(incan_lang::lang::types::ownership::OwnershipMode) -> bool,
        carried: bool,
        signature_component: bool,
    ) -> ResolvedType {
        let written = ty;
        self.refuse_rust_borrow_spellings(ty);
        let respelled = self.native_nested_borrows(ty, false);
        let ty = respelled.as_ref().unwrap_or(ty);
        self.resolve_qualified_type_annotations(ty);
        if self.validate_source_type_names {
            if let Type::Generic(name, arguments) = &ty.node
                && arguments.len() == 1
                && self.explicit_ownership_mode(name).is_some_and(&defer)
            {
                self.refuse_unimplemented_ownership_annotation(&arguments[0]);
            } else if carried
                && let Some(arguments) = carried_view_components(&ty.node)
                && let Some(index) = arguments.iter().position(|argument| {
                    matches!(&argument.node, Type::Generic(name, payload)
                        if payload.len() == 1 && self.explicit_ownership_mode(name).is_some_and(&defer))
                })
            {
                for (position, argument) in arguments.iter().enumerate() {
                    match &argument.node {
                        Type::Generic(_, payload) if position == index => {
                            self.refuse_unimplemented_ownership_annotation(&payload[0]);
                        }
                        _ => self.refuse_unimplemented_ownership_annotation(argument),
                    }
                }
            } else if carried {
                let mut deferred = false;
                self.refuse_result_ownership_except(ty, &defer, &mut deferred);
            } else {
                self.refuse_unimplemented_ownership_annotation(ty);
            }
            self.validate_source_type_annotation(&written.node, written.span, signature_component);
            self.record_type_reference_identities(ty);
        }
        self.validate_stdlib_type_usage(ty);
        self.refuse_marked_copied_scalars(ty);
        if let Type::Simple(name) = &ty.node
            && Self::reserved_numeric_type_name(name)
        {
            self.errors.push(CompileError::type_error(
                format!(
                    "`{name}` is reserved for numeric types; use `decimal[p, s]`/`numeric[p, s]` for decimals or an exact-width integer type"
                ),
                ty.span,
            ));
            return ResolvedType::Unknown;
        }
        if let Some(decimal_ty) = self.resolve_decimal_type_checked(ty) {
            return decimal_ty;
        }
        if self.report_bare_builtin_collection_annotations(ty) {
            return ResolvedType::Unknown;
        }
        if let Type::Simple(name) = &ty.node
            && let Some(sym) = self.lookup_symbol(name.as_str())
            && let SymbolKind::RustItem(info) = &sym.kind
            && info.binding == RustImportBindingKind::CrateRoot
        {
            self.errors
                .push(errors::rust_crate_root_used_as_type(name.as_str(), &info.path, ty.span));
            return ResolvedType::Unknown;
        }
        let resolved = self.resolve_unexpanded_annotation(&ty.node);
        if self.validate_source_type_names {
            self.refuse_written_type_bounds(ty, &resolved);
        }
        let resolved = self.expand_type_aliases(resolved);
        self.retain_closed_argument_model(&resolved, ty.span);
        // Only the checking pass sees every declaration's derives; collection may resolve a name declared further on.
        if self.validate_source_type_names {
            self.refuse_unhashable_collection_keys(ty, Some(&resolved));
        }
        resolved
    }

    /// Resolve an annotation against the declaring checker's established bindings and module-member proofs.
    ///
    /// Checking prepares the proofs and validates the annotation before calling this resolver. An API projection
    /// that has no retained composite type can use the same proofs without reopening source or checking again.
    pub(crate) fn resolve_known_annotation(&self, annotation: &Type) -> ResolvedType {
        self.expand_type_aliases(self.resolve_unexpanded_annotation(annotation))
    }

    /// Resolve annotation names and canonical carriers while each written alias still has its own argument list.
    pub(super) fn resolve_unexpanded_annotation(&self, annotation: &Type) -> ResolvedType {
        let resolved = resolve_type_with_rust_arg_renderer(
            annotation,
            &self.symbols,
            &|arg| self.render_provider_aware_rust_arg(arg),
            &|arg| self.qualify_native_source_argument(arg),
            &|segments| self.qualified_type_annotation_resolved_type(segments),
            &|name| self.is_std_callable_annotation(name),
            &|annotation| self.is_callable_alias_annotation(annotation),
        );
        let resolved = self.normalize_union_member_identity(resolved);
        self.retain_qualified_annotation_nominals(annotation, resolved)
    }

    /// Identify a source slot written with the canonical callable trait constructor.
    pub(super) fn is_callable_view_annotation(&self, annotation: &Type) -> bool {
        crate::symbols::is_callable_view_annotation(annotation, &|name| self.is_std_callable_annotation(name))
            || self.is_callable_alias_annotation(annotation)
    }

    /// An alias retains the checked annotation contract when imported or expanded at another value boundary.
    fn is_callable_alias_annotation(&self, annotation: &Type) -> bool {
        let name = match annotation {
            Type::Simple(name) | Type::Generic(name, _) => std::borrow::Cow::Borrowed(name.as_str()),
            Type::Dotted(path) | Type::DottedGeneric(path, _) => std::borrow::Cow::Owned(path.join(".")),
            _ => return false,
        };
        self.type_aliases
            .get(name.as_ref())
            .is_some_and(|alias| alias.target.stored_callable_signature().is_some())
    }

    /// Retain the callable view at a value boundary, including the receiver it permits the body to invoke.
    pub(super) fn callable_value_annotation(&self, ty: ResolvedType, annotation: &Type, mutable: bool) -> ResolvedType {
        if (matches!(ty, ResolvedType::Function(..))
            || matches!(&ty, ResolvedType::Generic(name, _) if name == Operation::Signature.pending_constructor()))
            && self.is_callable_view_annotation(annotation)
        {
            let carrier = if mutable {
                incan_semantics_core::MUTABLE_CALLABLE_STORAGE
            } else {
                incan_semantics_core::OWNED_CALLABLE_STORAGE
            };
            ResolvedType::Generic(carrier.to_owned(), vec![ty])
        } else {
            ty
        }
    }

    /// Authenticate a callable annotation through the same trait declaration as a generic bound.
    fn is_std_callable_annotation(&self, name: &str) -> bool {
        if let Some(identity) = self.symbols.module_type_identity(name) {
            return identity.kind == incan_semantics_core::SemanticSourceTargetKind::Trait
                && identity.declaration_name == callables::NAME
                && self
                    .standard_declaring_module(identity)
                    .is_some_and(|path| callables::module_path_matches(&path));
        }
        if name.contains('.') {
            return self
                .resolve_bound_trait_path(name)
                .is_some_and(|(path, name)| self.is_callable_trait(&path, &name));
        }
        name == callables::NAME
            && self.lookup_symbol(name).is_none()
            && self.is_callable_trait(&["std".to_owned(), "prelude".to_owned()], name)
    }

    /// Defer the first supported result mode at any aggregate depth while refusing every other ownership wrapper.
    /// The checked contract later requires one declared source and validates that complete structural path.
    fn refuse_result_ownership_except(
        &mut self,
        annotation: &Spanned<Type>,
        defer: &impl Fn(incan_lang::lang::types::ownership::OwnershipMode) -> bool,
        deferred: &mut bool,
    ) {
        match &annotation.node {
            Type::Generic(name, arguments) if self.explicit_ownership_mode(name).is_some() => {
                if arguments.len() == 1 && !*deferred && self.explicit_ownership_mode(name).is_some_and(defer) {
                    *deferred = true;
                    self.refuse_unimplemented_ownership_annotation(&arguments[0]);
                } else {
                    self.refuse_unimplemented_ownership_annotation(annotation);
                }
            }
            Type::Generic(_, arguments) | Type::DottedGeneric(_, arguments) | Type::Tuple(arguments) => {
                for argument in arguments {
                    self.refuse_result_ownership_except(argument, defer, deferred);
                }
            }
            Type::Function(..) => self.refuse_unimplemented_ownership_annotation(annotation),
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) => {
                self.refuse_result_ownership_except(inner, defer, deferred);
            }
            _ => self.refuse_unimplemented_ownership_annotation(annotation),
        }
    }

    /// Return the nominal type a module-qualified spelling was proven to name, for the shared type resolver.
    ///
    /// The proof was recorded by [`Self::resolve_qualified_type_annotations`]; an unproven spelling stays `None` so
    /// the resolver yields `Unknown` and the validation walk reports it.
    pub(super) fn qualified_type_annotation_resolved_type(&self, segments: &[String]) -> Option<ResolvedType> {
        if let Some((name, _)) = self.qualified_error_alias(segments) {
            return Some(ResolvedType::Named(name));
        }
        self.type_info
            .qualified_type_reference(&segments.join("."))
            .map(|reference| self.qualified_reference_member_spelling(reference.resolved.clone(), &reference.identity))
    }

    /// Retain the canonical nominal selected at each module-qualified annotation node.
    ///
    /// The shared resolver intentionally returns the type a direct import would bind, but a module-only import has no
    /// lexical type binding that can recover that declaration later. Preserve the checker-proven declaration key at
    /// each dotted node, including nested generic arguments, so same-spelled types stay distinct.
    fn retain_qualified_annotation_nominals(&self, written: &Type, resolved: ResolvedType) -> ResolvedType {
        match (written, resolved) {
            (Type::Dotted(segments), resolved) => self.retain_qualified_nominal(segments, resolved),
            (Type::DottedGeneric(segments, written_args), ResolvedType::Generic(base, resolved_args)) => {
                let args = written_args
                    .iter()
                    .zip(resolved_args)
                    .map(|(written, resolved)| self.retain_qualified_annotation_nominals(&written.node, resolved))
                    .collect();
                self.retain_qualified_nominal(segments, ResolvedType::Generic(base, args))
            }
            (Type::Generic(_, written_args), ResolvedType::Generic(base, resolved_args)) => ResolvedType::Generic(
                base,
                written_args
                    .iter()
                    .zip(resolved_args)
                    .map(|(written, resolved)| self.retain_qualified_annotation_nominals(&written.node, resolved))
                    .collect(),
            ),
            (
                Type::Function(written_params, written_return),
                ResolvedType::Function(resolved_params, resolved_return),
            ) => {
                let params = written_params
                    .iter()
                    .zip(resolved_params)
                    .map(|(written, resolved)| CallableParam {
                        ty: self.retain_qualified_annotation_nominals(&written.node, resolved.ty),
                        ..resolved
                    })
                    .collect();
                let return_type = self.retain_qualified_annotation_nominals(&written_return.node, *resolved_return);
                ResolvedType::Function(params, Box::new(return_type))
            }
            (Type::Tuple(written_items), ResolvedType::Tuple(resolved_items)) => ResolvedType::Tuple(
                written_items
                    .iter()
                    .zip(resolved_items)
                    .map(|(written, resolved)| self.retain_qualified_annotation_nominals(&written.node, resolved))
                    .collect(),
            ),
            (Type::Ref(written), ResolvedType::Ref(resolved)) => ResolvedType::Ref(Box::new(
                self.retain_qualified_annotation_nominals(&written.node, *resolved),
            )),
            (Type::RefMut(written), ResolvedType::RefMut(resolved)) => ResolvedType::RefMut(Box::new(
                self.retain_qualified_annotation_nominals(&written.node, *resolved),
            )),
            (Type::MutParam(written), resolved) => self.retain_qualified_annotation_nominals(&written.node, resolved),
            (_, resolved) => resolved,
        }
    }

    /// Keep a Loaf's proven binding so exports retain its exact artifact and declaration. Source module declarations
    /// use their canonical carrier, which also distinguishes local declarations that share a name.
    fn retain_qualified_nominal(&self, segments: &[String], resolved: ResolvedType) -> ResolvedType {
        let spelling = segments.join(".");
        if self.callable_type_operation(&spelling).is_some()
            && let ResolvedType::Generic(_, args) = resolved
        {
            return ResolvedType::Generic(spelling, args);
        }
        let Some(reference) = self.type_info.qualified_type_reference(&spelling) else {
            return resolved;
        };
        if let ResolvedType::Named(binding) | ResolvedType::Generic(binding, _) = &resolved
            && self
                .public_library_type_identities
                .get(binding)
                .is_some_and(|identity| {
                    identity.canonical.as_ref() == Some(&reference.identity) && identity.selected_provider.is_some()
                })
        {
            return resolved;
        }
        let Some(carrier) = incan_semantics_core::body_ir::nominal_carrier_key(&reference.identity) else {
            return resolved;
        };
        match resolved {
            ResolvedType::Named(_) => ResolvedType::Named(carrier),
            ResolvedType::Generic(_, args) => ResolvedType::Generic(carrier, args),
            resolved => resolved,
        }
    }

    /// Validate source type names and the position of signature components after collection.
    fn validate_source_type_annotation(&mut self, ty: &Type, span: Span, signature_component: bool) {
        if let Some((operation, arguments)) = self.callable_type_application(ty) {
            if operation == Operation::Signature && !signature_component {
                self.errors.push(errors::bare_callable_signature(ty, span));
            }
            for argument in arguments {
                self.validate_source_type_annotation(&argument.node, argument.span, true);
            }
            self.validate_callable_type_operation(operation, arguments, span);
            return;
        }
        match ty {
            Type::Simple(name) => {
                if self.is_std_callable_annotation(name) {
                    self.errors.push(errors::invalid_callable_signature(&[], span));
                } else if let Some(operation) = self.callable_type_operation(name) {
                    self.validate_callable_type_operation(operation, &[], span);
                } else {
                    self.validate_source_type_annotation_name(name, span);
                    if !signature_component && self.is_projected_signature_annotation(ty) {
                        self.errors.push(errors::bare_callable_signature(ty, span));
                    }
                }
            }
            Type::Generic(name, args) => {
                let callable = self.is_std_callable_annotation(name);
                if callable {
                    if !self.valid_callable_signature_argument(args) {
                        self.errors.push(errors::invalid_callable_signature(args, span));
                    }
                } else {
                    self.validate_source_type_annotation_name(name, span);
                }
                for arg in args {
                    self.validate_source_type_annotation(&arg.node, arg.span, callable && args.len() == 1);
                }
            }
            Type::Dotted(segments) => {
                if self.is_std_callable_annotation(&segments.join(".")) {
                    self.errors.push(errors::invalid_callable_signature(&[], span));
                } else if let Some(operation) = self.callable_type_operation(&segments.join(".")) {
                    self.validate_callable_type_operation(operation, &[], span);
                } else {
                    self.validate_source_dotted_type_annotation(segments, span);
                    if !signature_component && self.is_projected_signature_annotation(ty) {
                        self.errors.push(errors::bare_callable_signature(ty, span));
                    }
                }
            }
            Type::DottedGeneric(segments, args) => {
                let callable = self.is_std_callable_annotation(&segments.join("."));
                if callable && !self.valid_callable_signature_argument(args) {
                    self.errors.push(errors::invalid_callable_signature(args, span));
                }
                self.validate_source_dotted_type_annotation(segments, span);
                for arg in args {
                    self.validate_source_type_annotation(&arg.node, arg.span, callable && args.len() == 1);
                }
            }
            Type::ConstrainedPrimitive(name, _) => self.validate_source_type_annotation_name(name, span),
            Type::Function(params, ret) => {
                if !signature_component {
                    self.errors.push(errors::bare_callable_signature(ty, span));
                }
                self.validate_callable_param_order(params.iter().map(|param| match &param.node {
                    Type::SignatureParameter(parameter) => {
                        (parameter.kind, parameter.name.as_str(), parameter.omittable, param.span)
                    }
                    _ => (crate::ast::ParamKind::Normal, "", false, param.span),
                }));
                for param in params {
                    self.validate_source_type_annotation(&param.node, param.span, false);
                }
                self.validate_source_type_annotation(&ret.node, ret.span, false);
            }
            Type::SignatureParameter(parameter) => {
                self.validate_source_type_annotation(&parameter.ty.node, parameter.ty.span, false);
            }
            Type::AsyncFunction(inner) => {
                if signature_component {
                    self.errors.push(CompileError::type_error(
                        "Async callable signatures are unavailable in this compiler".to_owned(),
                        span,
                    ));
                } else {
                    self.errors.push(errors::bare_callable_signature(ty, span));
                }
                self.validate_source_type_annotation(&inner.node, inner.span, true);
            }
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) => {
                self.validate_source_type_annotation(&inner.node, inner.span, false);
            }
            Type::Tuple(items) => {
                for item in items {
                    self.validate_source_type_annotation(&item.node, item.span, false);
                }
            }
            Type::Qualified(segments) => self.validate_source_qualified_type_annotation(segments, span),
            Type::IntLiteral(_) | Type::Unit | Type::SelfType | Type::Infer => {}
        }
    }

    /// An async arrow is syntactically a signature even when its effect cannot yet be checked.
    fn valid_callable_signature_argument(&self, arguments: &[Spanned<Type>]) -> bool {
        matches!(arguments, [signature] if matches!(signature.node, Type::AsyncFunction(_))
            || self.is_projected_signature_annotation(&signature.node)
            || (!self.is_callable_view_annotation(&signature.node)
                && matches!(self.resolve_known_annotation(&signature.node), ResolvedType::Function(..))))
    }

    /// Require an imported Rust root and public metadata for a source-authored qualified type. Compiler-selected
    /// dependencies may have restricted metadata, which must not grant an explicit type annotation.
    pub(super) fn validate_source_qualified_type_annotation(&mut self, segments: &[String], span: Span) {
        let resolved = resolve_type(&Type::Qualified(segments.to_vec()), &self.symbols);
        if let ResolvedType::RustPath(path) = &resolved {
            self.admit_source_rust_type(&segments.join("::"), path, span);
            return;
        }
        if resolved != ResolvedType::Unknown {
            return;
        }
        if let Some(root) = segments.first() {
            self.emit_unknown_source_type_annotation_name(root, span);
        }
    }

    /// Reject a module-qualified type annotation (`mod.Type`) the checker could not resolve to a declaration.
    ///
    /// An unbound root is an unknown symbol like any other. A bound root that is not a module, or a module that
    /// declares no such type, is refused with its own message: the spelling would otherwise resolve to `Unknown`
    /// and reach lowering as a dotted name, which lowering cannot resolve (#1437). A spelling that resolved
    /// has its proof recorded under [`DeclarationArtifacts::qualified_type_references`] and needs nothing here.
    ///
    /// The C interop namespace is the one dotted root that is not a module: `c.i32` or `c.Owned[T]` names a
    /// vocabulary carrier that the checked-binding facet interprets, and `from std.interop import c` binds `c` as
    /// that namespace's marker type. Those spellings are accepted here exactly as they were before qualified module
    /// types resolved, so a safe facade over a binding keeps checking.
    pub(super) fn validate_source_dotted_type_annotation(&mut self, segments: &[String], span: Span) {
        let Some(root) = segments.first() else {
            return;
        };
        if self.symbols.lookup(root).is_none() {
            self.emit_unknown_source_type_annotation_name(root, span);
            return;
        }
        let spelling = segments.join(".");
        if self.type_info.qualified_type_reference(&spelling).is_some()
            || self.qualified_error_alias(segments).is_some()
        {
            return;
        }
        if self
            .import_binding_path(root)
            .is_some_and(|path| c_abi::is_interop_namespace_path(path.iter().map(String::as_str)))
        {
            return;
        }
        let key = (spelling.clone(), span);
        if !self.unknown_source_type_names_emitted.insert(key) {
            return;
        }
        match self.resolve_qualified_name(segments) {
            Err(failure) => self.report_namespace_resolution_failure(failure, span),
            Ok(_) => self.errors.push(CompileError::type_error(
                format!("`{spelling}` does not name a type or trait"),
                span,
            )),
        }
    }

    /// Render a checked module path the way an import statement spells it, for a diagnostic.
    ///
    /// The path is the binding's resolved one rather than the alias the author wrote, so the message names the
    /// module that was actually searched (`beta`, not `m`) and its hint is a spelling that imports from it. A
    /// public library carries its `pub::` marker and dots below the library name, as the import reference documents.
    pub(super) fn module_import_spelling(module_path: &[String]) -> String {
        match module_path {
            [root, library, rest @ ..] if root == PUBLIC_LIBRARY_NAMESPACE => {
                let mut spelling = format!("{root}::{library}");
                if !rest.is_empty() {
                    spelling.push('.');
                    spelling.push_str(&rest.join("."));
                }
                spelling
            }
            _ => module_path.join("."),
        }
    }

    /// Emit one diagnostic when a simple source annotation name has no declaration in the active scope.
    pub(super) fn validate_source_type_annotation_name(&mut self, name: &str, span: Span) {
        if name == "_"
            || name == "Type"
            || Self::reserved_numeric_type_name(name)
            || runtime_errors::from_str(name).is_some()
        {
            return;
        }
        if !matches!(
            resolve_type(&Type::Simple(name.to_string()), &self.symbols),
            ResolvedType::TypeVar(_)
        ) {
            return;
        }
        self.emit_unknown_source_type_annotation_name(name, span);
    }

    /// Emit at most one unknown-symbol diagnostic for one source annotation occurrence.
    ///
    /// Inside a callable the diagnostic suggests declaring the name as a type parameter of that callable; elsewhere
    /// it keeps the import-or-define remedy.
    pub(super) fn emit_unknown_source_type_annotation_name(&mut self, name: &str, span: Span) {
        let key = (name.to_string(), span);
        if !self.unknown_source_type_names_emitted.insert(key) {
            return;
        }
        let error = match &self.annotation_owner {
            Some(owner) => {
                errors::unknown_type_parameter_candidate(name, &owner.name, &owner.declared_type_params, span)
            }
            None => errors::unknown_symbol(name, span),
        };
        self.errors.push(error);
    }

    /// Make `owner` the callable whose annotations are being checked, returning the previous owner to restore.
    pub(super) fn enter_annotation_owner(&mut self, name: &str, type_params: &[TypeParam]) -> Option<AnnotationOwner> {
        self.annotation_owner.replace(AnnotationOwner {
            name: name.to_string(),
            declared_type_params: type_params.iter().map(|param| param.name.clone()).collect(),
        })
    }

    /// Return whether a simple type name is reserved for a parameterized numeric family.
    pub(super) fn reserved_numeric_type_name(name: &str) -> bool {
        numerics::decimal_constructor_from_str(name).is_some()
    }

    /// Resolve and validate a parameterized decimal type annotation.
    pub(super) fn resolve_decimal_type_checked(&mut self, ty: &Spanned<Type>) -> Option<ResolvedType> {
        let Type::Generic(name, args) = &ty.node else {
            return None;
        };
        numerics::decimal_constructor_from_str(name.as_str())?;
        if args.len() != 2 {
            self.errors.push(CompileError::type_error(
                format!("{name}[...] expects exactly 2 integer parameters: precision and scale"),
                ty.span,
            ));
            return Some(ResolvedType::Unknown);
        }
        let Some(precision) = decimal_type_int_arg(&args[0]) else {
            self.errors.push(CompileError::type_error(
                "Decimal precision must be an integer literal".to_string(),
                args[0].span,
            ));
            return Some(ResolvedType::Unknown);
        };
        let Some(scale) = decimal_type_int_arg(&args[1]) else {
            self.errors.push(CompileError::type_error(
                "Decimal scale must be an integer literal".to_string(),
                args[1].span,
            ));
            return Some(ResolvedType::Unknown);
        };
        if !(1..=38).contains(&precision) {
            self.errors.push(CompileError::type_error(
                format!("Decimal precision must be between 1 and 38, found {precision}"),
                args[0].span,
            ));
            return Some(ResolvedType::Unknown);
        }
        if scale < 0 || scale > precision {
            self.errors.push(CompileError::type_error(
                format!("Decimal scale must be between 0 and precision {precision}, found {scale}"),
                args[1].span,
            ));
            return Some(ResolvedType::Unknown);
        }
        // Every registered decimal constructor is one type identity. In particular, RFC 009 defines
        // `decimal128[p, s]` as an alias rather than a distinct nominal type.
        let canonical = numerics::decimal_constructor_info_for(
            incan_lang::lang::types::numerics::DecimalTypeConstructorId::Decimal,
        )
        .canonical;
        Some(ResolvedType::Generic(
            canonical.to_string(),
            vec![
                ResolvedType::TypeVar(precision.to_string()),
                ResolvedType::TypeVar(scale.to_string()),
            ],
        ))
    }
}

/// The components of a result annotation that can carry a returned view: a `Result` or `Option` annotation's
/// payloads, or a tuple annotation's elements.
pub(super) fn carried_view_components(ty: &Type) -> Option<&[Spanned<Type>]> {
    match ty {
        Type::Generic(carrier, arguments)
            if matches!(
                incan_lang::lang::types::collections::from_str(carrier),
                Some(CollectionTypeId::Result | CollectionTypeId::Option)
            ) =>
        {
            Some(arguments)
        }
        _ => written_tuple_elements(ty),
    }
}

/// Extract a decimal precision or scale argument from a type-position integer literal.
pub(super) fn decimal_type_int_arg(arg: &Spanned<Type>) -> Option<i64> {
    match &arg.node {
        Type::IntLiteral(value) => Some(value.value),
        _ => None,
    }
}
