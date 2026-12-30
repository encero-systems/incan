//! Exhaustive adapters for private native declaration tables; public reusable Plan codecs stay unchanged.
//!
//! Capture copies only the borrowed declaration metadata into its owning Incan DTOs once. No function or staged
//! product is read, and restore moves those fields into their native owners without a second representation.
//! Every capture destructures its source without a rest pattern so a newly added source field requires a decision.

use crate::plan::{
    Carrier, EnumDeclaration, EnumVariant, FallibleIteratorMethods, GenericEnumDeclaration, GenericEnumVariant,
    GenericLayoutField, GenericModelDeclaration, IteratorMethods, ModelDeclaration, NativeTraitAdoption,
    NativeTraitMethod, OpenTrait, OpenTraitField, OpenTraitImplementation, OpenTraitMethod, Plan, PlanExport,
    StaticCell, ZipCarrier,
};
use crate::records::native_handoff_fields::{
    capture_native_field_metadata, capture_native_generic_layout_type, capture_native_open_bound,
    capture_native_parameter, capture_native_source_span, restore_native_field_metadata,
    restore_native_generic_layout_type, restore_native_open_bound, restore_native_parameter,
    restore_native_source_span,
};

/// Capture every Plan table field once; executable functions never enter this private model.
pub fn capture_native_declaration_tables(value: &Plan) -> Result<internal_models::NativeDeclarationTables, String> {
    let Plan {
        functions,
        enums,
        models,
        externals,
        span,
        statics,
        exports,
        tests,
        zip_carriers,
        programs,
        generic_models,
        generic_enums,
        open_traits,
    } = value;
    if !functions.is_empty() {
        return Err("native declaration tables contain executable functions; separate their products".into());
    }
    Ok(internal_models::NativeDeclarationTables {
        enums: enums
            .iter()
            .map(capture_enum_declaration)
            .collect::<Result<_, String>>()?,
        models: models
            .iter()
            .map(capture_model_declaration)
            .collect::<Result<_, String>>()?,
        externals: externals
            .iter()
            .map(crate::capture_native_external_function)
            .collect::<Result<_, String>>()?,
        span: capture_native_source_span(span)?,
        statics: statics.iter().map(capture_static_cell).collect::<Result<_, String>>()?,
        exports: exports.iter().map(capture_plan_export).collect::<Result<_, String>>()?,
        tests: tests.clone(),
        zip_carriers: zip_carriers
            .iter()
            .map(capture_zip_carrier)
            .collect::<Result<_, String>>()?,
        programs: programs.clone(),
        generic_models: generic_models
            .iter()
            .map(capture_generic_model_declaration)
            .collect::<Result<_, String>>()?,
        generic_enums: generic_enums
            .iter()
            .map(capture_generic_enum_declaration)
            .collect::<Result<_, String>>()?,
        open_traits: open_traits
            .iter()
            .map(capture_open_trait)
            .collect::<Result<_, String>>()?,
    })
}

/// Move admitted Plan tables into their native owner, sharing one path allocation per source file within this restore.
/// An enclosing decode lends its existing path scope; otherwise the temporary interner ends with this operation.
pub fn restore_native_declaration_tables(value: internal_models::NativeDeclarationTables) -> Result<Plan, String> {
    crate::span_file::with_decoded_span_files(|| {
        Ok(Plan {
            enums: value
                .enums
                .into_iter()
                .map(restore_enum_declaration)
                .collect::<Result<_, String>>()?,
            models: value
                .models
                .into_iter()
                .map(restore_model_declaration)
                .collect::<Result<_, String>>()?,
            externals: value
                .externals
                .into_iter()
                .map(crate::restore_native_external_function)
                .collect::<Result<_, String>>()?,
            span: restore_native_source_span(value.span)?,
            statics: value
                .statics
                .into_iter()
                .map(restore_static_cell)
                .collect::<Result<_, String>>()?,
            exports: value
                .exports
                .into_iter()
                .map(restore_plan_export)
                .collect::<Result<_, String>>()?,
            tests: value.tests,
            zip_carriers: value
                .zip_carriers
                .into_iter()
                .map(restore_zip_carrier)
                .collect::<Result<_, String>>()?,
            programs: value.programs,
            generic_models: value
                .generic_models
                .into_iter()
                .map(restore_generic_model_declaration)
                .collect::<Result<_, String>>()?,
            generic_enums: value
                .generic_enums
                .into_iter()
                .map(restore_generic_enum_declaration)
                .collect::<Result<_, String>>()?,
            open_traits: value
                .open_traits
                .into_iter()
                .map(restore_open_trait)
                .collect::<Result<_, String>>()?,
            functions: Vec::new(),
        })
    })
}

/// Capture every OpenTrait table field once; executable functions never enter this private model.
pub fn capture_open_trait(value: &OpenTrait) -> Result<internal_models::NativeTableOpenTrait, String> {
    let OpenTrait {
        name,
        parameters,
        supertraits,
        methods,
        fields,
        implementations,
    } = value;
    Ok(internal_models::NativeTableOpenTrait {
        name: name.clone(),
        parameters: parameters.clone(),
        supertraits: supertraits
            .iter()
            .map(capture_native_open_bound)
            .collect::<Result<_, String>>()?,
        methods: methods
            .iter()
            .map(capture_open_trait_method)
            .collect::<Result<_, String>>()?,
        fields: fields
            .iter()
            .map(capture_open_trait_field)
            .collect::<Result<_, String>>()?,
        implementations: implementations
            .iter()
            .map(capture_open_trait_implementation)
            .collect::<Result<_, String>>()?,
    })
}

/// Move each admitted OpenTrait table into its native owner, without inference or payload reads.
pub fn restore_open_trait(value: internal_models::NativeTableOpenTrait) -> Result<OpenTrait, String> {
    Ok(OpenTrait {
        name: value.name,
        parameters: value.parameters,
        supertraits: value
            .supertraits
            .into_iter()
            .map(restore_native_open_bound)
            .collect::<Result<_, String>>()?,
        methods: value
            .methods
            .into_iter()
            .map(restore_open_trait_method)
            .collect::<Result<_, String>>()?,
        fields: value
            .fields
            .into_iter()
            .map(restore_open_trait_field)
            .collect::<Result<_, String>>()?,
        implementations: value
            .implementations
            .into_iter()
            .map(restore_open_trait_implementation)
            .collect::<Result<_, String>>()?,
    })
}

/// Capture every OpenTraitField table field once; executable functions never enter this private model.
pub fn capture_open_trait_field(value: &OpenTraitField) -> Result<internal_models::NativeTableOpenTraitField, String> {
    let OpenTraitField { name, ty } = value;
    Ok(internal_models::NativeTableOpenTraitField {
        name: name.clone(),
        ty: capture_native_generic_layout_type(ty)?,
    })
}

/// Move each admitted OpenTraitField table into its native owner, without inference or payload reads.
pub fn restore_open_trait_field(value: internal_models::NativeTableOpenTraitField) -> Result<OpenTraitField, String> {
    Ok(OpenTraitField {
        name: value.name,
        ty: restore_native_generic_layout_type(value.ty)?,
    })
}

/// Capture every OpenTraitMethod table field once; executable functions never enter this private model.
pub fn capture_open_trait_method(
    value: &OpenTraitMethod,
) -> Result<internal_models::NativeTableOpenTraitMethod, String> {
    let OpenTraitMethod {
        name,
        receiver,
        inputs,
        output,
        default_body,
    } = value;
    Ok(internal_models::NativeTableOpenTraitMethod {
        name: name.clone(),
        receiver: receiver.clone(),
        inputs: inputs
            .iter()
            .map(capture_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
        output: capture_native_generic_layout_type(output)?,
        default_body: default_body.clone(),
    })
}

/// Move each admitted OpenTraitMethod table into its native owner, without inference or payload reads.
pub fn restore_open_trait_method(
    value: internal_models::NativeTableOpenTraitMethod,
) -> Result<OpenTraitMethod, String> {
    Ok(OpenTraitMethod {
        name: value.name,
        receiver: value.receiver,
        inputs: value
            .inputs
            .into_iter()
            .map(restore_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
        output: restore_native_generic_layout_type(value.output)?,
        default_body: value.default_body,
    })
}

/// Capture every OpenTraitImplementation table field once; executable functions never enter this private model.
pub fn capture_open_trait_implementation(
    value: &OpenTraitImplementation,
) -> Result<internal_models::NativeTableOpenTraitImplementation, String> {
    let OpenTraitImplementation {
        owner,
        arguments,
        methods,
        fields,
    } = value;
    Ok(internal_models::NativeTableOpenTraitImplementation {
        owner: capture_native_generic_layout_type(owner)?,
        arguments: arguments
            .iter()
            .map(capture_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
        methods: methods.clone(),
        fields: fields.clone(),
    })
}

/// Move each admitted OpenTraitImplementation table into its native owner, without inference or payload reads.
pub fn restore_open_trait_implementation(
    value: internal_models::NativeTableOpenTraitImplementation,
) -> Result<OpenTraitImplementation, String> {
    Ok(OpenTraitImplementation {
        owner: restore_native_generic_layout_type(value.owner)?,
        arguments: value
            .arguments
            .into_iter()
            .map(restore_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
        methods: value.methods,
        fields: value.fields,
    })
}

/// Capture every GenericLayoutField table field once; executable functions never enter this private model.
pub fn capture_generic_layout_field(
    value: &GenericLayoutField,
) -> Result<internal_models::NativeTableGenericLayoutField, String> {
    let GenericLayoutField { name, ty, public } = value;
    Ok(internal_models::NativeTableGenericLayoutField {
        name: name.clone(),
        ty: capture_native_generic_layout_type(ty)?,
        public: *public,
    })
}

/// Move each admitted GenericLayoutField table into its native owner, without inference or payload reads.
pub fn restore_generic_layout_field(
    value: internal_models::NativeTableGenericLayoutField,
) -> Result<GenericLayoutField, String> {
    Ok(GenericLayoutField {
        name: value.name,
        ty: restore_native_generic_layout_type(value.ty)?,
        public: value.public,
    })
}

/// Capture every GenericModelDeclaration table field once; executable functions never enter this private model.
pub fn capture_generic_model_declaration(
    value: &GenericModelDeclaration,
) -> Result<internal_models::NativeTableGenericModelDeclaration, String> {
    let GenericModelDeclaration {
        name,
        source_name,
        parameters,
        fields,
        derives,
        span,
    } = value;
    Ok(internal_models::NativeTableGenericModelDeclaration {
        name: name.clone(),
        source_name: source_name.clone(),
        parameters: parameters.clone(),
        fields: fields
            .iter()
            .map(capture_generic_layout_field)
            .collect::<Result<_, String>>()?,
        derives: derives.clone(),
        span: capture_native_source_span(span)?,
    })
}

/// Move each admitted GenericModelDeclaration table into its native owner, without inference or payload reads.
pub fn restore_generic_model_declaration(
    value: internal_models::NativeTableGenericModelDeclaration,
) -> Result<GenericModelDeclaration, String> {
    Ok(GenericModelDeclaration {
        name: value.name,
        source_name: value.source_name,
        parameters: value.parameters,
        fields: value
            .fields
            .into_iter()
            .map(restore_generic_layout_field)
            .collect::<Result<_, String>>()?,
        derives: value.derives,
        span: restore_native_source_span(value.span)?,
    })
}

/// Capture every GenericEnumVariant table field once; executable functions never enter this private model.
pub fn capture_generic_enum_variant(
    value: &GenericEnumVariant,
) -> Result<internal_models::NativeTableGenericEnumVariant, String> {
    let GenericEnumVariant { name, fields } = value;
    Ok(internal_models::NativeTableGenericEnumVariant {
        name: name.clone(),
        fields: fields
            .iter()
            .map(capture_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
    })
}

/// Move each admitted GenericEnumVariant table into its native owner, without inference or payload reads.
pub fn restore_generic_enum_variant(
    value: internal_models::NativeTableGenericEnumVariant,
) -> Result<GenericEnumVariant, String> {
    Ok(GenericEnumVariant {
        name: value.name,
        fields: value
            .fields
            .into_iter()
            .map(restore_native_generic_layout_type)
            .collect::<Result<_, String>>()?,
    })
}

/// Capture every GenericEnumDeclaration table field once; executable functions never enter this private model.
pub fn capture_generic_enum_declaration(
    value: &GenericEnumDeclaration,
) -> Result<internal_models::NativeTableGenericEnumDeclaration, String> {
    let GenericEnumDeclaration {
        name,
        parameters,
        variants,
        derives,
        span,
    } = value;
    Ok(internal_models::NativeTableGenericEnumDeclaration {
        name: name.clone(),
        parameters: parameters.clone(),
        variants: variants
            .iter()
            .map(capture_generic_enum_variant)
            .collect::<Result<_, String>>()?,
        derives: derives.clone(),
        span: capture_native_source_span(span)?,
    })
}

/// Move each admitted GenericEnumDeclaration table into its native owner, without inference or payload reads.
pub fn restore_generic_enum_declaration(
    value: internal_models::NativeTableGenericEnumDeclaration,
) -> Result<GenericEnumDeclaration, String> {
    Ok(GenericEnumDeclaration {
        name: value.name,
        parameters: value.parameters,
        variants: value
            .variants
            .into_iter()
            .map(restore_generic_enum_variant)
            .collect::<Result<_, String>>()?,
        derives: value.derives,
        span: restore_native_source_span(value.span)?,
    })
}

/// Capture every ZipCarrier table field once; executable functions never enter this private model.
pub fn capture_zip_carrier(value: &ZipCarrier) -> Result<internal_models::NativeTableZipCarrier, String> {
    let ZipCarrier { left, right, target } = value;
    Ok(internal_models::NativeTableZipCarrier {
        left: crate::capture_native_tuple_element(left)?,
        right: crate::capture_native_tuple_element(right)?,
        target: crate::capture_native_type(target)?,
    })
}

/// Move each admitted ZipCarrier table into its native owner, without inference or payload reads.
pub fn restore_zip_carrier(value: internal_models::NativeTableZipCarrier) -> Result<ZipCarrier, String> {
    Ok(ZipCarrier {
        left: crate::restore_native_tuple_element(value.left)?,
        right: crate::restore_native_tuple_element(value.right)?,
        target: crate::restore_native_type(value.target)?,
    })
}

/// Capture native export names and paths; the compilation-local publication witness stays outside this transport.
pub fn capture_plan_export(value: &PlanExport) -> Result<internal_models::NativeTablePlanExport, String> {
    // Publication placement is intentionally excluded from the native export transport.
    let PlanExport {
        name,
        path,
        declaration: _,
    } = value;
    Ok(internal_models::NativeTablePlanExport {
        name: name.clone(),
        path: path.clone(),
    })
}

/// Move each admitted PlanExport table into its native owner, without inference or payload reads.
pub fn restore_plan_export(value: internal_models::NativeTablePlanExport) -> Result<PlanExport, String> {
    Ok(PlanExport {
        name: value.name,
        path: value.path,
        // This current-compilation publication witness was intentionally skipped by the preceding transport.
        declaration: None,
    })
}

/// Capture every StaticCell table field once; executable functions never enter this private model.
pub fn capture_static_cell(value: &StaticCell) -> Result<internal_models::NativeTableStaticCell, String> {
    let StaticCell {
        slot,
        ty,
        initializer,
        span,
        module_completion,
    } = value;
    Ok(internal_models::NativeTableStaticCell {
        slot: *slot,
        ty: crate::capture_native_type(ty)?,
        initializer: initializer.clone(),
        span: capture_native_source_span(span)?,
        module_completion: *module_completion,
    })
}

/// Move each admitted StaticCell table into its native owner, without inference or payload reads.
pub fn restore_static_cell(value: internal_models::NativeTableStaticCell) -> Result<StaticCell, String> {
    Ok(StaticCell {
        slot: value.slot,
        ty: crate::restore_native_type(value.ty)?,
        initializer: value.initializer,
        span: restore_native_source_span(value.span)?,
        module_completion: value.module_completion,
    })
}

/// Capture every IteratorMethods table field once; executable functions never enter this private model.
pub fn capture_iterator_methods(
    value: &IteratorMethods,
) -> Result<internal_models::NativeTableIteratorMethods, String> {
    let IteratorMethods { item, next } = value;
    Ok(internal_models::NativeTableIteratorMethods {
        item: crate::capture_native_type(item)?,
        next: next.clone(),
    })
}

/// Move each admitted IteratorMethods table into its native owner, without inference or payload reads.
pub fn restore_iterator_methods(value: internal_models::NativeTableIteratorMethods) -> Result<IteratorMethods, String> {
    Ok(IteratorMethods {
        item: crate::restore_native_type(value.item)?,
        next: value.next,
    })
}

/// Capture every FallibleIteratorMethods table field once; executable functions never enter this private model.
pub fn capture_fallible_iterator_methods(
    value: &FallibleIteratorMethods,
) -> Result<internal_models::NativeTableFallibleIteratorMethods, String> {
    let FallibleIteratorMethods { item, error, next } = value;
    Ok(internal_models::NativeTableFallibleIteratorMethods {
        item: crate::capture_native_type(item)?,
        error: crate::capture_native_type(error)?,
        next: next.clone(),
    })
}

/// Move each admitted FallibleIteratorMethods table into its native owner, without inference or payload reads.
pub fn restore_fallible_iterator_methods(
    value: internal_models::NativeTableFallibleIteratorMethods,
) -> Result<FallibleIteratorMethods, String> {
    Ok(FallibleIteratorMethods {
        item: crate::restore_native_type(value.item)?,
        error: crate::restore_native_type(value.error)?,
        next: value.next,
    })
}

/// Capture every NativeTraitMethod table field once; executable functions never enter this private model.
pub fn capture_native_trait_method(
    value: &NativeTraitMethod,
) -> Result<internal_models::NativeTableNativeTraitMethod, String> {
    let NativeTraitMethod { name, function } = value;
    Ok(internal_models::NativeTableNativeTraitMethod {
        name: name.clone(),
        function: function.clone(),
    })
}

/// Move each admitted NativeTraitMethod table into its native owner, without inference or payload reads.
pub fn restore_native_trait_method(
    value: internal_models::NativeTableNativeTraitMethod,
) -> Result<NativeTraitMethod, String> {
    Ok(NativeTraitMethod {
        name: value.name,
        function: value.function,
    })
}

/// Capture every NativeTraitAdoption table field once; executable functions never enter this private model.
pub fn capture_native_trait_adoption(
    value: &NativeTraitAdoption,
) -> Result<internal_models::NativeTableNativeTraitAdoption, String> {
    let NativeTraitAdoption { path, methods } = value;
    Ok(internal_models::NativeTableNativeTraitAdoption {
        path: path.clone(),
        methods: methods
            .iter()
            .map(capture_native_trait_method)
            .collect::<Result<_, String>>()?,
    })
}

/// Move each admitted NativeTraitAdoption table into its native owner, without inference or payload reads.
pub fn restore_native_trait_adoption(
    value: internal_models::NativeTableNativeTraitAdoption,
) -> Result<NativeTraitAdoption, String> {
    Ok(NativeTraitAdoption {
        path: value.path,
        methods: value
            .methods
            .into_iter()
            .map(restore_native_trait_method)
            .collect::<Result<_, String>>()?,
    })
}

/// Capture every ModelDeclaration table field once; executable functions never enter this private model.
pub fn capture_model_declaration(
    value: &ModelDeclaration,
) -> Result<internal_models::NativeTableModelDeclaration, String> {
    let ModelDeclaration {
        name,
        public,
        fields,
        field_public,
        derives,
        span,
        view_lifetime_count,
        source_name,
        library_item,
        library_type_arguments,
        field_serde_names,
        checked_deserialize,
        reflection_metadata,
        field_metadata_carrier,
        comparison_methods,
        fallible_iterator,
        iterator,
        callable_method,
        callable_signature,
        string_conversion_root,
        string_conversion_trait,
        native_trait_adoptions,
        unavailable_native_fields,
    } = value;
    Ok(internal_models::NativeTableModelDeclaration {
        name: name.clone(),
        public: *public,
        fields: fields
            .iter()
            .map(capture_native_parameter)
            .collect::<Result<_, String>>()?,
        field_public: field_public.clone(),
        derives: derives.clone(),
        span: capture_native_source_span(span)?,
        view_lifetime_count: *view_lifetime_count,
        source_name: source_name.clone(),
        library_item: library_item.clone(),
        library_type_arguments: library_type_arguments
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
        field_serde_names: field_serde_names.clone(),
        checked_deserialize: checked_deserialize.clone(),
        reflection_metadata: reflection_metadata
            .as_ref()
            .map(|item| {
                item.iter()
                    .map(capture_native_field_metadata)
                    .collect::<Result<_, String>>()
            })
            .transpose()?,
        field_metadata_carrier: *field_metadata_carrier,
        comparison_methods: comparison_methods.clone(),
        fallible_iterator: fallible_iterator
            .as_ref()
            .map(capture_fallible_iterator_methods)
            .transpose()?,
        iterator: iterator.as_ref().map(capture_iterator_methods).transpose()?,
        callable_method: callable_method.clone(),
        callable_signature: callable_signature
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
        string_conversion_root: string_conversion_root.clone(),
        string_conversion_trait: string_conversion_trait.clone(),
        native_trait_adoptions: native_trait_adoptions
            .iter()
            .map(capture_native_trait_adoption)
            .collect::<Result<_, String>>()?,
        unavailable_native_fields: unavailable_native_fields.clone(),
    })
}

/// Move each admitted ModelDeclaration table into its native owner, without inference or payload reads.
pub fn restore_model_declaration(
    value: internal_models::NativeTableModelDeclaration,
) -> Result<ModelDeclaration, String> {
    Ok(ModelDeclaration {
        name: value.name,
        public: value.public,
        fields: value
            .fields
            .into_iter()
            .map(restore_native_parameter)
            .collect::<Result<_, String>>()?,
        field_public: value.field_public,
        derives: value.derives,
        span: restore_native_source_span(value.span)?,
        view_lifetime_count: value.view_lifetime_count,
        source_name: value.source_name,
        library_item: value.library_item,
        library_type_arguments: value
            .library_type_arguments
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
        field_serde_names: value.field_serde_names,
        checked_deserialize: value.checked_deserialize,
        reflection_metadata: value
            .reflection_metadata
            .map(|item| {
                item.into_iter()
                    .map(restore_native_field_metadata)
                    .collect::<Result<_, String>>()
            })
            .transpose()?,
        field_metadata_carrier: value.field_metadata_carrier,
        comparison_methods: value.comparison_methods,
        fallible_iterator: value
            .fallible_iterator
            .map(restore_fallible_iterator_methods)
            .transpose()?,
        iterator: value.iterator.map(restore_iterator_methods).transpose()?,
        callable_method: value.callable_method,
        callable_signature: value
            .callable_signature
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
        string_conversion_root: value.string_conversion_root,
        string_conversion_trait: value.string_conversion_trait,
        native_trait_adoptions: value
            .native_trait_adoptions
            .into_iter()
            .map(restore_native_trait_adoption)
            .collect::<Result<_, String>>()?,
        unavailable_native_fields: value.unavailable_native_fields,
    })
}

/// Capture every EnumDeclaration table field once; executable functions never enter this private model.
pub fn capture_enum_declaration(
    value: &EnumDeclaration,
) -> Result<internal_models::NativeTableEnumDeclaration, String> {
    let EnumDeclaration {
        name,
        public,
        variants,
        derives,
        span,
        view_lifetime_count,
        carrier,
        semantic_key,
        source_type,
        member_debug,
        library_item,
        library_type_arguments,
        raw_kind,
        raw_values,
        comparison_methods,
        closure_items,
    } = value;
    Ok(internal_models::NativeTableEnumDeclaration {
        name: name.clone(),
        public: *public,
        variants: variants
            .iter()
            .map(capture_enum_variant)
            .collect::<Result<_, String>>()?,
        derives: derives.clone(),
        span: capture_native_source_span(span)?,
        view_lifetime_count: *view_lifetime_count,
        carrier: capture_carrier(carrier)?,
        semantic_key: semantic_key
            .as_ref()
            .map(crate::capture_native_checked_type)
            .transpose()?,
        source_type: source_type.clone(),
        member_debug: *member_debug,
        library_item: library_item.clone(),
        library_type_arguments: library_type_arguments
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
        raw_kind: raw_kind.clone(),
        raw_values: raw_values.clone(),
        comparison_methods: comparison_methods.clone(),
        closure_items: closure_items.clone(),
    })
}

/// Move each admitted EnumDeclaration table into its native owner, without inference or payload reads.
pub fn restore_enum_declaration(value: internal_models::NativeTableEnumDeclaration) -> Result<EnumDeclaration, String> {
    Ok(EnumDeclaration {
        name: value.name,
        public: value.public,
        variants: value
            .variants
            .into_iter()
            .map(restore_enum_variant)
            .collect::<Result<_, String>>()?,
        derives: value.derives,
        span: restore_native_source_span(value.span)?,
        view_lifetime_count: value.view_lifetime_count,
        carrier: restore_carrier(value.carrier)?,
        semantic_key: value.semantic_key.map(crate::restore_native_checked_type).transpose()?,
        source_type: value.source_type,
        member_debug: value.member_debug,
        library_item: value.library_item,
        library_type_arguments: value
            .library_type_arguments
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
        raw_kind: value.raw_kind,
        raw_values: value.raw_values,
        comparison_methods: value.comparison_methods,
        closure_items: value.closure_items,
    })
}

/// Capture every EnumVariant table field once; executable functions never enter this private model.
pub fn capture_enum_variant(value: &EnumVariant) -> Result<internal_models::NativeTableEnumVariant, String> {
    let EnumVariant { name, fields } = value;
    Ok(internal_models::NativeTableEnumVariant {
        name: name.clone(),
        fields: fields
            .iter()
            .map(crate::capture_native_type)
            .collect::<Result<_, String>>()?,
    })
}

/// Move each admitted EnumVariant table into its native owner, without inference or payload reads.
pub fn restore_enum_variant(value: internal_models::NativeTableEnumVariant) -> Result<EnumVariant, String> {
    Ok(EnumVariant {
        name: value.name,
        fields: value
            .fields
            .into_iter()
            .map(crate::restore_native_type)
            .collect::<Result<_, String>>()?,
    })
}

/// Preserve the closed standard-carrier role without flattening it to a tag.
fn capture_carrier(value: &Carrier) -> Result<internal_models::NativeTableCarrier, String> {
    Ok(match value {
        Carrier::Declared => internal_models::NativeTableCarrier::Declared,
        Carrier::Option => internal_models::NativeTableCarrier::Option,
        Carrier::Result => internal_models::NativeTableCarrier::Result,
    })
}

/// Restore the same checked standard-carrier role.
fn restore_carrier(value: internal_models::NativeTableCarrier) -> Result<Carrier, String> {
    Ok(match value {
        internal_models::NativeTableCarrier::Declared => Carrier::Declared,
        internal_models::NativeTableCarrier::Option => Carrier::Option,
        internal_models::NativeTableCarrier::Result => Carrier::Result,
    })
}
