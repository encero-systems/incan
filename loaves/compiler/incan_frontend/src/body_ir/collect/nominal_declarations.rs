//! Local enum, nominal, newtype, fieldless enum, value enum and trait declarations.

use super::{
    CanonicalSymbolId, ClassLayoutInfo, CompilerNodeId, DeriveId, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind, TypeCheckInfo, ast, bir, checked_json, derives, is_direct_native_enum,
    is_direct_replacement_checked_class, is_direct_replacement_checked_model, is_direct_replacement_checked_newtype,
    is_direct_replacement_fieldless_enum, is_direct_replacement_value_enum, parameter_types,
};

/// Retain canonical normal-enum layouts from checked annotation and derive facts, never syntax-based type guesses.
pub(in crate::body_ir) fn collect_local_enum_declarations(
    program: &ast::Program,
    module_identity: &str,
    type_info: &TypeCheckInfo,
) -> Vec<bir::EnumDeclaration> {
    program
        .declarations
        .iter()
        .filter_map(|declaration| {
            let ast::Declaration::Enum(value) = &declaration.node else {
                return None;
            };
            if !is_direct_native_enum(value) {
                return None;
            }
            let canonical = type_info
                .declarations
                .declaration_identities
                .get(&declaration.span)?
                .clone();
            let parameter_names = value
                .type_params
                .iter()
                .map(|parameter| parameter.name.clone())
                .collect::<Vec<_>>();
            let variants = value
                .variants
                .iter()
                .map(|variant| {
                    let canonical = type_info
                        .declarations
                        .member_declaration_identities
                        .get(&variant.span)?
                        .clone();
                    let fields = variant
                        .node
                        .fields
                        .iter()
                        .map(|field| {
                            type_info
                                .declarations
                                .enum_payload_types
                                .get(&field.span)
                                .map(|ty| parameter_types::checked_parameter_type(ty, type_info, &parameter_names))
                        })
                        .collect::<Option<Vec<_>>>()?;
                    Some(bir::EnumVariantDeclaration {
                        direct_declaration_id: CompilerNodeId::declaration_at(module_identity, variant.span),
                        canonical,
                        name: variant.node.name.clone(),
                        renamed_from: type_info.declarations.record_renames.get(&variant.span).cloned(),
                        fields,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(bir::EnumDeclaration {
                linked_layout_witness: None,
                record_package_identity: type_info.declarations.record_package_identity.clone(),
                record_identity_absence: type_info.declarations.record_identity_absence,
                renamed_from: type_info.declarations.record_renames.get(&declaration.span).cloned(),
                native_item: String::new(),
                native_type_arguments: Vec::new(),
                direct_declaration_id: CompilerNodeId::declaration_at(module_identity, declaration.span),
                canonical,
                name: value.name.clone(),
                public: value.visibility == ast::Visibility::Public,
                type_parameters: value
                    .type_params
                    .iter()
                    .map(|parameter| parameter.name.clone())
                    .collect(),
                variants,
                derives: type_info.declarations.enum_derives.get(&value.name)?.clone(),
                named_type_identities: std::sync::Arc::clone(parameter_types::shared_retained_type_identities(
                    type_info,
                )),
            })
        })
        .collect()
}

/// Retain directly executable model, class, and plain newtype declarations in source order.
///
/// Constructor argument binding already comes from the typechecker; this adds only the source-local declaration
/// identity and canonical raw field order the direct runtime otherwise could not establish without reopening AST or
/// typechecker state. An authenticated native-backed declaration retains the same physical owner while its provider
/// builds as when a consumer imports it; equal-spelled ordinary declarations keep their authored layouts. This uses
/// the existing exact-owner bridge, not a general nominal registry.
pub(in crate::body_ir) fn collect_local_nominal_declarations(
    program: &ast::Program,
    module_identity: &str,
    type_info: &TypeCheckInfo,
) -> Vec<bir::NominalDeclaration> {
    program
        .declarations
        .iter()
        .filter_map(|declaration| {
            if let ast::Declaration::Newtype(newtype) = &declaration.node {
                return collect_plain_newtype(declaration.span, newtype, module_identity, type_info);
            }
            let (name, fields, visibility, type_parameters, class_layout) = match &declaration.node {
                ast::Declaration::Model(model) if is_direct_replacement_checked_model(model, type_info) => (
                    &model.name,
                    &model.fields,
                    model.visibility,
                    model
                        .type_params
                        .iter()
                        .map(|parameter| parameter.name.clone())
                        .collect::<Vec<_>>(),
                    None,
                ),
                ast::Declaration::Class(class) if is_direct_replacement_checked_class(class, type_info) => (
                    &class.name,
                    &class.fields,
                    class.visibility,
                    type_info
                        .declarations
                        .class_layouts
                        .get(&class.name)?
                        .type_params
                        .clone(),
                    Some(type_info.declarations.class_layouts.get(&class.name)?),
                ),
                _ => return None,
            };
            let canonical = type_info
                .declarations
                .declaration_identities
                .get(&declaration.span)?
                .clone();
            let field_identities = fields
                .iter()
                .map(|field| {
                    type_info
                        .declarations
                        .member_declaration_identities
                        .get(&field.span)
                        .cloned()
                })
                .collect::<Option<Vec<_>>>()?;
            let validated_constructor = validated_constructor(&declaration.node, &canonical, type_info);
            let field_types = nominal_field_types(fields, class_layout, &type_parameters, type_info);
            let error_diagnostic = match &declaration.node {
                ast::Declaration::Model(model) if let Some(case) = &model.error_case => {
                    Some(bir::ErrorDiagnosticDeclaration {
                        message: type_info
                            .declarations
                            .member_declaration_identities
                            .get(&case.message_span)?
                            .clone(),
                        upstream_fields: case
                            .causes
                            .iter()
                            .map(|field| type_info.resolved_identity(field.span).cloned())
                            .collect::<Option<Vec<_>>>()?,
                    })
                }
                _ => None,
            };
            let retained = bir::NominalDeclaration {
                error_diagnostic,
                linked_layout_witness: None,
                record_package_identity: if matches!(&declaration.node, ast::Declaration::Model(_)) {
                    type_info.declarations.record_package_identity.clone()
                } else {
                    None
                },
                renamed_from: type_info.declarations.record_renames.get(&declaration.span).cloned(),
                trait_adoptions: checked_trait_adoptions(name, &type_parameters, type_info),
                record_identity_absence: if class_layout.is_none() {
                    type_info.declarations.record_identity_absence
                } else {
                    None
                },
                native_item: bir::native_nominal_item(&canonical).unwrap_or_default(),
                class_inheritance: None,
                native_type_arguments: Vec::new(),
                direct_declaration_id: CompilerNodeId::declaration_at(module_identity, declaration.span),
                canonical,
                name: name.clone(),
                fields: fields.iter().map(|field| field.node.name.clone()).collect(),
                field_identities,
                owned_callable_fields: Vec::new(),
                field_public: field_publicity(name, fields, class_layout, type_info)?,
                field_aliases: fields.iter().map(|field| field.node.metadata.alias.clone()).collect(),
                argument_model_presence: Vec::new(),
                argument_model_signature: None,
                comparison_equality: None,
                reflection_metadata: if class_layout.is_none() {
                    collect_field_metadata(fields, type_info)
                } else {
                    None
                },
                reflection_fields: class_layout
                    .is_none()
                    .then(|| reflected_field_slots(name, fields, type_info)),
                public: visibility == ast::Visibility::Public,
                has_field_defaults: fields.iter().any(|field| field.node.default.is_some()),
                field_default_body: None,
                validated_constructor,
                method_partial_defaults: Vec::new(),
                display_method: checked_display_method(&declaration.node, type_info),
                derives: nominal_derives(name, class_layout.is_some(), type_info)?,
                newtype_deserialize: bir::NewtypeDeserialize::Unselected,
                newtype_predicates: None,
                newtype_string_conversion: bir::NewtypeStringConversion::Unselected,
                field_types,
                named_type_identities: std::sync::Arc::clone(parameter_types::shared_retained_type_identities(
                    type_info,
                )),
                type_parameter_count: type_parameters.len(),
                type_parameters,
            };
            let mut retained = retain_inherited_layout(retained, type_info)?;
            retain_callable_view_types(&mut retained, type_info);
            Some(retained)
        })
        .collect()
}

/// Carry authored callable views in the checked field types so published Loaves and local users lower the same
/// layout. The transient callable-slot list remains for physical specialization of generic value binders.
fn retain_callable_view_types(declaration: &mut bir::NominalDeclaration, type_info: &TypeCheckInfo) {
    for (field, identity) in declaration.field_types.iter_mut().zip(&declaration.field_identities) {
        if matches!(field, IncanType::Function { .. }) && type_info.declarations.callable_view_fields.contains(identity)
        {
            let signature = std::mem::replace(field, IncanType::Unknown);
            *field =
                incan_semantics_core::generic(incan_semantics_core::OWNED_CALLABLE_STORAGE.to_owned(), vec![signature]);
        }
    }
}

/// Whether each field of the nominal `name` is public, from its checked class layout or its model's checked field
/// visibilities. A field the checker recorded no visibility for leaves the declaration unretained.
fn field_publicity(
    name: &str,
    fields: &[ast::Spanned<ast::FieldDecl>],
    class_layout: Option<&ClassLayoutInfo>,
    type_info: &TypeCheckInfo,
) -> Option<Vec<bool>> {
    fields
        .iter()
        .map(|field| {
            if let Some(layout) = class_layout {
                layout
                    .fields
                    .iter()
                    .find(|checked| checked.name == field.node.name)
                    .map(|checked| checked.visibility == ast::Visibility::Public)
            } else {
                type_info
                    .declarations
                    .model_field_visibilities
                    .get(name)
                    .and_then(|fields| fields.get(&field.node.name))
                    .map(|visibility| *visibility == ast::Visibility::Public)
            }
        })
        .collect()
}

/// The slots of the model `name`'s fields that reflection exposes: every field the model does not keep private.
fn reflected_field_slots(name: &str, fields: &[ast::Spanned<ast::FieldDecl>], type_info: &TypeCheckInfo) -> Vec<usize> {
    fields
        .iter()
        .enumerate()
        .filter_map(|(slot, field)| {
            (!type_info
                .declarations
                .model_type_private_fields
                .contains(&(name.to_string(), field.node.name.clone())))
            .then_some(slot)
        })
        .collect()
}

/// Retain the exact generated constructor and source validator selected by a checked `Validate` model.
///
/// The constructor has no source declaration of its own, so its identity must derive from the model owner. A
/// user-authored `new` suppresses the fact entirely, preserving the documented override rather than asking lowering
/// to distinguish two same-named members.
fn validated_constructor(
    declaration: &ast::Declaration,
    owner: &CanonicalSymbolId,
    type_info: &TypeCheckInfo,
) -> Option<bir::ValidatedConstructor> {
    let ast::Declaration::Model(model) = declaration else {
        return None;
    };
    let derives_validate = type_info
        .declarations
        .body_ir_model_derives
        .get(&model.name)?
        .iter()
        .any(|derive| derives::from_str(derive) == Some(DeriveId::Validate));
    if !derives_validate
        || model
            .methods
            .iter()
            .any(|method| method.node.name == incan_lang::lang::conventions::NEW_METHOD)
    {
        return None;
    }
    let validator = model
        .methods
        .iter()
        .find(|method| method.node.name == incan_lang::lang::conventions::VALIDATE_METHOD)?;
    Some(bir::ValidatedConstructor {
        constructor: owner.generated_member(
            incan_lang::lang::conventions::NEW_METHOD,
            SemanticSourceTargetKind::Method,
        ),
        validator: type_info
            .declarations
            .member_declaration_identities
            .get(&validator.span)?
            .clone(),
        required_fields: model
            .fields
            .iter()
            .enumerate()
            .filter_map(|(slot, field)| field.node.default.is_none().then_some(slot))
            .collect(),
    })
}

/// Retain source field order while resolving types from the checked class layout or span-keyed model facts. A field
/// written exactly as a declaration parameter keeps that template even when a checked constructor has already closed
/// one use; physical instance specialization owns its replacement. Missing facts retain an unknown carrier.
pub(super) fn nominal_field_types(
    fields: &[ast::Spanned<ast::FieldDecl>],
    class_layout: Option<&ClassLayoutInfo>,
    type_parameters: &[String],
    type_info: &TypeCheckInfo,
) -> Vec<IncanType> {
    fields
        .iter()
        .map(|field| {
            if let ast::Type::Simple(name) = &field.node.ty.node
                && type_parameters.contains(name)
            {
                return IncanType::TypeVar(name.clone());
            }
            if let Some(layout) = class_layout {
                layout
                    .fields
                    .iter()
                    .find(|checked| checked.name == field.node.name)
                    .map(|checked| parameter_types::checked_parameter_type(&checked.ty, type_info, type_parameters))
                    .unwrap_or(IncanType::Unknown)
            } else {
                type_info
                    .declarations
                    .model_field_types
                    .get(&field.span)
                    .map(|ty| parameter_types::checked_parameter_type(ty, type_info, type_parameters))
                    .unwrap_or(IncanType::Unknown)
            }
        })
        .collect()
}

/// Retain the checked derive selection and adoption effects without changing legacy normalization tables.
pub(super) fn nominal_derives(name: &str, class: bool, type_info: &TypeCheckInfo) -> Option<Vec<String>> {
    if !class {
        return type_info.declarations.body_ir_model_derives.get(name).cloned();
    }
    let mut derives = type_info.declarations.class_derives.get(name)?.clone();
    for implied in type_info
        .declarations
        .class_adoption_derives
        .get(name)
        .into_iter()
        .flatten()
    {
        if !derives.contains(implied) {
            derives.push(implied.clone());
        }
    }
    Some(derives)
}

/// Retain class reflection and the checked parent-first field layout with ancestor identities.
pub(super) fn retain_inherited_layout(
    mut retained: bir::NominalDeclaration,
    type_info: &TypeCheckInfo,
) -> Option<bir::NominalDeclaration> {
    retain_class_reflection(&mut retained, type_info);
    let Some(facts) = type_info.declarations.body_ir_class_inheritance.get(&retained.name) else {
        return Some(retained);
    };
    let layout = type_info.declarations.class_layouts.get(&retained.name)?;
    if facts.field_identities.len() != layout.fields.len()
        || !layout.missing_fields.is_empty()
        || !layout.unmaterializable_defaults.is_empty()
    {
        return None;
    }
    retained.fields = layout.fields.iter().map(|field| field.name.clone()).collect();
    retained.field_identities = facts.field_identities.clone();
    retained.field_aliases = layout.fields.iter().map(|field| field.alias.clone()).collect();
    retained.field_types = layout
        .fields
        .iter()
        .map(|field| parameter_types::checked_parameter_type(&field.ty, type_info, &retained.type_parameters))
        .collect();
    retained.field_public = layout
        .fields
        .iter()
        .map(|field| field.visibility == ast::Visibility::Public)
        .collect();
    retained.class_inheritance = Some(facts.inheritance.clone());
    Some(retained)
}

/// Retain a class's public field policy and presentation metadata from its checked parent-first layout.
/// These slots also govern typed overlays, so inherited and local fields share the same visibility decision.
pub(super) fn retain_class_reflection(retained: &mut bir::NominalDeclaration, facts: &TypeCheckInfo) {
    let Some(layout) = facts.declarations.class_layouts.get(&retained.name) else {
        return;
    };
    retained.reflection_fields = Some(
        layout
            .fields
            .iter()
            .enumerate()
            .filter_map(|(slot, field)| (field.visibility == ast::Visibility::Public).then_some(slot))
            .collect(),
    );
    retained.reflection_metadata = Some(
        layout
            .fields
            .iter()
            .enumerate()
            .filter(|(_, field)| field.visibility == ast::Visibility::Public)
            .map(|(position, field)| bir::FieldMetadata {
                position,
                name: field.name.clone(),
                record_identity: field.record_identity.clone(),
                record_canonical: field.record_canonical,
                renamed_from: field.renamed_from.clone(),
                renamed_from_lifecycle: field.renamed_from_lifecycle.clone(),
                default_is_empty: field.default_is_empty,
                alias: field.alias.clone(),
                description: field.description.clone(),
                type_name: field.surface_type_name.clone().unwrap_or_else(|| field.ty.to_string()),
                has_default: field.default.is_some(),
            })
            .collect(),
    );
}

/// Project checked adoptions after inference, retaining lexical binders before resolving runtime carrier names.
/// Final clause witnesses are Body IR-only; legacy's checked adoption arguments are never rewritten.
pub(super) fn checked_trait_adoptions(
    owner: &str,
    parameters: &[String],
    facts: &TypeCheckInfo,
) -> Vec<bir::TraitAdoption> {
    facts
        .declarations
        .body_ir_trait_adoptions
        .get(owner)
        .into_iter()
        .flatten()
        .map(|adoption| {
            let key = adoption.span;
            let arguments = facts
                .traits
                .body_ir_adoption_type_args
                .get(&key)
                .or_else(|| facts.traits.adoption_type_args.get(&key))
                .unwrap_or(&adoption.arguments);
            bir::TraitAdoption {
                trait_identity: adoption.trait_identity.clone(),
                arguments: arguments
                    .iter()
                    .map(|argument| parameter_types::checked_parameter_type(argument, facts, parameters))
                    .collect(),
                methods: adoption.methods.clone(),
                primitive_adapter: None,
                fields: adoption.fields.clone(),
            }
        })
        .collect()
}

/// Retain a newtype's checked carrier as one canonical tuple slot, with declaration-owned placeholders that only
/// checked concrete uses may specialize. Primitive predicates are also the final-state contract when there is no
/// written ingress hook. String Deserialize hooks retain a separate reconstruction selection.
pub(super) fn collect_plain_newtype(
    span: ast::Span,
    newtype: &ast::NewtypeDecl,
    module_identity: &str,
    type_info: &TypeCheckInfo,
) -> Option<bir::NominalDeclaration> {
    if !is_direct_replacement_checked_newtype(span, newtype, type_info) {
        return None;
    }
    let canonical = type_info.declarations.declaration_identities.get(&span)?.clone();
    let facts = type_info.declarations.newtype_construction.get(&canonical)?;
    let checked_deserialize = checked_json::checked_deserialize_selection(newtype, &canonical, type_info);
    if facts.checked_constructor.is_some() && facts.checked_constructor_identity.is_none() {
        return None;
    }
    let underlying = parameter_types::checked_parameter_type(&facts.underlying, type_info, &facts.type_params);
    let newtype_predicates = facts.checked_constructor.is_none().then(|| {
        let float = underlying == IncanType::Primitive(IncanPrimitiveType::Float);
        facts
            .constraints
            .iter()
            .map(|constraint| super::super::newtype_constraints::checked_predicate(constraint, float))
            .collect()
    });
    let mut derives = facts.automatic_derives.clone();
    if matches!(
        underlying,
        IncanType::Primitive(IncanPrimitiveType::Int | IncanPrimitiveType::Float | IncanPrimitiveType::Bool)
    ) {
        if !derives
            .iter()
            .any(|derive| derives::from_str(derive) == Some(DeriveId::Clone))
        {
            derives.push(derives::as_str(DeriveId::Clone).to_owned());
        }
        derives.push(derives::as_str(DeriveId::Copy).to_owned());
    }
    for selection in type_info.declarations.body_ir_newtype_derives.get(&newtype.name)? {
        if !derives.contains(selection) {
            derives.push(selection.clone());
        }
    }
    let newtype_deserialize = match checked_deserialize {
        Some(hook) => bir::NewtypeDeserialize::Checked(hook),
        None if derives.iter().any(|derive| derive == "serde::Deserialize") => bir::NewtypeDeserialize::Ordinary,
        None => bir::NewtypeDeserialize::Unselected,
    };
    let newtype_string_conversion =
        super::newtype_string_conversion::automatic_candidate(newtype, &canonical, type_info);
    Some(bir::NominalDeclaration {
        error_diagnostic: None,
        linked_layout_witness: None,
        record_package_identity: None,
        record_identity_absence: None,
        renamed_from: None,
        trait_adoptions: checked_trait_adoptions(&newtype.name, &facts.type_params, type_info),
        native_item: String::new(),
        class_inheritance: None,
        native_type_arguments: Vec::new(),
        direct_declaration_id: CompilerNodeId::declaration_at(module_identity, span),
        field_identities: vec![canonical.clone()],
        canonical,
        name: newtype.name.clone(),
        fields: vec![incan_lang::lang::conventions::NEWTYPE_TUPLE_FIELD.to_owned()],
        field_types: vec![underlying],
        owned_callable_fields: Vec::new(),
        field_public: vec![true],
        field_aliases: vec![None],
        argument_model_presence: Vec::new(),
        argument_model_signature: None,
        reflection_fields: None,
        reflection_metadata: None,
        comparison_equality: None,
        public: newtype.visibility == ast::Visibility::Public,
        has_field_defaults: false,
        field_default_body: None,
        validated_constructor: None,
        method_partial_defaults: Vec::new(),
        display_method: None,
        newtype_deserialize,
        newtype_predicates,
        newtype_string_conversion,
        derives,
        named_type_identities: std::sync::Arc::clone(parameter_types::shared_retained_type_identities(type_info)),
        type_parameters: facts.type_params.clone(),
        type_parameter_count: facts.type_params.len(),
    })
}

/// Retain each stored model field's checked metadata once. Public reflection selects from these same records via
/// the checked visibility slots. A missing checked type makes the complete table unavailable.
fn collect_field_metadata(
    fields: &[ast::Spanned<ast::FieldDecl>],
    facts: &TypeCheckInfo,
) -> Option<Vec<bir::FieldMetadata>> {
    fields
        .iter()
        .enumerate()
        .map(|(position, field)| {
            let ty = facts.declarations.model_field_types.get(&field.span)?;
            Some(bir::FieldMetadata {
                position,
                name: field.node.name.clone(),
                record_identity: crate::symbols::field_record_identity(&field.node),
                record_canonical: crate::symbols::field_record_canonical(&field.node),
                renamed_from: crate::symbols::field_renamed_from(&field.node),
                renamed_from_lifecycle: crate::symbols::field_renamed_from_lifecycle(&field.node),
                default_is_empty: crate::symbols::field_default_is_empty(&field.node),
                alias: field.node.metadata.alias.clone(),
                description: field.node.metadata.description.clone(),
                type_name: crate::symbols::field_surface_type_name(&field.node.ty.node, ty),
                has_default: field.node.default.is_some(),
            })
        })
        .collect()
}

/// Retain the checked string method, preferring an explicit declaration to the Error message fallback selected for
/// the type. Derive-only Display keeps its existing Debug rendering and has no source method identity here.
pub(super) fn checked_display_method(
    declaration: &ast::Declaration,
    type_info: &TypeCheckInfo,
) -> Option<CanonicalSymbolId> {
    let (name, methods) = match declaration {
        ast::Declaration::Model(model) => (&model.name, &model.methods),
        ast::Declaration::Class(class) => (&class.name, &class.methods),
        _ => return None,
    };
    if let Some(method) = methods.iter().find(|method| method.node.name == "__str__") {
        return type_info
            .declarations
            .method_bindings_by_span
            .get(&method.span)?
            .identity
            .clone();
    }
    type_info.error_message_display_type(name)?.identity.clone()
}

/// Retain exact source-local fieldless normal-enum declaration and unit-member facts in source order.
///
/// Only this registry reaches the direct runtime. It deliberately has no payload layouts, aliases, match facts, or
/// source-symbol lookup facility, so its existence cannot widen into general enum execution by spelling alone.
pub(in crate::body_ir) fn collect_local_fieldless_enum_declarations(
    program: &ast::Program,
    module_identity: &str,
    type_info: &TypeCheckInfo,
) -> Vec<bir::FieldlessEnumDeclaration> {
    program
        .declarations
        .iter()
        .filter_map(|declaration| {
            let ast::Declaration::Enum(enum_decl) = &declaration.node else {
                return None;
            };
            if !is_direct_replacement_fieldless_enum(enum_decl) {
                return None;
            }
            let canonical = type_info
                .declarations
                .declaration_identities
                .get(&declaration.span)?
                .clone();
            let variants = enum_decl
                .variants
                .iter()
                .map(|variant| {
                    let canonical = type_info
                        .declarations
                        .member_declaration_identities
                        .get(&variant.span)?
                        .clone();
                    Some(bir::FieldlessEnumVariantDeclaration {
                        direct_declaration_id: CompilerNodeId::declaration_at(module_identity, variant.span),
                        canonical,
                        name: variant.node.name.clone(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(bir::FieldlessEnumDeclaration {
                direct_declaration_id: CompilerNodeId::declaration_at(module_identity, declaration.span),
                canonical,
                name: enum_decl.name.clone(),
                variants,
            })
        })
        .collect()
}

/// Retain exact source-local RFC 032 value-enum declaration and canonical literal-member facts in source order.
///
/// A later direct executor receives only this Body-IR registry. It does not reopen AST/typechecker state to resolve
/// a `Name.Member` spelling, so lowering returns no record for imports, aliases, ordinary enums, or declarations
/// whose shape cannot truthfully support the generated scalar `.value()` surface.
pub(in crate::body_ir) fn collect_local_value_enum_declarations(
    program: &ast::Program,
    module_identity: &str,
    type_info: &TypeCheckInfo,
) -> Vec<bir::ValueEnumDeclaration> {
    program
        .declarations
        .iter()
        .filter_map(|declaration| {
            let ast::Declaration::Enum(enum_decl) = &declaration.node else {
                return None;
            };
            if !is_direct_replacement_value_enum(enum_decl) {
                return None;
            }
            let canonical = type_info
                .declarations
                .declaration_identities
                .get(&declaration.span)?
                .clone();
            let backing = match enum_decl.value_type.as_ref().map(|value| value.node) {
                Some(ast::ValueEnumType::Int) => bir::ValueEnumBacking::Int,
                Some(ast::ValueEnumType::Str) => bir::ValueEnumBacking::Str,
                None => return None,
            };
            let variants = enum_decl
                .variants
                .iter()
                .filter_map(|variant| {
                    let canonical = type_info
                        .declarations
                        .member_declaration_identities
                        .get(&variant.span)?
                        .clone();
                    let raw_value = match variant.node.value.as_ref().map(|value| &value.node) {
                        Some(ast::ValueEnumLiteral::Int(value)) if matches!(backing, bir::ValueEnumBacking::Int) => {
                            bir::Constant::Int(value.value)
                        }
                        Some(ast::ValueEnumLiteral::Str(value)) if matches!(backing, bir::ValueEnumBacking::Str) => {
                            bir::Constant::Str(value.clone())
                        }
                        _ => return None,
                    };
                    Some(bir::ValueEnumVariantDeclaration {
                        direct_declaration_id: CompilerNodeId::declaration_at(module_identity, variant.span),
                        canonical,
                        name: variant.node.name.clone(),
                        raw_value,
                    })
                })
                .collect::<Vec<_>>();
            (variants.len() == enum_decl.variants.len()).then(|| bir::ValueEnumDeclaration {
                direct_declaration_id: CompilerNodeId::declaration_at(module_identity, declaration.span),
                canonical,
                name: enum_decl.name.clone(),
                backing,
                variants,
            })
        })
        .collect()
}

/// Retain physical source trait owners so consumers can validate their default-method bodies.
pub(in crate::body_ir) fn collect_local_trait_declarations(
    program: &ast::Program,
    type_info: &TypeCheckInfo,
) -> Vec<CanonicalSymbolId> {
    program
        .declarations
        .iter()
        .filter_map(|declaration| {
            if !matches!(declaration.node, ast::Declaration::Trait(_)) {
                return None;
            }
            type_info
                .declarations
                .declaration_identities
                .get(&declaration.span)
                .cloned()
        })
        .collect()
}
