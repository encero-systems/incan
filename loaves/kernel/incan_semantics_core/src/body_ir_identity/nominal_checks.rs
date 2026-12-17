//! Well-formedness of nominal, class, newtype and enum declarations.

use super::{
    BTreeSet, BodyIrModule, CanonicalSymbolId, CollectionTypeId, CompilerNodeId, FieldlessEnumDeclaration,
    IncanPrimitiveType, IncanType, NominalDeclaration, SemanticSourceTargetKind, SymbolNamespace, ValueEnumDeclaration,
    declares_member, native_layout_bindings_match, nominal_receiver_type,
};
use crate::body_ir::{Body, ClassMethodImplementation, LocalOrigin};

/// Authenticate inherited field types after the positional substitution of the parent's binders.
fn class_inherits_field_types(child: &NominalDeclaration, parent: &NominalDeclaration) -> bool {
    if parent.type_parameters.is_empty() || parent.type_parameters == child.type_parameters {
        return child.field_types.starts_with(&parent.field_types);
    }
    let arguments: Vec<_> = child.type_parameters.iter().cloned().map(IncanType::TypeVar).collect();
    child.field_types.len() >= parent.field_types.len()
        && parent
            .field_types
            .iter()
            .zip(&child.field_types)
            .all(|(original, inherited)| {
                crate::substitute_type_parameters(original, &parent.type_parameters, &arguments)
                    .is_ok_and(|ty| &ty == inherited)
            })
}

/// A checked instance body participates in receiver dispatch. An associated callable keeps its declaration owner.
fn class_receiver_member(body: &Body) -> Option<&CanonicalSymbolId> {
    let identity = body.canonical.as_ref()?;
    (matches!(
        identity.kind,
        SemanticSourceTargetKind::Method | SemanticSourceTargetKind::Property
    ) && body
        .locals
        .first()
        .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { .. })))
    .then_some(identity)
}

/// Iterate only the instance slots owned by this exact class declaration in its source module.
fn class_receiver_members<'a>(
    module: &'a BodyIrModule,
    owner: &'a NominalDeclaration,
) -> impl Iterator<Item = &'a CanonicalSymbolId> {
    module
        .bodies
        .iter()
        .chain(module.inherited_receiver_bodies.iter().map(std::sync::Arc::as_ref))
        .filter_map(class_receiver_member)
        .filter(|member| member.origin == owner.canonical.origin && declares_member(&owner.canonical, member))
}

/// Validate the check's exact overload identity in the nearest declaring class. When that class still owns the
/// original slot, selecting a sibling overload would change what the checked call means.
fn is_nearest_class_implementation(
    chain: &[(&BodyIrModule, &NominalDeclaration)],
    slot: &ClassMethodImplementation,
) -> bool {
    for (module, owner) in chain {
        let mut declares_slot = false;
        let mut retains_implementation = false;
        for member in class_receiver_members(module, owner)
            .filter(|member| member.kind == slot.method.kind && member.declaration_name == slot.method.declaration_name)
        {
            if member == &slot.method {
                return slot.method == slot.implementation;
            }
            declares_slot = true;
            retains_implementation |= member == &slot.implementation;
        }
        if declares_slot {
            return retains_implementation;
        }
    }
    false
}

impl BodyIrModule {
    /// Admit declared record namespaces only for source models/enums and retain package ownership when it is known.
    pub(super) fn record_package_matches_owner(
        package: Option<&crate::record_identity::RecordPackageIdentity>,
        owner: &CanonicalSymbolId,
    ) -> bool {
        let Some(package) = package else {
            return true;
        };
        if package.validate().is_err()
            || !matches!(
                owner.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Enum
            )
        {
            return false;
        }
        match &owner.origin {
            crate::SymbolOrigin::Module(_) => true,
            crate::SymbolOrigin::Package { library, .. } => library == &package.scoped_name,
            _ => false,
        }
    }

    /// Whether a retained layout agrees with its canonical identities and physical declaration scope. Native layouts
    /// either match a fixed carrier or extend an opaque skeleton with public metadata-selected fields, whose exact
    /// native types rustc verifies. A linked Loaf's item must encode its canonical declaration. A selected native
    /// equality witness must be a member of its model; lowering separately validates that body's executable ABI.
    pub fn is_well_formed_nominal_declaration(&self, declaration: &NominalDeclaration) -> bool {
        self.is_well_formed_nominal_declaration_in_project(declaration, std::slice::from_ref(self))
    }

    /// Validate the local layout and its checked inheritance against the selected declaration modules.
    pub fn is_well_formed_nominal_declaration_in_project(
        &self,
        declaration: &NominalDeclaration,
        modules: &[BodyIrModule],
    ) -> bool {
        if !Self::record_package_matches_owner(declaration.record_package_identity.as_ref(), &declaration.canonical) {
            return false;
        }
        if declaration.record_identity_absence.is_some()
            && (declaration.record_package_identity.is_some()
                || declaration.canonical.kind != SemanticSourceTargetKind::Model)
        {
            return false;
        }
        if declaration.renamed_from.as_ref().is_some_and(|rename| {
            declaration.canonical.kind != SemanticSourceTargetKind::Model || rename.validate(true).is_err()
        }) {
            return false;
        }
        if !Self::nominal_trait_adoptions_are_well_formed(declaration) {
            return false;
        }
        if declaration.error_diagnostic.as_ref().is_some_and(|diagnostic| {
            let fields = &diagnostic.upstream_fields;
            let message = &diagnostic.message;
            declaration.canonical.kind != SemanticSourceTargetKind::Model
                || declaration.argument_model_signature.is_some()
                || message.kind != SemanticSourceTargetKind::Method
                || message.namespace != SymbolNamespace::Member
                || message.origin != declaration.canonical.origin
                || !declares_member(&declaration.canonical, message)
                || !fields.iter().all(|field| declaration.field_identities.contains(field))
                || fields.iter().collect::<BTreeSet<_>>().len() != fields.len()
        }) {
            return false;
        }
        if let Some(signature) = &declaration.argument_model_signature {
            return Self::argument_model_layout_matches(declaration, signature);
        }
        if !declaration.argument_model_presence.is_empty() {
            return false;
        }
        if !Self::nominal_reflection_metadata_matches_fields(declaration) {
            return false;
        }
        if !Self::validated_constructor_is_well_formed(declaration) {
            return false;
        }
        if !declaration.native_item.is_empty()
            && crate::body_ir::native_nominal_item(&declaration.canonical)
                .or_else(|| crate::body_ir::loaf_item_path(&declaration.canonical))
                .as_deref()
                != Some(declaration.native_item.as_str())
        {
            return false;
        }
        if matches!(
            declaration.canonical.origin,
            crate::SymbolOrigin::Builtin | crate::SymbolOrigin::RustCrate(_)
        ) {
            let exact = crate::body_ir::native_carrier_nominal(&declaration.canonical).or_else(|| {
                crate::body_ir::native_opaque_nominal(&declaration.canonical, declaration.type_parameter_count)
            });
            return (exact.as_ref() == Some(declaration) || self.is_well_formed_native_struct_layout(declaration))
                && crate::body_ir::native_nominal_module(&declaration.canonical).as_deref()
                    == Some(self.module_id.path());
        }
        if !declaration.native_type_arguments.is_empty() {
            return false;
        }
        if declaration.display_method.as_ref().is_some_and(|method| {
            method.kind != SemanticSourceTargetKind::Method || method.namespace != SymbolNamespace::Member
        }) {
            return false;
        }
        if declaration.comparison_equality.as_ref().is_some_and(|method| {
            !matches!(
                declaration.canonical.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class | SemanticSourceTargetKind::Newtype
            ) || method.kind != SemanticSourceTargetKind::Method
                || method.namespace != SymbolNamespace::Member
                || method.origin != declaration.canonical.origin
                || !declares_member(&declaration.canonical, method)
        }) {
            return false;
        }
        if declaration.type_parameters.len() != declaration.type_parameter_count
            || declaration.type_parameters.iter().any(String::is_empty)
            || declaration.type_parameters.iter().collect::<BTreeSet<_>>().len() != declaration.type_parameters.len()
        {
            return false;
        }
        if !self.are_well_formed_method_partial_defaults(declaration) {
            return false;
        }
        if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
            return self.is_well_formed_newtype_layout(declaration);
        }
        if declaration.newtype_deserialize != crate::body_ir::NewtypeDeserialize::Unselected
            || declaration.newtype_string_conversion != crate::body_ir::NewtypeStringConversion::Unselected
            || declaration.newtype_predicates.is_some()
        {
            return false;
        }
        let parent = if declaration.class_inheritance.is_some() {
            let Some(parent) = self.validated_class_parent(declaration, modules) else {
                return false;
            };
            Some(parent)
        } else {
            None
        };

        matches!(
            declaration.canonical.kind,
            SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Class
        ) && self.declaration_id_for_canonical(
            &declaration.canonical,
            SymbolNamespace::OrdinaryLexical,
            declaration.canonical.kind.clone(),
        ) == Some(declaration.direct_declaration_id.clone())
            && declaration.canonical.declaration_name == declaration.name
            && declaration.fields.len() == declaration.field_identities.len()
            && declaration.fields.len() == declaration.field_types.len()
            && declaration.fields.len() == declaration.field_public.len()
            && (declaration.field_aliases.is_empty() || declaration.fields.len() == declaration.field_aliases.len())
            && declaration.reflection_fields.as_ref().is_none_or(|slots| {
                slots.iter().all(|slot| *slot < declaration.fields.len())
                    && slots.windows(2).all(|pair| pair[0] < pair[1])
            })
            && declaration.fields.iter().collect::<BTreeSet<_>>().len() == declaration.fields.len()
            && declaration.field_identities.iter().collect::<BTreeSet<_>>().len() == declaration.field_identities.len()
            && declaration
                .fields
                .iter()
                .zip(&declaration.field_identities)
                .enumerate()
                .all(|(index, (name, identity))| {
                    identity.namespace == SymbolNamespace::Member
                        && identity.kind == SemanticSourceTargetKind::Field
                        && identity.scope_discriminant.is_none()
                        && (identity.origin == declaration.canonical.origin
                            && declares_member(&declaration.canonical, identity)
                            || parent.is_some_and(|parent| parent.field_identities.get(index) == Some(identity)))
                        && identity.declaration_name == *name
                })
    }

    /// Validate a generated nominal against the checked source supplying its storage and its reflected fields.
    fn argument_model_layout_matches(
        declaration: &NominalDeclaration,
        signature: &crate::body_ir::ArgumentModelSignature,
    ) -> bool {
        let descriptions = declaration
            .reflection_metadata
            .as_ref()
            .map(|metadata| {
                metadata
                    .iter()
                    .map(|field| field.description.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        signature
            .nominal(
                std::sync::Arc::clone(&declaration.named_type_identities),
                &descriptions,
                declaration.derives.clone(),
            )
            .is_ok_and(|expected| &expected == declaration)
    }

    /// Whether a newtype retains its own public `0` field, without field aliases, field defaults or inheritance.
    /// Method partial frames are validated through the common nominal check.
    fn is_well_formed_newtype_layout(&self, declaration: &NominalDeclaration) -> bool {
        self.declaration_id_for_canonical(
            &declaration.canonical,
            SymbolNamespace::OrdinaryLexical,
            SemanticSourceTargetKind::Newtype,
        ) == Some(declaration.direct_declaration_id.clone())
            && declaration.canonical.declaration_name == declaration.name
            && declaration.fields == ["0"]
            && declaration.field_identities == [declaration.canonical.clone()]
            && declaration.field_types.len() == 1
            && declaration.field_public == [true]
            && declaration.field_aliases.iter().all(Option::is_none)
            && !declaration.has_field_defaults
            && declaration.class_inheritance.is_none()
            && Self::has_well_formed_newtype_string_conversion(declaration)
            && self.has_well_formed_newtype_deserialize(declaration)
            && declaration.newtype_predicates.as_ref().is_none_or(|predicates| {
                use crate::IncanPrimitiveType::{Float, Int};
                use crate::body_ir::{BinOp, Constant, TypedNumericConstant};
                predicates.iter().all(|predicate| {
                    matches!(predicate.operation, BinOp::Gt | BinOp::Ge | BinOp::Lt | BinOp::Le)
                        && !predicate.description.is_empty()
                        && matches!(
                            (&declaration.field_types[0], &predicate.limit),
                            (IncanType::Primitive(Int), Constant::Int(_))
                                | (
                                    IncanType::Primitive(Float),
                                    Constant::TypedNumeric(TypedNumericConstant::F64 { .. })
                                )
                        )
                })
            })
    }

    /// Require a validated constructor to belong to this model, select one enclosed validator, and name each required
    /// field slot once in declaration order. Default availability is checked when the declaration-owned default frame
    /// is attached, because collection deliberately records that frame after the nominal layout.
    fn validated_constructor_is_well_formed(declaration: &NominalDeclaration) -> bool {
        let Some(contract) = &declaration.validated_constructor else {
            return true;
        };
        declaration.canonical.kind == SemanticSourceTargetKind::Model
            && declaration.derives.iter().any(|derive| {
                derive == incan_lang::lang::derives::as_str(incan_lang::lang::derives::DeriveId::Validate)
            })
            && contract.constructor
                == declaration.canonical.generated_member(
                    incan_lang::lang::conventions::NEW_METHOD,
                    SemanticSourceTargetKind::Method,
                )
            && contract.validator.namespace == SymbolNamespace::Member
            && contract.validator.kind == SemanticSourceTargetKind::Method
            && contract.validator.declaration_name == incan_lang::lang::conventions::VALIDATE_METHOD
            && contract.validator.origin == declaration.canonical.origin
            && declares_member(&declaration.canonical, &contract.validator)
            && contract
                .required_fields
                .iter()
                .all(|slot| *slot < declaration.fields.len())
            && contract.required_fields.windows(2).all(|pair| pair[0] < pair[1])
    }

    /// Require the declaration's metadata inventory to match its checked field slots and identities.
    /// Models retain every stored record. Class metadata retains only reflection-visible slots.
    pub(super) fn nominal_reflection_metadata_matches_fields(declaration: &NominalDeclaration) -> bool {
        let Some(metadata) = &declaration.reflection_metadata else {
            return true;
        };
        let Some(slots) = &declaration.reflection_fields else {
            return false;
        };
        let matches_field = |slot: usize, record: &crate::body_ir::FieldMetadata| {
            declaration.fields.get(slot) == Some(&record.name)
                && record.position == slot
                && (!record.default_is_empty || record.has_default)
                && (record.renamed_from_lifecycle.is_none() || !record.renamed_from.is_empty())
                && Self::reflection_record_identity_is_well_formed(record)
        };
        if declaration.canonical.kind == SemanticSourceTargetKind::Model {
            metadata.len() == declaration.fields.len()
                && metadata
                    .iter()
                    .enumerate()
                    .all(|(slot, record)| matches_field(slot, record))
        } else {
            slots.len() == metadata.len()
                && slots
                    .iter()
                    .copied()
                    .zip(metadata)
                    .all(|(slot, record)| matches_field(slot, record))
        }
    }

    /// Require one retained field identity to match the earliest name carried beside it.
    fn reflection_record_identity_is_well_formed(record: &crate::body_ir::FieldMetadata) -> bool {
        let earliest_name = record.renamed_from.first().map_or(record.name.as_str(), String::as_str);
        let expected = crate::record_identity::record_member_identity(earliest_name);
        !record.name.is_empty()
            && record.renamed_from.iter().all(|name| !name.is_empty())
            && record.record_identity.as_slice() == &expected[..]
    }

    /// Validate adoption identities, selected methods and primitive adapters without accepting duplicate records.
    pub(super) fn nominal_trait_adoptions_are_well_formed(declaration: &NominalDeclaration) -> bool {
        declaration.trait_adoptions.iter().enumerate().all(|(index, adoption)| {
            adoption.trait_identity.kind == SemanticSourceTargetKind::Trait
                && adoption.trait_identity.namespace == SymbolNamespace::OrdinaryLexical
                && !adoption.trait_identity.declaration_name.is_empty()
                && adoption.trait_identity.scope_discriminant.is_none()
                && adoption.methods.as_ref().is_none_or(|methods| {
                    methods.iter().enumerate().all(|(index, method)| {
                        method.kind == SemanticSourceTargetKind::Method
                            && method.namespace == SymbolNamespace::Member
                            && method.scope_discriminant.is_none()
                            && !methods[..index].contains(method)
                    })
                })
                && adoption
                    .primitive_adapter
                    .as_ref()
                    .is_none_or(|adapter| adapter.is_well_formed_for(declaration, adoption))
                && !declaration.trait_adoptions[..index].contains(adoption)
        })
    }

    /// Validate a retained native struct layout, including inaccessible private storage slots. Ordered fields, their
    /// checked visibility, projected field bindings, native binders and Copy capability extend the opaque
    /// declaration. Rustc verifies the instantiated storage.
    pub(super) fn is_well_formed_native_struct_layout(&self, declaration: &NominalDeclaration) -> bool {
        if !matches!(declaration.canonical.origin, crate::SymbolOrigin::RustCrate(_))
            || (declaration.fields.is_empty() && declaration.derives != ["Copy"])
            || declaration.fields.len() != declaration.field_types.len()
            || declaration.fields.len() != declaration.field_identities.len()
            || declaration.fields.len() != declaration.field_public.len()
            || declaration.fields.iter().any(String::is_empty)
            || declaration.fields.iter().collect::<BTreeSet<_>>().len() != declaration.fields.len()
            || declaration.type_parameters.len() != declaration.type_parameter_count
            || declaration.type_parameters.iter().any(String::is_empty)
            || declaration.type_parameters.iter().collect::<BTreeSet<_>>().len() != declaration.type_parameters.len()
        {
            return false;
        }
        for (name, field) in declaration.fields.iter().zip(&declaration.field_identities) {
            let mut expected = declaration.canonical.clone();
            expected.namespace = SymbolNamespace::Member;
            expected.kind = SemanticSourceTargetKind::Field;
            expected.declaration_name = name.clone();
            if *field != expected {
                return false;
            }
        }
        if !native_layout_bindings_match(&declaration.field_types, &declaration.named_type_identities) {
            return false;
        }
        let Some(mut opaque) =
            crate::body_ir::native_opaque_nominal(&declaration.canonical, declaration.type_parameter_count)
        else {
            return false;
        };
        opaque.fields = declaration.fields.clone();
        opaque.field_types = declaration.field_types.clone();
        opaque.field_identities = declaration.field_identities.clone();
        opaque.field_public = declaration.field_public.clone();
        opaque.type_parameters = declaration.type_parameters.clone();
        opaque.named_type_identities = declaration.named_type_identities.clone();
        if declaration.derives == ["Copy"] {
            opaque.derives = declaration.derives.clone();
        }
        opaque == *declaration
    }

    /// Authenticate the parent-first layout and nearest receiver dispatch from each selected declaration module.
    /// Original bodies are validated on their own module before native scheduling.
    fn validated_class_parent<'a>(
        &'a self,
        declaration: &'a NominalDeclaration,
        modules: &'a [BodyIrModule],
    ) -> Option<&'a NominalDeclaration> {
        let inheritance = declaration.class_inheritance.as_ref()?;
        if declaration.canonical.kind != SemanticSourceTargetKind::Class {
            return None;
        }
        let chain = self.class_owner_chain(declaration, modules)?;
        let (_, parent) = *chain.get(1)?;
        if !declaration.fields.starts_with(&parent.fields)
            || !declaration.field_identities.starts_with(&parent.field_identities)
            || !class_inherits_field_types(declaration, parent)
            || !declaration.field_public.starts_with(&parent.field_public)
        {
            return None;
        }
        if !declaration.native_item.is_empty() {
            let valid = inheritance.methods.iter().all(|edge| {
                edge.method.kind == edge.implementation.kind
                    && chain[1..].iter().any(|(_, owner)| {
                        edge.method.origin == owner.canonical.origin && declares_member(&owner.canonical, &edge.method)
                    })
                    && chain.iter().any(|(_, owner)| {
                        edge.implementation.origin == owner.canonical.origin
                            && declares_member(&owner.canonical, &edge.implementation)
                    })
            });
            return valid.then_some(parent);
        }
        let slots: BTreeSet<_> = chain[1..]
            .iter()
            .flat_map(|(module, owner)| class_receiver_members(module, owner))
            .collect();
        if inheritance.methods.len() != slots.len() {
            return None;
        }
        let mut recorded = BTreeSet::new();
        inheritance
            .methods
            .iter()
            .all(|record| {
                slots.contains(&record.method)
                    && recorded.insert(&record.method)
                    && is_nearest_class_implementation(&chain, record)
                    && !chain.iter().any(|(module, _)| {
                        module.decorated_bindings.iter().any(|binding| {
                            binding.original_body.canonical.as_ref() == Some(&record.method)
                                || binding.original_body.canonical.as_ref() == Some(&record.implementation)
                        })
                    })
            })
            .then_some(parent)
    }

    /// Resolve the checked parent chain across selected modules, rejecting cycles and unretained layouts.
    fn class_owner_chain<'a>(
        &'a self,
        declaration: &'a NominalDeclaration,
        modules: &'a [BodyIrModule],
    ) -> Option<Vec<(&'a BodyIrModule, &'a NominalDeclaration)>> {
        let mut chain = vec![(self, declaration)];
        let mut seen = BTreeSet::from([&declaration.canonical]);
        let mut current = declaration;
        while let Some(inheritance) = &current.class_inheritance {
            let module_name = crate::canonical_module_identity(&inheritance.parent)?;
            let module = modules.iter().find(|module| module.module_id.path() == module_name)?;
            let parent = module
                .nominal_declarations
                .iter()
                .find(|owner| owner.canonical == inheritance.parent)?;
            if !seen.insert(&parent.canonical)
                || parent.canonical.kind != SemanticSourceTargetKind::Class
                || (parent.type_parameter_count != 0 && parent.type_parameter_count != current.type_parameter_count)
                || module.declaration_id_for_canonical(
                    &parent.canonical,
                    SymbolNamespace::OrdinaryLexical,
                    SemanticSourceTargetKind::Class,
                ) != Some(parent.direct_declaration_id.clone())
            {
                return None;
            }
            chain.push((module, parent));
            current = parent;
        }
        Some(chain)
    }

    /// Validate reconstruction authority against the exact attached owner and its unique checked source Body.
    /// Missing selection never authorizes Deserialize. Checked hooks retain no duplicate signature or binder facts;
    /// their existing frame must carry one owned underlying parameter and the exact owner/ValidationError Result.
    ///
    /// Nongeneric project owners use their identity-checked carrier key, matching the hook frame after projection.
    pub(super) fn has_well_formed_newtype_deserialize(&self, declaration: &NominalDeclaration) -> bool {
        use crate::body_ir::{CallableParamDefault, NewtypeDeserialize};
        let deserialize = declaration.derives.iter().any(|derive| derive == "serde::Deserialize");
        let hook = match &declaration.newtype_deserialize {
            NewtypeDeserialize::Unselected => return !deserialize,
            NewtypeDeserialize::Ordinary => return deserialize,
            NewtypeDeserialize::Checked(hook) if deserialize => hook,
            NewtypeDeserialize::Checked(_) => return false,
        };
        if hook.kind != SemanticSourceTargetKind::Method
            || hook.namespace != SymbolNamespace::Member
            || hook.origin != declaration.canonical.origin
            || !declares_member(&declaration.canonical, hook)
        {
            return false;
        }
        let Some(body) = self.body_for_canonical_target(hook) else {
            return false;
        };
        let [parameter] = body.params.as_slice() else {
            return false;
        };
        let [underlying] = declaration.field_types.as_slice() else {
            return false;
        };
        // This check is nonrecursive: body_has_canonical_direct_call_id validates the owner's layout in turn.
        if self.declaration_id_for_canonical(hook, SymbolNamespace::Member, SemanticSourceTargetKind::Method)
            != Some(body.direct_call_id.clone())
            || body.direct_call_id != CompilerNodeId::declaration_at(self.module_id.path(), body.span)
            || body.name != hook.declaration_name
            || body.is_async
            || body.is_generator()
            || body.type_parameters != declaration.type_parameters
            || parameter.mutable
            || !matches!(parameter.default, CallableParamDefault::Required)
            || &parameter.ty != underlying
        {
            return false;
        }
        let owner = if declaration.type_parameters.is_empty() {
            if underlying != &IncanType::Primitive(IncanPrimitiveType::Str) {
                return false;
            }
            IncanType::Named(declaration.carrier_name())
        } else {
            let [name] = declaration.type_parameters.as_slice() else {
                return false;
            };
            if underlying != &IncanType::TypeVar(name.clone()) {
                return false;
            }
            IncanType::Generic {
                base: declaration.template_carrier_name(),
                args: vec![underlying.clone()],
            }
        };
        let expected = [
            owner,
            IncanType::NativeBuiltin(crate::RuntimeBuiltinType::ValidationError),
        ];
        body.return_type.collection_arguments(CollectionTypeId::Result) == Some(expected.as_slice())
    }

    /// Check retained storage consistency without inferring support or activation from a raw tuple layout.
    /// The producer's automatic selection attests source-only exclusions that physical layout cannot recover.
    /// Qualified carrier keys must encode the exact retained inner identity; a matching source name alone cannot
    /// substitute another owner.
    pub(super) fn has_well_formed_newtype_string_conversion(declaration: &NominalDeclaration) -> bool {
        use crate::body_ir::NewtypeStringConversion;
        if declaration.newtype_string_conversion == NewtypeStringConversion::Unselected {
            return true;
        }
        declaration.type_parameters.is_empty()
            && declaration.field_default_body.is_none()
            && !matches!(
                declaration.newtype_deserialize,
                crate::body_ir::NewtypeDeserialize::Checked(_)
            )
            && match declaration.field_types.as_slice() {
                [IncanType::Primitive(IncanPrimitiveType::Int | IncanPrimitiveType::Str)] => true,
                [IncanType::Named(name)] => declaration.named_type_identities.get(name).is_some_and(|identity| {
                    identity.kind == SemanticSourceTargetKind::Newtype
                        && (identity.declaration_name == *name
                            || crate::body_ir::nominal_carrier_key(identity).as_ref() == Some(name))
                }),
                _ => false,
            }
    }

    /// Whether each method-partial frame is a uniquely named binding inside its owner whose frame
    /// is the target method's own surface: the checked target is a method of this owner, and the frame carries that
    /// method's identity, name, span and direct call id, with the owner's receiver first.
    pub(super) fn are_well_formed_method_partial_defaults(&self, declaration: &NominalDeclaration) -> bool {
        let partials = &declaration.method_partial_defaults;
        partials
            .iter()
            .map(|binding| &binding.name)
            .collect::<BTreeSet<_>>()
            .len()
            == partials.len()
            && partials.iter().all(|binding| {
                !binding.name.is_empty()
                    && binding.span.start < binding.span.end
                    && binding.span.start >= declaration.canonical.declaration_span.start
                    && binding.span.end <= declaration.canonical.declaration_span.end
                    && binding.target.kind == SemanticSourceTargetKind::Method
                    && declares_member(&declaration.canonical, &binding.target)
                    && binding.frame.canonical.as_ref() == Some(&binding.target)
                    && binding.frame.name == binding.target.declaration_name
                    && self.declaration_id_for_canonical(
                        &binding.target,
                        SymbolNamespace::Member,
                        SemanticSourceTargetKind::Method,
                    ) == Some(binding.frame.direct_call_id.clone())
                    && binding
                        .frame
                        .params
                        .first()
                        .is_some_and(|receiver| receiver.ty == nominal_receiver_type(declaration))
            })
    }

    /// Whether a retained fieldless enum is bound to this module, owner and members alike.
    pub fn is_well_formed_fieldless_enum_declaration(&self, declaration: &FieldlessEnumDeclaration) -> bool {
        self.is_well_formed_enum_declaration(
            &declaration.direct_declaration_id,
            &declaration.canonical,
            &declaration.name,
            &declaration.variants,
            |variant| {
                (
                    &variant.direct_declaration_id,
                    &variant.canonical,
                    variant.name.as_str(),
                )
            },
        )
    }

    /// Whether a retained value enum is bound to this module, owner and members alike.
    pub fn is_well_formed_value_enum_declaration(&self, declaration: &ValueEnumDeclaration) -> bool {
        self.is_well_formed_enum_declaration(
            &declaration.direct_declaration_id,
            &declaration.canonical,
            &declaration.name,
            &declaration.variants,
            |variant| {
                (
                    &variant.direct_declaration_id,
                    &variant.canonical,
                    variant.name.as_str(),
                )
            },
        )
    }

    /// One retained enum owner and member registry, validated without recovering any identity from a spelling.
    pub(super) fn is_well_formed_enum_declaration<T>(
        &self,
        direct_declaration_id: &CompilerNodeId,
        canonical: &CanonicalSymbolId,
        name: &str,
        variants: &[T],
        variant_facts: impl Fn(&T) -> (&CompilerNodeId, &CanonicalSymbolId, &str),
    ) -> bool {
        self.declaration_id_for_canonical(
            canonical,
            SymbolNamespace::OrdinaryLexical,
            SemanticSourceTargetKind::Enum,
        ) == Some(direct_declaration_id.clone())
            && canonical.declaration_name == name
            && variants
                .iter()
                .map(|variant| variant_facts(variant).0)
                .collect::<BTreeSet<_>>()
                .len()
                == variants.len()
            && variants
                .iter()
                .map(|variant| variant_facts(variant).2)
                .collect::<BTreeSet<_>>()
                .len()
                == variants.len()
            && variants.iter().all(|variant| {
                let (direct_variant_id, variant_canonical, variant_name) = variant_facts(variant);
                self.declaration_id_for_canonical(
                    variant_canonical,
                    SymbolNamespace::Member,
                    SemanticSourceTargetKind::Variant,
                ) == Some(direct_variant_id.clone())
                    && variant_canonical.origin == canonical.origin
                    && declares_member(canonical, variant_canonical)
                    && variant_canonical.declaration_name == variant_name
            })
    }
}
