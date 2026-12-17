//! Field access on nominal, imported-module and Rust receivers, including properties.

use super::{
    CallableParam, CanonicalSymbolId, CompileError, EnumInfo, Expr, GenericPartialTarget, IdentKind, ResolvedType,
    RustItemInfo, RustItemKind, RustPathMethodCall, SemanticSourceTargetKind, Span, Spanned, SymbolKind, TypeBoundInfo,
    TypeChecker, TypeInfo, VariantInfo, Visibility, canonical_public_library_type_name, conventions, errors,
    substitute_resolved_type, surface_types, type_param_subst_map,
};
use crate::ast::ImportPath;
use crate::typechecker::ResolvedNamespaceMemberKind;
use incan_semantics_core::SymbolOrigin;

/// A checked member belongs to the declaration that encloses it in its own source module.
fn encloses_member(owner: &CanonicalSymbolId, member: &CanonicalSymbolId) -> bool {
    owner.origin == member.origin
        && owner.declaration_span.start <= member.declaration_span.start
        && member.declaration_span.end <= owner.declaration_span.end
}

impl TypeChecker {
    /// A projected field is visible after the source signature has supplied its concrete checked slots.
    fn check_argument_model_field(
        &mut self,
        model: &ResolvedType,
        callable: &ResolvedType,
        field: &str,
        span: Span,
    ) -> ResolvedType {
        if let Some(layout) = self.type_info.declarations.argument_model_layouts.get(model)
            && let Some(slot) = layout.fields.iter().position(|name| name == field)
            && let Some(signature) = self.projected_callable_signature(callable)
            && let ResolvedType::Function(parameters, _) = signature.as_ref()
            && let Some(parameter) = parameters.get(slot)
            && let Some(identity) = layout.field_identities.get(slot)
        {
            let ty = Self::argument_model_field_type(parameter);
            self.type_info
                .record_resolved_member_identity(span, identity.clone(), layout.canonical.clone());
            return ty;
        }
        self.errors
            .push(errors::missing_field(&self.diagnostic_type(model), field, span));
        ResolvedType::Unknown
    }

    /// Resolve a declared field on a nominal user-defined type, applying generic substitutions when available.
    ///
    /// This keeps field access on `Named(Type)` and `Generic(Type[...])` owners on the same path instead of letting
    /// generic owners fall through to "missing field" diagnostics despite having declared fields. The selected field's
    /// declaring scope supplies Body IR nominal owners before its source spellings leave this boundary.
    pub(in crate::typechecker) fn resolve_nominal_field_type(
        &mut self,
        type_name: &str,
        type_args: Option<&[ResolvedType]>,
        field: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        if let Some(surface_ty) = self.resolve_surface_type_field_type(type_name, field, span) {
            return Some(surface_ty);
        }
        let type_info = self.lookup_semantic_type_info(type_name)?;

        let field_info = match type_info {
            TypeInfo::Model(model) => {
                // `.0`, `.1`, ... is tuple-index syntax in the language surface.
                // RFC 021: Non-identifier aliases like `alias="1"` are valid as wire names, but are not usable via
                // member access / named-arg / pattern syntax.
                //
                // Therefore numeric field spellings do NOT participate in alias lookup on models.
                if field.parse::<usize>().is_ok() {
                    self.errors.push(errors::missing_field(
                        self.diagnostic_nominal_name(type_name),
                        field,
                        span,
                    ));
                    return Some(ResolvedType::Unknown);
                }
                let (_, info) = self.resolve_field_info(&model.fields, field, true, false)?;
                let info = info.clone();
                let subst = type_param_subst_map(&model.type_params, type_args.unwrap_or_default());
                if let Some(identity) = info.identity.clone() {
                    self.record_nominal_member_identity(type_name, span, identity);
                }
                if self.private_field_is_inaccessible(type_name, &info) {
                    self.errors
                        .push(self.private_field_error(type_name, &info, field, span));
                    return Some(ResolvedType::Unknown);
                }
                self.retain_declared_nominal_field(span, &info.ty, &subst, info.identity.as_ref());
                let resolved = substitute_resolved_type(&info.ty, &subst);
                self.explicit_ownership_value_type(&resolved).unwrap_or(resolved)
            }
            TypeInfo::Class(class) => {
                // RFC 021: No alias-aware resolution for classes (models only)
                let (_, info) = self.resolve_field_info(&class.fields, field, false, true)?;
                let info = info.clone();
                let subst = type_param_subst_map(&class.type_params, type_args.unwrap_or_default());
                if let Some(identity) = info.identity.clone() {
                    self.record_nominal_member_identity(type_name, span, identity);
                }
                if self.private_field_is_inaccessible(type_name, &info) {
                    self.errors
                        .push(self.private_field_error(type_name, &info, field, span));
                    return Some(ResolvedType::Unknown);
                }
                self.retain_declared_nominal_field(span, &info.ty, &subst, info.identity.as_ref());
                let resolved = substitute_resolved_type(&info.ty, &subst);
                self.explicit_ownership_value_type(&resolved).unwrap_or(resolved)
            }
            TypeInfo::Enum(enum_info) => {
                let resolved = self.resolve_nominal_enum_field_type(type_name, type_args, field, enum_info)?;
                let identity = enum_info.variant_identities.get(field).cloned();
                if let Some(identity) = identity {
                    self.record_nominal_member_identity(type_name, span, identity);
                }
                return Some(resolved);
            }
            TypeInfo::Newtype(nt) if nt.is_rusttype => {
                if let ResolvedType::RustPath(path) = &nt.underlying {
                    let path = path.clone();
                    if let Some(sig) = self.rust_associated_function_signature(&path, field) {
                        return Some(self.resolved_function_type_from_rust_sig_for_path(&sig, false, &path));
                    }
                    return self.rust_path_field_type(&path, field, span);
                }
                return None;
            }
            TypeInfo::Newtype(nt) if field == conventions::NEWTYPE_TUPLE_FIELD => {
                let arguments = type_args.unwrap_or_default();
                let bindings = type_param_subst_map(&nt.type_params, arguments);
                let underlying = substitute_resolved_type(&nt.underlying, &bindings);
                // The wrapped slot belongs to the newtype's declaration, including one a library returned without
                // the consumer importing it. A checked carrier key retains that same owner even though it is not a
                // source symbol-table binding.
                let owner = self
                    .symbols
                    .lookup(type_name)
                    .and_then(|symbol| self.symbols.identity_of(symbol))
                    .or_else(|| self.public_library_type_identities.get(type_name)?.canonical.as_ref())
                    .cloned()
                    .or_else(|| self.checked_nominal_type_identities().get(type_name).cloned());
                if let Some(owner) = owner {
                    self.retain_declared_nominal_field(span, &nt.underlying.clone(), &bindings, Some(&owner));
                    self.type_info.record_resolved_identity(span, owner);
                }
                return Some(self.explicit_ownership_value_type(&underlying).unwrap_or(underlying));
            }
            _ => return None,
        };

        Some(field_info)
    }

    /// Retain both the selected member and its declaring nominal at this exact reference site.
    pub(in crate::typechecker) fn record_nominal_member_identity(
        &mut self,
        type_name: &str,
        span: Span,
        identity: CanonicalSymbolId,
    ) {
        if let Some(owner) = self.source_member_owner(type_name, &identity) {
            self.type_info.record_resolved_member_identity(span, identity, owner);
        } else {
            self.type_info.record_resolved_identity(span, identity);
        }
    }

    /// Find a checked member's enclosing declaration through its nominal binding or through the checked module
    /// that supplies it. The canonical member must belong to that declaration even when the name is shadowed.
    ///
    /// A source member's own module declares its owner. The receiver's spelling names the owner, which may be an
    /// import binding or carry the module that declares it, as a type a provider's signature returns does.
    fn source_member_owner(&self, name: &str, member: &CanonicalSymbolId) -> Option<CanonicalSymbolId> {
        if let Some((_, owner)) = self.declaring_nominal_member(name, member)
            && encloses_member(owner, member)
        {
            return Some(owner.clone());
        }
        match &member.origin {
            SymbolOrigin::Module(module) => {
                let declared_name = match self.resolve_bound_trait_path(name) {
                    Some((_, declared_name)) => declared_name,
                    None => name.rsplit(['.', ':']).next()?.to_string(),
                };
                let owner = if self.current_module_path.as_ref() == Some(module) {
                    self.nominal_member_receiver(&declared_name).cloned()
                } else {
                    self.dependency_member_identity(&ImportPath::simple(module.clone()), &declared_name)
                };
                owner.filter(|owner| encloses_member(owner, member))
            }
            SymbolOrigin::Package { library, module_path } => {
                let declared_name = name.rsplit(['.', ':']).next()?;
                self.loaves
                    .package_names()
                    .filter(|(_, package)| *package == library)
                    .find_map(|(key, _)| {
                        let key = Self::declaration_type_key(key, module_path, declared_name);
                        let owner = self.public_library_type_identities.get(&key)?.canonical.as_ref()?;
                        encloses_member(owner, member).then(|| owner.clone())
                    })
            }
            _ => None,
        }
    }

    /// Select the visible nominal identity without assuming its source spelling is a qualified carrier.
    fn nominal_member_receiver(&self, type_name: &str) -> Option<&CanonicalSymbolId> {
        self.type_info
            .declarations
            .named_type_identities
            .get(type_name)
            .or_else(|| {
                self.symbols
                    .lookup(type_name)
                    .and_then(|symbol| self.symbols.identity_of(symbol))
            })
            .or_else(|| self.public_library_type_identities.get(type_name)?.canonical.as_ref())
    }

    /// A class table contains inherited members. Their canonical declaration site authorizes the next checked
    /// ancestor lookup when the current receiver's source range does not enclose the member.
    fn inherited_class_parent(&self, type_name: &str, member: &CanonicalSymbolId) -> Option<&str> {
        let owner = self.nominal_member_receiver(type_name)?;
        if encloses_member(owner, member) {
            return None;
        }
        let TypeInfo::Class(class) = self.lookup_semantic_type_info(type_name)? else {
            return None;
        };
        class.extends.as_deref()
    }

    /// An inherited associated callable has no instance receiver to specialize. Its `Self` and `cls` stay bound
    /// to the class that declares it, with the type arguments the checked parent edge supplies.
    pub(in crate::typechecker::check_expr) fn inherited_associated_receiver(
        &self,
        receiver: &ResolvedType,
        member: &CanonicalSymbolId,
    ) -> Option<ResolvedType> {
        let (receiver_name, arguments) = match receiver {
            ResolvedType::Named(name) => (name, &[][..]),
            ResolvedType::Generic(name, args) => (name, args.as_slice()),
            _ => return None,
        };
        let (owner, _) = self.declaring_nominal_member(receiver_name, member)?;
        if owner == receiver_name {
            return None;
        }
        let TypeInfo::Class(parent) = self.lookup_semantic_type_info(owner)? else {
            return None;
        };
        Some(
            if parent.type_params.is_empty() || parent.type_params.len() != arguments.len() {
                ResolvedType::Named(owner.to_owned())
            } else {
                ResolvedType::Generic(owner.to_owned(), arguments.to_vec())
            },
        )
    }

    /// Follow the checked class chain to the original source owner. A same-named member in another declaration
    /// cannot authorize a body dependency.
    fn declaring_nominal_member<'a>(
        &'a self,
        type_name: &'a str,
        member: &CanonicalSymbolId,
    ) -> Option<(&'a str, &'a CanonicalSymbolId)> {
        let receiver = self.nominal_member_receiver(type_name)?;
        let Some(mut ancestor) = self.inherited_class_parent(type_name, member) else {
            return Some((type_name, receiver));
        };
        let mut visited = std::collections::BTreeSet::from([receiver]);
        loop {
            let owner = self.nominal_member_receiver(ancestor)?;
            if !visited.insert(owner) {
                return None;
            }
            if encloses_member(owner, member) {
                return Some((ancestor, owner));
            }
            ancestor = self.inherited_class_parent(ancestor, member)?;
        }
    }

    /// Resolve a declared enum variant or value conversion constructor without mutating checking state.
    ///
    /// The caller records a variant's identity after this borrow ends, retaining only the selected facts rather than
    /// cloning the enum's complete declaration metadata.
    pub(super) fn resolve_nominal_enum_field_type(
        &self,
        type_name: &str,
        type_args: Option<&[ResolvedType]>,
        field: &str,
        info: &EnumInfo,
    ) -> Option<ResolvedType> {
        let canonical = info.variant_aliases.get(field).map(String::as_str).unwrap_or(field);
        if info.variants.iter().any(|variant| variant == canonical) {
            let enum_ty = if let Some(arguments) = type_args {
                ResolvedType::Generic(type_name.to_string(), arguments.to_vec())
            } else {
                ResolvedType::Named(type_name.to_string())
            };
            let mut fields = info.variant_fields.get(canonical).cloned().unwrap_or_default();
            if let Some(arguments) = type_args {
                let substitutions = type_param_subst_map(&info.type_params, arguments);
                fields = fields
                    .into_iter()
                    .map(|ty| substitute_resolved_type(&ty, &substitutions))
                    .collect();
            }
            if fields.is_empty() {
                return Some(enum_ty);
            }
            fields = fields
                .into_iter()
                .map(|field| self.explicit_ownership_value_type(&field).unwrap_or(field))
                .collect();
            return Some(ResolvedType::Function(
                fields.into_iter().map(CallableParam::positional).collect(),
                Box::new(enum_ty),
            ));
        }
        if field == "from_value"
            && let Some(value_enum) = &info.value_enum
        {
            return Some(ResolvedType::Function(
                vec![CallableParam::positional(value_enum.value_type.resolved_type())],
                Box::new(Self::value_enum_from_value_return_type(type_name)),
            ));
        }
        None
    }

    /// Resolve a computed property with the nominal source owner its checked reference must retain.
    pub(super) fn resolve_nominal_property_type(
        &mut self,
        type_name: &str,
        type_args: Option<&[ResolvedType]>,
        property: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        let (properties, type_params, class_visibility) = match self.lookup_semantic_type_info(type_name)? {
            TypeInfo::Model(model) => (&model.properties, &model.type_params, false),
            TypeInfo::Class(class) => (&class.properties, &class.type_params, true),
            _ => return None,
        };
        let info = properties.get(property)?;
        let identity = info.identity.clone();
        let owner = info.owner.as_deref().unwrap_or(type_name);
        let inaccessible = class_visibility
            && matches!(info.visibility, Visibility::Private)
            && self.current_method_owner.as_deref() != Some(owner);
        let return_type = if let Some(args) = type_args {
            let subst = type_param_subst_map(type_params, args);
            substitute_resolved_type(&info.return_type, &subst)
        } else {
            info.return_type.clone()
        };
        if inaccessible {
            self.errors.push(errors::private_property(
                self.diagnostic_nominal_name(type_name),
                property,
                span,
            ));
            return Some(ResolvedType::Unknown);
        }
        if let Some(identity) = identity {
            self.record_nominal_member_identity(type_name, span, identity);
        }
        self.type_info
            .record_computed_property_access(span, type_name, property);
        // A `Borrowed[T]` property result is a receiver-tied view, read as its value type like a stored view field.
        Some(self.explicit_ownership_value_type(&return_type).unwrap_or(return_type))
    }

    /// Return whether the receiver has a computed property with this name.
    pub(in crate::typechecker::check_expr) fn receiver_has_computed_property(
        &mut self,
        receiver_ty: &ResolvedType,
        property: &str,
        span: Span,
    ) -> bool {
        match receiver_ty {
            ResolvedType::Named(type_name) => self
                .resolve_nominal_property_type(type_name, None, property, span)
                .is_some(),
            ResolvedType::Generic(type_name, type_args) => self
                .resolve_nominal_property_type(type_name, Some(type_args.as_slice()), property, span)
                .is_some(),
            ResolvedType::TypeVar(name) => self
                .resolve_generic_placeholder_property(name, property, span)
                .is_some(),
            _ => false,
        }
    }

    /// Resolve a property on an active generic bound and retain the trait requirement as the source owner.
    pub(super) fn resolve_generic_placeholder_property(
        &mut self,
        placeholder_name: &str,
        property: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        let active_bounds = self
            .innermost_type_param_bounds(placeholder_name)
            .map(<[TypeBoundInfo]>::to_vec)
            .unwrap_or_default();
        for bound in &active_bounds {
            if let Some((declaring_trait, info)) = self.trait_property_info_resolved_for_adoption(bound, property, span)
            {
                if let Some(identity) = info.identity {
                    self.record_nominal_member_identity(&declaring_trait, span, identity);
                }
                self.type_info
                    .record_computed_property_access(span, &bound.name, property);
                return Some(info.return_type);
            }
        }
        None
    }

    /// Select a standard diagnostic getter from its retained native owner and method signature.
    fn checked_diagnostic_property(
        &mut self,
        base: &Spanned<Expr>,
        ty: &ResolvedType,
        field: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        if !matches!(field, "root" | "message" | "upstream") {
            return None;
        }
        let path = self.rust_canonical_path_for_receiver_type(ty)?;
        if !incan_lang::lang::stdlib::diagnostics::is_native_property(&path, field) {
            return None;
        }
        let metadata = self.rust_item_metadata_for_path(&path)?;
        self.resolve_rust_path_method_call(RustPathMethodCall {
            rust_path: &path,
            method: field,
            receiver_metadata: Some(&metadata),
            receiver_binding: None,
            receiver_expr: base,
            type_args: &[],
            args: &[],
            arg_types: &[],
            receiver_span: base.span,
            expected_return_ty: None,
            span,
        })
    }

    /// Type-check a field access against its retained value owner before consulting source-facing inference. Foreign
    /// collection elements keep their declaring fields. A payload-free enum variant can obtain its closed owner only
    /// from a receiver application or a destination naming an instantiation of that same declaration.
    pub(in crate::typechecker::check_expr) fn check_field(
        &mut self,
        base: &Spanned<Expr>,
        field: &str,
        span: Span,
        expected: Option<&ResolvedType>,
    ) -> ResolvedType {
        if let Some(result) = self.check_error_case_value(base, field, span, expected) {
            return result;
        }
        if let Some(result) = self.check_c_binding_enum_constant(base, field, span) {
            return result;
        }
        let base_ty = self.check_type_receiver_expr(base);
        let base_ty = self.retained_source_field_receiver(base.span).unwrap_or(base_ty);

        // Field lookup follows explicit references without changing the checked receiver's ownership facts.
        let mut field_owner = &base_ty;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = field_owner {
            field_owner = inner;
        }
        let base_ty = field_owner;

        if let Some(ty) = self.check_imported_module_field(base, field, span) {
            return ty;
        }
        if matches!(base_ty, ResolvedType::Unknown) {
            return ResolvedType::Unknown;
        }
        if let Some(never) = Self::never_after_operands([base_ty]) {
            return never;
        }
        if let Some(callable) = Self::argument_model_callable(base_ty) {
            return self.check_argument_model_field(base_ty, callable, field, span);
        }
        if let Some(result) = self.checked_diagnostic_property(base, base_ty, field, span) {
            return result;
        }
        if let Some(result) = self.resolve_checked_extractor_field(base, base_ty, field, span) {
            return result;
        }
        if let Some(result) = self.resolve_rust_deref_field(base, base_ty, field, span) {
            return result;
        }
        if let ResolvedType::RustPath(path) = base_ty {
            let namespace = self.rust_namespace_receiver(base);
            return self.check_rust_path_field(path, field, span, namespace);
        }
        if let Some(expected) = expected
            && let ResolvedType::Named(enum_name) = base_ty
            && self.type_info.ident_kind(base.span) == Some(IdentKind::TypeName)
            && let Some(construction) =
                self.enum_variant_construction_instantiation(base_ty, field, Some(expected), span)
            && construction.payloads.is_empty()
            && let Some(variant) =
                self.resolve_nominal_field_type(enum_name, Some(&construction.arguments), field, span)
        {
            return variant;
        }

        if let ResolvedType::Generic(name, args) = &base_ty
            && surface_types::from_str(name.as_str()).is_some_and(surface_types::field_access_reads_wrapped_value)
            && args.len() == 1
        {
            if field == "value" {
                return args[0].clone();
            }
            return self.check_nominal_field(base, &args[0], field, span);
        }

        // In a declared type's own method, a `Self` value (`other: Self`) is that type, so its fields resolve as they
        // do on `self`, as its methods already do (#1561); a trait default keeps `Self` open and reads fields through
        // `@requires`.
        if matches!(base_ty, ResolvedType::SelfType)
            && let Some(owner_ty) = self.current_method_owner_type()
        {
            return self.check_nominal_field(base, &owner_ty, field, span);
        }

        self.check_nominal_field(base, base_ty, field, span)
    }

    /// Classify a bracketed instance member using the same field names and aliases as a field read.
    /// A method and an enum's type-owned variant continue through declaration-based call resolution.
    pub(super) fn bracket_member_is_value(&self, receiver: &Spanned<Expr>, ty: &ResolvedType, member: &str) -> bool {
        let retained = self.retained_source_field_receiver(receiver.span);
        let mut ty = retained.as_ref().unwrap_or(ty);
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            ty = inner;
        }
        let name = match ty {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => name,
            ResolvedType::Tuple(elements) => return member.parse::<usize>().is_ok_and(|index| index < elements.len()),
            ResolvedType::Never => return true,
            ResolvedType::SelfType => {
                return self
                    .current_trait_requires
                    .as_ref()
                    .is_some_and(|fields| fields.contains_key(member))
                    || self
                        .current_trait_properties
                        .as_ref()
                        .is_some_and(|properties| properties.contains_key(member));
            }
            _ => return false,
        };
        match self.lookup_semantic_type_info(name) {
            Some(TypeInfo::Model(info)) => {
                self.resolve_field_info(&info.fields, member, true, false).is_some()
                    || info.properties.contains_key(member)
            }
            Some(TypeInfo::Class(info)) => {
                self.resolve_field_info(&info.fields, member, false, true).is_some()
                    || info.properties.contains_key(member)
            }
            Some(TypeInfo::Newtype(info)) => !info.is_rusttype && member == conventions::NEWTYPE_TUPLE_FIELD,
            _ => false,
        }
    }

    /// Retain a source declaration's exact field owner without replacing a source surface wrapper with its native
    /// storage type.
    pub(super) fn retained_source_field_receiver(&self, span: Span) -> Option<ResolvedType> {
        let mut retained = self.body_ir_checked_value_type(span)?.clone();
        let mut referent = &mut retained;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = referent {
            referent = inner;
        }
        let (ResolvedType::Named(name) | ResolvedType::Generic(name, _)) = referent else {
            return None;
        };
        if !matches!(
            self.lookup_semantic_type_info(name),
            Some(TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Enum(_) | TypeInfo::Newtype(_))
        ) {
            return None;
        }
        if let Some(key) = self.source_nominal_carrier_key(name) {
            *name = key;
        }
        Some(retained)
    }

    /// Resolve imported module members from checked symbol metadata before treating a receiver as a value.
    /// A receiver that ends at a type through a module keeps that type's identity; only a complete module receiver is
    /// recorded as a namespace, so a following enum variant can still select its declaring carrier.
    pub(super) fn check_imported_module_field(
        &mut self,
        base: &Spanned<Expr>,
        field: &str,
        span: Span,
    ) -> Option<ResolvedType> {
        let (module_name, module_path, resolved, base_is_module) =
            if let Some((module_name, module_path)) = self.imported_module_for_expr(base) {
                let resolved = self.resolve_module_namespace_member(&module_path, field);
                (module_name, module_path, resolved, true)
            } else {
                let mut segments = crate::typechecker::collect::dotted_path_segments(&base.node)?;
                let module_path = self.module_namespace_path(segments.first()?)?;
                let module_name = segments.join(".");
                segments.push(field.to_string());
                let resolved = self.resolve_qualified_name(&segments);
                (module_name, module_path, resolved, false)
            };
        if base_is_module {
            self.record_module_namespace_reference(base.span, &module_path);
        }
        if let Some((head, head_span)) = Self::dotted_namespace_head(base) {
            self.check_namespace_head(head, head_span);
        }
        let resolved = match resolved {
            Ok(resolved) => resolved,
            Err(failure) => {
                self.report_namespace_resolution_failure(failure, span);
                return Some(ResolvedType::Unknown);
            }
        };
        let callable = format!("{module_name}.{field}");
        self.record_namespace_member_reference(span, &resolved);
        match resolved.kind {
            ResolvedNamespaceMemberKind::SurfaceType(surface) => {
                self.type_info.expressions.ident_kinds.insert(span, IdentKind::TypeName);
                Some(ResolvedType::Named(surface_types::as_str(surface).to_string()))
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Variable(info)) => Some(info.ty),
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Static(info)) => Some(info.ty),
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Field(info)) => Some(info.ty),
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Property(info)) => Some(info.return_type),
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Variant(info)) => {
                Some(self.imported_variant_type(base, info))
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Type(type_info)) => Some(self.imported_type_name(
                self.loaf_module(&resolved.namespace_path),
                field,
                resolved.source_module_path,
                resolved.source_name,
                type_info,
                span,
            )),
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Function(info)) => {
                if self.decorator_callable_span == Some(span) {
                    self.decorator_callable_type_params = info.type_params.clone();
                    self.decorator_callable_result_dependency = info.result_dependency;
                }
                if let Some(source) = resolved.source_module_path {
                    self.record_source_target(span, source, resolved.source_name, "function");
                }
                if !info.type_params.is_empty() {
                    if !self.is_generic_partial_target_span(span)
                        && self.decorator_callable_span != Some(span)
                        && self.signature_query_receiver != Some(span)
                    {
                        self.errors
                            .push(errors::generic_function_reference(callable.as_str(), span));
                        return Some(ResolvedType::Unknown);
                    }
                    if self.is_generic_partial_target_span(span) {
                        self.generic_partial_target = Some(GenericPartialTarget::of_function(&callable, &info));
                    }
                }
                Some(Self::function_info_to_resolved_function_type(&info))
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::FunctionOverloads(_)) => {
                if let Some(source) = resolved.source_module_path {
                    self.record_source_target(span, source, resolved.source_name, "function");
                }
                self.errors.push(CompileError::type_error(
                    format!(
                        "Cannot use overloaded function '{callable}' as a value; call it directly so an overload can be selected"
                    ),
                    span,
                ));
                Some(ResolvedType::Unknown)
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Module(_)) => {
                self.type_info.expressions.ident_kinds.insert(span, IdentKind::Module);
                if !self.is_namespace_position_span(span) {
                    self.errors.push(errors::module_used_as_value(&callable, span));
                } else {
                    self.type_info.expressions.namespace_name_spans.insert(span);
                }
                Some(ResolvedType::Unknown)
            }
            ResolvedNamespaceMemberKind::Method(info) => {
                Some(ResolvedType::Function(info.params, Box::new(info.return_type)))
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::RustItem(info)) => {
                Some(self.imported_rust_item_value(&info, &callable, span))
            }
            ResolvedNamespaceMemberKind::Symbol(_) => {
                self.errors.push(CompileError::type_error(
                    format!("Qualified member '{callable}' is not a value"),
                    span,
                ));
                Some(ResolvedType::Unknown)
            }
        }
    }

    /// The type of an enum variant read through a module: its qualified or checked carrier, or its declaring enum, as
    /// a constructor function when the variant has fields.
    fn imported_variant_type(&mut self, base: &Spanned<Expr>, info: VariantInfo) -> ResolvedType {
        let qualified = crate::typechecker::collect::dotted_path_segments(&base.node)
            .and_then(|segments| self.qualified_nominal_carrier(&segments))
            .map(ResolvedType::Named);
        let retained = self
            .body_ir_checked_value_type(base.span)
            .filter(|result| matches!(result, ResolvedType::Named(_) | ResolvedType::Generic(_, _)))
            .cloned();
        let result = qualified.or(retained).unwrap_or(ResolvedType::Named(info.enum_name));
        if info.fields.is_empty() {
            result
        } else {
            ResolvedType::Function(
                info.fields.into_iter().map(CallableParam::positional).collect(),
                Box::new(result),
            )
        }
    }

    /// Keep a type expression's checked nominal layout under its declaration identity. A public module may forward
    /// a nominal without publishing its layout at the facade path used to reach it.
    fn imported_type_name(
        &mut self,
        public_module: Option<(String, Vec<String>)>,
        public_name: &str,
        source_module_path: Option<Vec<String>>,
        source_name: String,
        type_info: TypeInfo,
        span: Span,
    ) -> ResolvedType {
        self.type_info.expressions.ident_kinds.insert(span, IdentKind::TypeName);
        if let (Some(source), Some(source_kind)) =
            (source_module_path, Self::source_target_kind_for_type_info(&type_info))
        {
            self.record_source_target(span, source, source_name.clone(), source_kind);
        }
        let identity = self.type_info.resolved_identity(span).cloned();
        if public_module.is_some()
            && let Some(carrier) = identity
                .as_ref()
                .and_then(incan_semantics_core::body_ir::nominal_carrier_key)
        {
            if self.lookup_semantic_type_info(&carrier).is_none() {
                let layout = crate::typechecker::TransitiveLayout::ready(type_info);
                self.cache_retained_nominal_layout(identity.as_ref(), &layout);
            }
            return ResolvedType::Named(carrier);
        }
        let canonical_name = if let Some((library, mut public_path)) = public_module {
            public_path.push(public_name.to_owned());
            canonical_public_library_type_name(&library, &public_path.join("::"))
        } else if let Some(carrier) = self
            .type_info
            .resolved_identity(span)
            .and_then(|identity| self.retained_nominal_carriers.get(identity))
        {
            carrier.clone()
        } else {
            source_name.clone()
        };
        ResolvedType::Named(canonical_name)
    }

    /// A re-exported Rust function read through its module is the function value a read of the imported name is; any
    /// other Rust item stays outside value position.
    fn imported_rust_item_value(&mut self, info: &RustItemInfo, callable: &str, span: Span) -> ResolvedType {
        let metadata = info
            .metadata
            .clone()
            .or_else(|| self.rust_item_metadata_for_path(&info.path));
        if let Some(metadata) = metadata
            && let RustItemKind::Function(signature) = &metadata.kind
        {
            let declared = self.resolved_function_type_from_rust_sig_for_owner_path(signature, false, &info.path);
            return self
                .retain_rust_function_value(&info.path, signature, span)
                .unwrap_or(declared);
        }
        self.errors.push(CompileError::type_error(
            format!("Qualified member '{callable}' is not a value"),
            span,
        ));
        ResolvedType::Unknown
    }

    /// Prove a native namespace from checked import/type roles along a name or field path, excluding runtime receiver
    /// expressions and preserving parentheses.
    pub(super) fn rust_namespace_receiver(&self, expression: &Spanned<Expr>) -> bool {
        if let Expr::Paren(inner) = &expression.node {
            return self.rust_namespace_receiver(inner);
        }
        if !matches!(
            self.type_info.ident_kind(expression.span),
            Some(IdentKind::RustImport | IdentKind::TypeName)
        ) {
            return false;
        }
        match &expression.node {
            Expr::Ident(_) => true,
            Expr::Field(base, _) => self.rust_namespace_receiver(base),
            _ => false,
        }
    }

    /// Resolve a Rust field or associated item only from admitted metadata; executable function values require the
    /// receiver's checked namespace role.
    pub(super) fn check_rust_path_field(
        &mut self,
        path: &str,
        field: &str,
        span: Span,
        namespace: bool,
    ) -> ResolvedType {
        let Some(meta) = self.rust_item_metadata_for_path(path) else {
            self.errors.push(CompileError::type_error(
                format!("Rust item `rust::{path}::{field}` has no admitted metadata"),
                span,
            ));
            return ResolvedType::Unknown;
        };
        match &meta.kind {
            RustItemKind::Module(module) => {
                if let Some(child) = module.children.iter().find(|c| c.name == field) {
                    return match child.kind_hint {
                        incan_lang::interop::RustModuleChildKind::Module
                        | incan_lang::interop::RustModuleChildKind::Type
                        | incan_lang::interop::RustModuleChildKind::Trait => {
                            if namespace {
                                self.type_info
                                    .expressions
                                    .ident_kinds
                                    .insert(span, IdentKind::RustImport);
                            }
                            ResolvedType::RustPath(format!("{path}::{field}"))
                        }
                        incan_lang::interop::RustModuleChildKind::Other => {
                            ResolvedType::RustPath(format!("{path}::{field}"))
                        }
                        incan_lang::interop::RustModuleChildKind::Function => {
                            self.rust_module_function_type(path, field, span, namespace)
                        }
                        incan_lang::interop::RustModuleChildKind::Constant => {
                            let selected = format!("{path}::{field}");
                            let Some(metadata) = self.rust_item_metadata_for_path(&selected) else {
                                return ResolvedType::Unknown;
                            };
                            let RustItemKind::Constant { type_display } = &metadata.kind else {
                                return ResolvedType::Unknown;
                            };
                            let display = type_display.clone();
                            self.checked_rust_constant(span, selected, &display, path)
                        }
                    };
                }
                // Module membership from rust-analyzer is authoritative.
                self.errors.push(errors::missing_field(
                    &format!("rust::{}", self.diagnostic_rust_syntax(path)),
                    field,
                    span,
                ));
                ResolvedType::Unknown
            }
            RustItemKind::Type(owner) => {
                let selected = format!("{path}::{field}");
                if let Some(metadata) = self.rust_item_metadata_for_path(&selected)
                    && let RustItemKind::Constant { type_display } = &metadata.kind
                {
                    let display = type_display.clone();
                    return self.checked_rust_constant(span, selected, &display, path);
                }
                if let Some(method) = owner
                    .methods
                    .iter()
                    .find(|method| method.name == field && !Self::rust_signature_has_receiver(&method.signature))
                {
                    let ty = self.resolved_function_type_from_rust_sig_for_path(&method.signature, false, path);
                    if !namespace {
                        return ty;
                    }
                    return self
                        .retain_rust_associated_function_value(path, owner, method, &ty, span)
                        .unwrap_or(ty);
                }
                if let Some(params) = self.rust_variant_callable_params(path, field) {
                    if params.is_empty() {
                        let selected = format!("{path}::{field}");
                        if let Some(metadata) = self.rust_item_metadata_for_path(&selected)
                            && let RustItemKind::Constant { type_display } = &metadata.kind
                        {
                            let (selected, display) = (metadata.canonical_path.clone(), type_display.clone());
                            return self.checked_rust_constant(span, selected, &display, path);
                        }
                        self.retain_rust_variant_construction(path, field, &[], &params, span);
                        return ResolvedType::RustPath(path.to_string());
                    }
                    return ResolvedType::Function(params, Box::new(ResolvedType::RustPath(path.to_string())));
                }
                // No admitted metadata names the item: refuse it rather than leave the access untyped.
                self.rust_path_field_type(path, field, span).unwrap_or_else(|| {
                    self.errors.push(errors::rust_associated_item_metadata_unavailable(
                        &self.diagnostic_rust_syntax(path),
                        field,
                        span,
                    ));
                    ResolvedType::Unknown
                })
            }
            RustItemKind::Unsupported { description } => {
                self.errors
                    .push(errors::rust_item_shape_not_supported(path, description.as_str(), span));
                ResolvedType::Unknown
            }
            // Function, Trait, Constant: metadata coverage is incomplete, stay permissive.
            _ => ResolvedType::Unknown,
        }
    }

    /// The type of a function a Rust module exports, read as `path.field`. Read through a checked namespace it is an
    /// executable function value; its metadata must name a function.
    fn rust_module_function_type(&mut self, path: &str, field: &str, span: Span, namespace: bool) -> ResolvedType {
        let selected = format!("{path}::{field}");
        let Some(metadata) = self.rust_item_metadata_for_path(&selected) else {
            return ResolvedType::Unknown;
        };
        let RustItemKind::Function(signature) = &metadata.kind else {
            return ResolvedType::Unknown;
        };
        let ty = self.resolved_function_type_from_rust_sig_for_owner_path(signature, false, &metadata.canonical_path);
        if namespace {
            return self
                .retain_rust_function_value(&metadata.canonical_path, signature, span)
                .unwrap_or(ty);
        }
        ty
    }

    /// Retain a safe associated function's concrete native signature as a value without evaluating its owner type.
    /// Uninstantiated owner, impl, method, and const parameters grant no executable function-value representation.
    pub(super) fn retain_rust_associated_function_value(
        &mut self,
        path: &str,
        owner: &incan_lang::interop::RustTypeInfo,
        method: &incan_lang::interop::RustMethodSig,
        ty: &ResolvedType,
        span: Span,
    ) -> Option<ResolvedType> {
        if owner.has_const_params
            || !owner.type_params.is_empty()
            || !method.impl_type_params.is_empty()
            || !method.signature.type_params.is_empty()
            || !Self::rust_signature_const_parameters(&method.signature).is_empty()
        {
            return None;
        }
        let ResolvedType::Function(_, result) = ty else {
            return None;
        };
        self.record_rust_call_site_params(span, &method.signature.params, path);
        if let Err(refusal) = self.retain_checked_rust_method(method, &[], owner, path, &[], &[], None, result, span) {
            self.errors.push(refusal);
            return None;
        }
        self.publish_rust_function_value(span)
    }

    /// Retain a compiler-defined callable name read for Body IR. Its receiver already carries the declaration it
    /// reads, so the intrinsic must not add a nominal field or an independent source dependency.
    /// Parentheses preserve the identifier's role; type and trait name reads keep their separate metadata roles.
    pub(super) fn retain_body_ir_callable_name_read(&mut self, base: &Spanned<Expr>, span: Span) {
        let mut receiver = base;
        while let Expr::Paren(inner) = &receiver.node {
            receiver = inner;
        }
        if matches!(
            self.type_info.ident_kind(receiver.span),
            Some(IdentKind::TypeName | IdentKind::Trait)
        ) {
            return;
        }
        self.type_info.expressions.body_ir_callable_name_reads.insert(span);
    }

    /// Resolve a nominal value's field without changing the receiver's ownership or reference facts.
    pub(super) fn check_nominal_field(
        &mut self,
        base: &Spanned<Expr>,
        ty: &ResolvedType,
        field: &str,
        span: Span,
    ) -> ResolvedType {
        let checker = self;

        if field == "__name__" && checker.is_generic_placeholder_type(ty) {
            checker.retain_body_ir_callable_name_read(base, span);
            return ResolvedType::Str;
        }
        if let Some(elements) = ty.tuple_elements() {
            return checker.resolve_tuple_position(ty, elements, field, span);
        }
        match ty {
            ResolvedType::Unknown => ResolvedType::Unknown,
            // Trait default methods typecheck against `Self`, but field access must be declared via
            // `@requires(...)` on the trait.
            ResolvedType::SelfType => {
                if let Some(info) = checker
                    .current_trait_properties
                    .as_ref()
                    .and_then(|properties| properties.get(field))
                    .cloned()
                {
                    if let Some(identity) = info.identity
                        && let Some(trait_name) = checker.current_trait_name.clone()
                    {
                        checker.record_nominal_member_identity(&trait_name, span, identity);
                    }
                    checker.type_info.record_computed_property_access(span, "Self", field);
                    info.return_type
                } else {
                    checker
                        .trait_required_field_type(field, span)
                        .unwrap_or(ResolvedType::Unknown)
                }
            }
            ResolvedType::Function(_, _) if field == "__name__" => {
                checker.retain_body_ir_callable_name_read(base, span);
                ResolvedType::Str
            }
            ResolvedType::Named(type_name) => {
                if let Some(field_ty) = checker.resolve_nominal_field_type(type_name, None, field, span) {
                    return field_ty;
                }
                if let Some(property_ty) = checker.resolve_nominal_property_type(type_name, None, field, span) {
                    return property_ty;
                }
                if let Some(method) = checker.check_bound_method_value(base, ty, field, span) {
                    return method;
                }
                if let Some(refusal) = checker.uninvoked_nominal_method(base, type_name, field, span) {
                    checker.errors.push(refusal);
                    return ResolvedType::Unknown;
                }
                checker.errors.push(errors::missing_field(
                    checker.diagnostic_nominal_name(type_name),
                    field,
                    span,
                ));
                ResolvedType::Unknown
            }
            ResolvedType::Generic(type_name, type_args) => {
                if let Some(field_ty) =
                    checker.resolve_nominal_field_type(type_name, Some(type_args.as_slice()), field, span)
                {
                    return field_ty;
                }
                if let Some(property_ty) =
                    checker.resolve_nominal_property_type(type_name, Some(type_args.as_slice()), field, span)
                {
                    return property_ty;
                }
                if let Some(method) = checker.check_bound_method_value(base, ty, field, span) {
                    return method;
                }
                checker.errors.push(errors::missing_field(
                    checker.diagnostic_nominal_name(type_name),
                    field,
                    span,
                ));
                ResolvedType::Unknown
            }
            ResolvedType::TypeVar(name) => {
                if field == "__name__" {
                    checker.retain_body_ir_callable_name_read(base, span);
                    return ResolvedType::Str;
                }
                if let Some(property_ty) = checker.resolve_generic_placeholder_property(name, field, span) {
                    return property_ty;
                }
                checker
                    .errors
                    .push(errors::missing_field(&checker.diagnostic_type(ty), field, span));
                ResolvedType::Unknown
            }
            _ => {
                checker
                    .errors
                    .push(errors::missing_field(&checker.diagnostic_type(ty), field, span));
                ResolvedType::Unknown
            }
        }
    }
}

impl TypeChecker {
    /// Resolve a checked tuple's positional member and report an invalid position at the member read.
    fn resolve_tuple_position(
        &mut self,
        ty: &ResolvedType,
        elements: &[ResolvedType],
        field: &str,
        span: Span,
    ) -> ResolvedType {
        if let Some(slot) = crate::typechecker::helpers::tuple_field_slot(field, elements.len()) {
            return elements[slot].clone();
        }
        self.errors
            .push(errors::missing_field(&self.diagnostic_type(ty), field, span));
        ResolvedType::Unknown
    }

    /// Explain an uninvoked method read using the declared input names. An absent method is an ordinary missing field.
    fn uninvoked_nominal_method(
        &self,
        base: &Spanned<Expr>,
        type_name: &str,
        name: &str,
        span: Span,
    ) -> Option<CompileError> {
        let method = match self.lookup_semantic_type_info(type_name)? {
            TypeInfo::Model(info) => info.methods.get(name),
            TypeInfo::Class(info) => info.methods.get(name),
            TypeInfo::Newtype(info) => info.methods.get(name),
            TypeInfo::Enum(info) => info.methods.get(name),
            _ => None,
        }?;
        let inputs = method
            .params
            .iter()
            .map(|param| param.name.clone().unwrap_or_else(|| "_".into()))
            .collect::<Vec<_>>();
        let receiver = match &base.node {
            Expr::Ident(name) => name.as_str(),
            _ => "value",
        };
        let read = MethodRead {
            receiver,
            method: name,
            inputs: &inputs,
        };
        Some(read.refusal(self.diagnostic_nominal_name(type_name), span))
    }
}

/// A method read without a call, `reader.accepts`: the check gives it no type, so it is refused at the read as what it
/// is, not as a missing field (#3904).
struct MethodRead<'a> {
    receiver: &'a str,
    method: &'a str,
    inputs: &'a [String],
}

impl MethodRead<'_> {
    /// The refusal, with a closure that calls the method spelled from the program's receiver and the method's inputs.
    fn refusal(&self, type_name: &str, span: Span) -> CompileError {
        let (receiver, method) = (self.receiver, self.method);
        let inputs = self.inputs.join(", ");
        CompileError::type_error(
            format!("The method '{method}' of '{type_name}' cannot be read as a value without a call"),
            span,
        )
        .with_hint(format!(
            "Call the method, or pass a closure that calls it, such as `({inputs}) => {receiver}.{method}({inputs})`"
        ))
    }
}
