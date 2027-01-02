//! Checked enum payload facts at construction and pattern boundaries; legacy expression types stay unchanged.

use super::{BodyBuilder, CanonicalSymbolId, IncanType, SemanticSourceTargetKind, ast};

impl BodyBuilder<'_, '_> {
    /// Recognize a source or intrinsic enum value through its checked type, independently of its field's borrow
    /// storage. An owned projected read needs Clone; a reference consumer explicitly retains a borrow at its call
    /// boundary.
    pub(super) fn is_checked_enum_value(&self, ty: &IncanType) -> bool {
        if matches!(
            ty.collection(),
            Some((super::CollectionTypeId::Option | super::CollectionTypeId::Result, _))
        ) {
            return true;
        }
        let name = match ty {
            IncanType::Named(name) | IncanType::Generic { base: name, .. } => name,
            _ => return false,
        };
        super::parameter_types::retained_nominal_identity(name, self.type_info)
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Enum)
    }

    /// Pin enum arguments from an exact nongeneric declaration when checking omitted a call-site snapshot.
    pub(super) fn settle_declared_enum_arguments(&mut self, identity: &CanonicalSymbolId, arguments: &[ast::CallArg]) {
        let Some(binding) = self
            .type_info
            .declarations
            .function_bindings_by_span
            .values()
            .chain(self.type_info.declarations.function_bindings.values())
            .find(|binding| binding.identity.as_ref() == Some(identity))
        else {
            return;
        };
        let types: Vec<_> = binding
            .params
            .iter()
            .map(|parameter| self.checked_type(&parameter.ty))
            .collect();
        if types.iter().any(|ty| !closed_signature_type(ty)) {
            return;
        }
        let slots: Vec<_> = binding
            .params
            .iter()
            .map(super::args::DeclaredSlot::from_checked_param)
            .collect();
        let Ok(planned) = super::args::plan_declared_args("enum argument", &slots, arguments) else {
            return;
        };
        for (slot, argument) in planned {
            if let Some(destination) = types.get(slot) {
                self.settle_enum_result_value(argument, destination);
            }
        }
    }

    /// Instantiate the selected variant's checked fields in the destination's ordered declaration arguments.
    pub(super) fn enum_payload_types(
        &self,
        identity: &CanonicalSymbolId,
        destination: &IncanType,
    ) -> Option<Vec<IncanType>> {
        let owner = self.declarations.variant_owner(identity)?;
        let variant = owner.variants.iter().find(|variant| variant.canonical == *identity)?;
        let arguments = match destination {
            IncanType::Generic { base, args }
                if self.type_info.declarations.named_type_identities.get(base) == Some(&owner.canonical)
                    || (*base == owner.name
                        && super::bir::rust_item_identity(base).as_ref() == Some(&owner.canonical))
                    || (*base == owner.name
                        && matches!(&owner.canonical.origin,
                        incan_semantics_core::SymbolOrigin::Package { library, module_path }
                        if library == "incan_std_async" && module_path == &["time"])) =>
            {
                if args.len() != owner.type_parameters.len() {
                    return None;
                }
                args.as_slice()
            }
            IncanType::Named(name) if owner.type_parameters.is_empty() && *name == owner.name => &[],
            _ => return None,
        };
        Some(
            variant
                .fields
                .iter()
                .map(|field| close_payload_type(field, &owner.type_parameters, arguments))
                .collect(),
        )
    }

    /// Lend each payload that the selected variant stores as a view. The checker records the value a stored view reads,
    /// which names an owned slot; the variant's own layout decides that the slot holds a reference to it.
    pub(super) fn lend_viewed_payloads(&self, variant: &CanonicalSymbolId, slots: &mut [super::args::DeclaredSlot]) {
        for (index, slot) in slots.iter_mut().enumerate() {
            if let Some(view) = self.viewed_payload(variant, index, &slot.ty) {
                slot.ty = view;
            }
        }
    }

    /// The reference that the selected variant stores at `index` when its declaration names a view there, around the
    /// checked `value` that a read of the view yields. A payload that the variant owns has none.
    pub(super) fn viewed_payload(
        &self,
        variant: &CanonicalSymbolId,
        index: usize,
        value: &IncanType,
    ) -> Option<IncanType> {
        let stored = self.stored_view(variant, index)?;
        Some(
            match (super::parameter_types::physical_type_argument(value.clone()), stored) {
                (view @ (IncanType::Ref(_) | IncanType::RefMut(_)), _) => view,
                (value, IncanType::RefMut(_)) => IncanType::RefMut(Box::new(value)),
                (value, _) => IncanType::Ref(Box::new(value)),
            },
        )
    }

    /// The reference that the selected variant's declaration stores at `index`, in the declaration's own spelling.
    fn stored_view(&self, variant: &CanonicalSymbolId, index: usize) -> Option<IncanType> {
        let owner = self.declarations.variant_owner(variant)?;
        let declaration = owner
            .variants
            .iter()
            .find(|candidate| candidate.canonical == *variant)?;
        let stored = super::parameter_types::physical_type_argument(declaration.fields.get(index)?.clone());
        matches!(stored, IncanType::Ref(_) | IncanType::RefMut(_)).then_some(stored)
    }

    /// Give a name that binds a whole stored view the view itself. The checker records the value the view reads; as
    /// storage, that would make the name an owner whose own payloads could leave it, and each use a copy. A Copy
    /// value stays a copy, and a name written `mut` keeps the storage that its assignments need. A native variant's
    /// text or slice reference has another layout than a view of the value it reads as, so that read stays a
    /// conversion.
    pub(super) fn bind_viewed_payload(
        &mut self,
        variant: &CanonicalSymbolId,
        index: usize,
        pattern: &ast::Spanned<ast::Pattern>,
    ) {
        if !matches!(pattern.node, ast::Pattern::Binding(_)) {
            return;
        }
        let Some(IncanType::Ref(stored)) = self.stored_view(variant, index) else {
            return;
        };
        let Some(IncanType::Ref(value)) = self.viewed_payload(variant, index, &self.resolve_ty(pattern.span)) else {
            return;
        };
        let kind = |ty: &IncanType| ty.collection().map(|(kind, _)| kind);
        let same_layout = matches!(*stored, IncanType::TypeVar(_))
            || (std::mem::discriminant(&*stored) == std::mem::discriminant(&*value) && kind(&stored) == kind(&value));
        if same_layout && value.has_shared_executable_form() && !self.reads_as_copy(&value) {
            self.settled_types.insert(pattern.span, IncanType::Ref(value));
        }
    }

    /// Retain a checked generic destination for an exact selected variant and recursively pin its literal payloads.
    pub(super) fn settle_enum_result_value(
        &mut self,
        value: &ast::Spanned<ast::Expr>,
        destination: &IncanType,
    ) -> bool {
        let (span, arguments): (_, &[ast::CallArg]) = match &value.node {
            ast::Expr::Call(callee, _, arguments) => (callee.span, arguments),
            ast::Expr::MethodCall(_, _, _, arguments) => (value.span, arguments),
            ast::Expr::Field(_, _) => (value.span, &[]),
            _ => return false,
        };
        let Some(identity) = self
            .type_info
            .resolved_identity(span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Variant)
        else {
            return false;
        };
        let Some(fields) = self.enum_payload_types(identity, destination) else {
            return false;
        };
        if fields.len() != arguments.len() {
            return false;
        }
        self.settled_types.insert(value.span, destination.clone());
        for (argument, field) in arguments.iter().zip(fields) {
            if let ast::CallArg::Positional(argument) = argument {
                self.settle_open_result_value(argument, &field);
            }
        }
        true
    }
}

/// Reject every unresolved declaration placeholder before using a signature without call-site substitution.
fn closed_signature_type(ty: &IncanType) -> bool {
    match ty {
        IncanType::TypeVar(_) | IncanType::SelfType | IncanType::Unknown | IncanType::Infer => false,
        IncanType::Generic { args, .. } | IncanType::Tuple(args) => args.iter().all(closed_signature_type),
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => closed_signature_type(inner),
        IncanType::Function { params, return_type } => {
            params.iter().all(|parameter| closed_signature_type(&parameter.ty)) && closed_signature_type(return_type)
        }
        _ => true,
    }
}

/// Replace only the declaration's retained placeholders; nominal leaves and unrelated binders remain untouched.
pub(super) fn close_payload_type(ty: &IncanType, parameters: &[String], arguments: &[IncanType]) -> IncanType {
    match ty {
        IncanType::TypeVar(name) => parameters
            .iter()
            .position(|parameter| parameter == name)
            .and_then(|slot| arguments.get(slot))
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        IncanType::Generic { base, args } => IncanType::Generic {
            base: base.clone(),
            args: args
                .iter()
                .map(|ty| close_payload_type(ty, parameters, arguments))
                .collect(),
        },
        IncanType::Tuple(items) => IncanType::Tuple(
            items
                .iter()
                .map(|ty| close_payload_type(ty, parameters, arguments))
                .collect(),
        ),
        IncanType::Ref(inner) => IncanType::Ref(Box::new(close_payload_type(inner, parameters, arguments))),
        IncanType::RefMut(inner) => IncanType::RefMut(Box::new(close_payload_type(inner, parameters, arguments))),
        _ => ty.clone(),
    }
}
