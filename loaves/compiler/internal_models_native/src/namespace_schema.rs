//! Crumb descriptions of the compiler-owned editable namespace declaration closure.
//!
//! Translated mechanically from the reference module's generated descriptions; field order, identities and
//! storage spellings are unchanged.

use crate::crumb_rows::{ModelField, model_description};
use crate::plan_wire_rows::{enum_schema, variant_schema};
use internal_models_bindings::Description;

pub const NAMESPACE_SCHEMA: &[u8] = b"\xdf\x0a\xd6\xe4\x38\x80";
pub const NAMESPACE_MODULE_NAME: &[u8] = b"\x2c\x96\x84\xb9\x61\xb6";
pub const NAMESPACE_MODULE_PATH: &[u8] = b"\x81\x51\x94\x99\x5b\xb8";
/// Typed declaration inputs retained only by source namespace records.
pub(crate) const PUBLICATION_INPUTS: &[u8] = b"\x30\x95\x0c\x63\xc8\xa0";
/// The stable data model shared by editable and published checked declarations.
pub(crate) const API_DECLARATION_STORAGE: &str = "enum@9708428a03cc";
/// The additional variant in the checked namespace's callable signature dictionary.
pub(crate) const SIGNATURE_PARAM: u64 = 0xd6ef_b2b6_32b2;

const CANONICAL_ORIGIN: &[u8] = b"\x18\x1f\xdd\x46\xfc\x4a";
const MODULE_ORIGIN: &[u8] = b"\xf1\x48\x22\x4a\xe4\x4f";
const MODULE_ORIGIN_PATH: &[u8] = b"\xcc\x1d\x0d\xe5\xa7\x73";
const CANONICAL_DECLARATION_NAME: &[u8] = b"\xd6\x3b\xda\xbe\x07\xa6";
const CANONICAL_DECLARATION_SPAN: &[u8] = b"\xbb\xf0\x73\xbf\x62\xdc";
const CANONICAL_SPAN_START: &[u8] = b"\xa2\xf1\xbb\x14\xfa\xae";

#[path = "namespace_schema/checked_namespace.rs"]
mod checked_namespace;
pub(crate) use checked_namespace::checked_namespace_interface_description;

#[path = "namespace_schema/publication.rs"]
mod publication;
#[path = "namespace_schema/publication_inputs.rs"]
mod publication_inputs;

include!("namespace_schema/shapes_access_mode_to_primitive_type.rs");
include!("namespace_schema/shapes_incan_type_to_type_ref.rs");

/// Selectors of the canonical fields the executable layout reader projects.
#[derive(Clone, Debug)]
pub struct CanonicalLayoutSelectors {
    /// The origin field of a canonical symbol.
    pub origin: Vec<u8>,
    /// The module-owned alternative of a canonical origin.
    pub module_origin: Vec<u8>,
    /// The authored path in a module origin.
    pub module_path: Vec<u8>,
    /// The name of a canonical declaration.
    pub name: Vec<u8>,
    /// The checked source span of a canonical declaration.
    pub span: Vec<u8>,
    /// The first source byte of the span.
    pub start: Vec<u8>,
}

/// Prepare one owned selector group from the checked namespace's canonical schema definitions.
pub fn canonical_layout_selectors() -> CanonicalLayoutSelectors {
    CanonicalLayoutSelectors {
        origin: CANONICAL_ORIGIN.to_vec(),
        module_origin: MODULE_ORIGIN.to_vec(),
        module_path: MODULE_ORIGIN_PATH.to_vec(),
        name: CANONICAL_DECLARATION_NAME.to_vec(),
        span: CANONICAL_DECLARATION_SPAN.to_vec(),
        start: CANONICAL_SPAN_START.to_vec(),
    }
}

/// Return the complete reference closure for one checked identity, including its physical provenance.
pub fn canonical_symbol_descriptions() -> Vec<Description> {
    vec![
        shape_canonical_symbol_id(),
        shape_hir_source_span(),
        shape_scope_discriminant(),
        shape_semantic_source_target_kind(),
        shape_symbol_namespace(),
        shape_symbol_origin(),
    ]
}

/// Share the complete symbol and checked-type closure with graph executable rows.
pub fn executable_type_descriptions(include_declarations: bool) -> Vec<Description> {
    let mut descriptions = canonical_symbol_descriptions();
    descriptions.extend([
        shape_incan_callable_param(),
        shape_incan_callable_param_kind(),
        shape_incan_input_access(),
        shape_incan_primitive_type(),
        shape_incan_type(),
        shape_numeric_type_id(),
        shape_runtime_builtin_type(),
    ]);
    if include_declarations {
        descriptions.push(shape_lifecycle_metadata());
    }
    descriptions
}

/// Reuse checked type and docstring descriptions in the signature reflection record.
pub(crate) fn signature_reflection_type_descriptions() -> Vec<Description> {
    let mut descriptions = executable_type_descriptions(false);
    descriptions.extend([
        shape_api_docstring(),
        shape_api_docstring_entry(),
        shape_api_docstring_return(),
    ]);
    descriptions
}

/// Return every shape description of the checked namespace closure, in generated alphabetical order.
pub fn namespace_descriptions() -> Vec<Description> {
    namespace_descriptions_for_signature(true, true, true, true, true, false)
}

/// Keep the ordinary published dictionary unchanged; only signatures with property facts select its extension.
pub(crate) fn library_signature_descriptions(properties: bool) -> Vec<Description> {
    let mut descriptions = namespace_descriptions();
    if !properties {
        omit_property_facts(&mut descriptions);
    }
    descriptions
}

/// Keep dictionaries that carry no property facts independent from the checked namespace's property extension.
pub(crate) fn omit_property_facts(descriptions: &mut [Description]) {
    // These are the ApiProperty and ApiTrait positions in the alphabetical closure below.
    descriptions[18] = shape_api_property(false);
    descriptions[20] = shape_api_trait(false);
}

/// Describe stored source namespaces, including retained publication inputs and scoped package paths.
pub fn namespace_storage_descriptions() -> Vec<Description> {
    namespace_descriptions_for_signature(true, true, true, true, true, true)
}

/// Select extended descriptions only for namespaces that publish their additional facts.
/// Library and callable signatures exclude publication while sharing the base namespace shapes.
pub(crate) fn namespace_descriptions_for_signature(
    rich: bool,
    method_reads: bool,
    result_dependencies: bool,
    registries: bool,
    check_known_scalars: bool,
    publication: bool,
) -> Vec<Description> {
    let mut descriptions = vec![
        shape_access_mode(),
        shape_api_alias(),
        shape_api_callable_metadata(result_dependencies),
        shape_api_class(),
        shape_api_const(),
        shape_api_declaration(),
        shape_api_docstring(),
        shape_api_docstring_entry(),
        shape_api_docstring_return(),
        shape_api_enum(),
        shape_api_enum_variant(),
        shape_api_enum_variant_alias(),
        shape_api_function(result_dependencies),
        shape_api_method(method_reads),
        shape_api_model(),
        shape_api_newtype(),
        shape_api_partial(),
        shape_api_projected_function(),
        shape_api_property(true),
        shape_api_static(),
        shape_api_trait(true),
        shape_api_type_alias(),
        shape_canonical_identity_export(),
        shape_canonical_identity_namespace_export(),
        shape_canonical_identity_origin_export(),
        shape_canonical_identity_span_export(),
        shape_canonical_symbol_id(),
        shape_checked_api_metadata(),
        checked_namespace_interface_description(registries, publication),
        shape_decorator_arg_metadata(),
        shape_decorator_call_arg_metadata(),
        shape_decorator_dict_entry(),
        shape_decorator_metadata(),
        shape_decorator_value(),
        shape_default_value(),
        shape_enum_value_export(),
        shape_enum_value_type_export(),
        shape_field_export(),
        shape_hir_source_span(),
        shape_implementation_associated_type_export(),
        shape_implementation_trait_bound_export(),
        shape_implementation_trait_bound_origin_export(),
        shape_implementation_type_param_export(),
        shape_incan_callable_param(),
        shape_incan_callable_param_kind(),
        shape_incan_input_access(),
        shape_incan_primitive_type(),
        shape_incan_type(),
        shape_lifecycle_metadata(),
        shape_loaf_identity(),
        shape_made_private_export(),
        shape_member_visibility_export(),
        shape_namespace_compiled_type(),
        shape_namespace_member_identities(),
        shape_native_union_export(),
        shape_native_union_owner_export(),
        shape_native_union_projection(),
        shape_newtype_constraint_export(),
        shape_newtype_constraint_key_export(check_known_scalars),
        shape_nominal_type_origin_export(),
        shape_numeric_type_id(),
        shape_ownership_contract(),
        shape_ownership_export(),
        shape_ownership_mode(),
        shape_param_default_call_arg_export(),
        shape_param_default_call_signature_export(),
        shape_param_default_dict_entry_export(),
        shape_param_default_export(),
        shape_param_export(),
        shape_param_kind_export(),
        shape_partial_preset_export(),
        shape_partial_target_kind_export(),
        shape_preset_dict_entry_export(),
        shape_preset_model_field_export(),
        shape_preset_value_export(),
        shape_receiver_export(),
        shape_result_dependency(),
        shape_runtime_builtin_type(),
        shape_safe_metadata_value(),
        shape_scope_discriminant(),
        shape_semantic_source_target_kind(),
        shape_source_anchor(),
        shape_source_slot(),
        shape_stored_borrows(),
        shape_symbol_namespace(),
        shape_symbol_origin(),
        shape_type_alias_export(),
        shape_type_bound_export(),
        shape_type_component(),
        shape_type_param_export(),
    ];
    // Namespace frames alone carry a package path table. Its shapes go before the type reference, which stays last,
    // so that every other slot keeps its position.
    if publication {
        descriptions.push(shape_package_declaration_path());
        descriptions.push(shape_package_path_step());
        descriptions.extend(publication::descriptions());
        descriptions.extend(publication_inputs::descriptions());
    }
    descriptions.push(shape_type_ref(rich));
    descriptions
}

/// Dictionary slot of the checked namespace root.
pub(crate) const NAMESPACE_INTERFACE_DESCRIPTION: usize = 28;

/// Field identity of a checked namespace's public registry subject contracts.
pub(crate) const REGISTRY_SUBJECTS: u64 = 0x258fb42405b7;
/// The namespace dictionary slot for the ordered bounds of a constrained primitive.
pub(crate) const NEWTYPE_CONSTRAINT_KEY_DESCRIPTION: usize = 58;

/// Canonical bound keys that also require checking known scalar values at conversion.
pub(crate) const CHECKED_SCALAR_KEYS: [(&[u8], &str); 4] = [
    (b"\xf3\xe6\x66\x37\x8d\xbc", "CheckGe"),
    (b"\xb6\xab\x66\xb3\xbf\xdc", "CheckGt"),
    (b"\x37\xf0\x4a\x14\xff\x77", "CheckLe"),
    (b"\xcd\x6c\x30\x30\x68\x37", "CheckLt"),
];

/// Supply the extended dictionary only when a namespace publishes checked scalar bounds.
pub(crate) fn checked_scalar_key_description() -> Description {
    shape_newtype_constraint_key_export(true)
}

/// Field identity of a checked method's read-time applications.
pub(crate) const METHOD_READ_DECORATORS: u64 = 0xdd455b3cb6fd;

/// Position of the ApiMethod description in the alphabetical namespace dictionary above.
pub(crate) const API_METHOD_DESCRIPTION: usize = 13;

/// Describe the ApiMethod field extension for checked read-time decorator applications.
pub(crate) fn decorated_method_description() -> Description {
    shape_api_method(true)
}

/// Describe the one added TypeRef variant for namespaces and callable publications that use it.
pub(crate) fn rich_type_ref_description() -> Description {
    shape_type_ref(true)
}

/// Selector of a checked callable result dependency in a declaration record.
pub(crate) const CALLABLE_RESULT_DEPENDENCY: u64 = 0x9045aed7e19c;

/// Dictionary slots whose descriptions gain a callable result field when the declaration publishes a proof.
pub(crate) const API_CALLABLE_DESCRIPTION: usize = 2;
/// Dictionary slot of the checked API function description.
pub(crate) const API_FUNCTION_DESCRIPTION: usize = 12;

/// Supply the two callable declaration extensions to a reader that also admits the old descriptions.
pub(crate) fn callable_result_api_descriptions() -> [(usize, Description); 2] {
    [
        (API_CALLABLE_DESCRIPTION, shape_api_callable_metadata(true)),
        (API_FUNCTION_DESCRIPTION, shape_api_function(true)),
    ]
}

/// Describe the result proof only when at least one declaration publishes it. Unrelated checked products retain
/// their original description dictionary and canonical hash.
pub(crate) fn callable_result_description(
    identity: &[u8],
    path: &str,
    mut fields: Vec<ModelField>,
    includes_dependency: bool,
) -> Description {
    if !includes_dependency {
        return model_description(identity, path, &fields);
    }
    fields.push(ModelField::new(
        b"\x90\x45\xae\xd7\xe1\x9c",
        "result_dependency",
        "list<option<u64>>",
    ));
    crate::crumb_rows::model_description_with(identity, path, &fields, |field| {
        let absence = if field.identity == CALLABLE_RESULT_DEPENDENCY.to_be_bytes()[2..] {
            "empty"
        } else {
            "required"
        };
        crate::crumb_rows::description_field_with_absence(field, absence)
    })
}

/// The root selector of a checked namespace interface row.
pub fn namespace_root() -> Vec<u8> {
    b"\x78\xd2\xc9\xd3\x8a\xe9\x00".to_vec()
}

/// Exclude presentation facts and the library publication capsule from an imported declaration's identity.
/// Publication consumes its capsule under the exact namespace receipt; importers consume the ordinary API projection.
pub fn namespace_field_is_canonical(identity: &[u8]) -> bool {
    const NON_CANONICAL: [&[u8]; 8] = [
        b"\x6e\x50\xd9\x8d\x24\x31",
        b"\xf7\xea\x2f\x6a\xdd\xd6",
        b"\xa2\xf1\xbb\x14\xfa\xae",
        b"\xe6\xb7\xae\xff\x05\xe2",
        b"\x3d\xc8\x21\x69\x55\x71",
        b"\xb9\x20\xe3\x7e\x0f\xfb",
        // Publication consumes the capsule, while imported interfaces read the ordinary declaration projection.
        b"\x3f\x66\x20\x04\xcb\x46",
        PUBLICATION_INPUTS,
    ];
    !NON_CANONICAL.contains(&identity)
}

/// Complete typed dictionary of a library's namespace contribution, without enlarging ordinary namespace frames.
pub(crate) fn publication_descriptions() -> Vec<Description> {
    let mut descriptions = namespace_descriptions();
    descriptions.extend(publication::descriptions());
    descriptions
}
