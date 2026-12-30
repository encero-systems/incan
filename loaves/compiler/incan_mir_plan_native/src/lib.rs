//! Plain data for native bodies, independent of rustc's internal types, and the plan records that retain it.
//!
//! The plan types are what lowering produces and the rustc adapter consumes. Keyed function products, the native
//! interface and the layout records store them as Crumb rows of the compiler-owned native-plan profile.

// Plan and stored-shape enums keep the reference plan's unboxed alternatives, which lowering and the rustc adapter
// construct and match directly.
#![allow(clippy::large_enum_variant)]

mod body_uses;
mod debug;
mod native_checked_identity;
mod native_checked_types;
mod native_declaration_tables;
mod native_receipt_identity;
mod native_receipt_types;

pub use native_receipt_identity::{capture_native_identity, restore_native_identity};
pub use native_receipt_types::{
    capture_native_list_leaf, capture_native_numeric, capture_native_tuple_element, capture_native_type,
    restore_native_list_leaf, restore_native_numeric, restore_native_tuple_element, restore_native_type,
};

pub mod body;
pub mod carriers;
/// Select frozen key layouts that support a baked equality index.
pub mod frozen_keys;
pub mod nominal;
pub mod plan;
pub mod positions;
mod published_defaults;
pub mod record_types;
pub mod records;
pub mod shape_authority;
pub mod shape_metadata;
mod span_file;
pub mod types;
pub mod unit_cells;
mod wire;

pub use body::{
    BasicBlock, BinaryOp, Callee, CalleeKind, Constant, FieldLifecycle, FieldMetadata, FieldProjection,
    ForeignFunction, FrozenValue, Local, Operand, OperandKind, Parameter, Place, Projection, Rvalue, RvalueKind,
    Statement, StatementKind, Terminator, TerminatorKind, UnaryOp, Unwind, assign, block, copy, integer, place,
};
pub use body_uses::NativeBodyUse;
pub use carriers::{
    fold_carrier_positions, fold_function_slots, fold_inventories, fold_native_callee, fold_native_frame,
    fold_native_product, fold_native_type,
};
pub use nominal::{
    CARRIER_BASE, NominalKind, NominalReference, NominalRemap, ProductNominal, UnitNominals, carrier_index,
    carrier_position, describe_nominals, is_carrier_index, resolve_nominals, unit_nominals, unresolved_nominal,
};
pub use plan::{
    AttributeArgument, AttributeValue, Carrier, EnumDeclaration, EnumVariant, ExternalFunction, ExternalLoanContract,
    FallibleIteratorMethods, Function, FunctionSlot, GenericEnumDeclaration, GenericEnumVariant, GenericLayoutField,
    GenericLayoutType, GenericLoan, GenericModelDeclaration, IteratorMethods, ModelDeclaration, NativeAttribute,
    NativeTraitAdoption, NativeTraitMethod, OpenBound, OpenForwarder, OpenOwner, OpenParameter, OpenTrait,
    OpenTraitField, OpenTraitImplementation, OpenTraitMethod, Plan, PlanExport, PositionedFunction, StaticCell,
    ZipCarrier, semantic_type_matches,
};
pub use positions::{PositionChange, WirePositions};
pub use records::codec::{decode_record_plan, encode_entry_binding, encode_record_plan, restore_record_plan};
pub use records::frame_headers::{encode_frame_headers, read_frame_headers};
pub use records::frame_requests::{
    DeclaredContentRecord, DeclaredContentSupplierRecord, FrameRequestRecord, decode_declared_content,
    decode_frame_request, encode_declared_content_native, encode_declared_content_supplier,
};
pub use records::function::{
    NamedProduct, PlacedRecord, ProductParts, RestoreApplicability, RestoredSlot, borrowed_product_nominals,
    decode_frames, decode_product, decode_product_parts, decode_runtime, decode_scalar, encode_borrowed_product,
    encode_product, encode_runtime, encode_scalar, native_crate, place_mapped_product_record, place_product_record,
    product_frame_names, product_identities, product_nominals, restore_named_product, transform_product_positions,
    valid_ordinal_product,
};
pub use records::interface_parts::{
    INTERFACE_PART_SUFFIX, INTERFACE_PARTS, InterfaceParts, decode_interface_module, encode_interface_module,
    encode_interface_module_from, interface_module_id, interface_module_positions, interface_modules,
    valid_interface_digest,
};
pub use records::layout::{
    CallableDefaultInstanceRecord, CallableDefaultSourceRecord, decode_callable_default_instance,
    decode_checked_layout, decode_enums, decode_instance_request, decode_models, decode_zip_carriers,
    encode_callable_default_instance, encode_checked_layout, encode_enums, encode_instance_request, encode_models,
    encode_zip_carriers,
};
pub use records::lowering_events::{
    ADMITTED_DEFINITIONS, AdmittedDefinition, AdmittedFunction, AdmittedModule, AdmittedPlacement, EventPosition,
    EventReference, INTERFACE_REPORT, LoweringEvent, LoweringRefusal, NATIVE_DEFINITIONS, NativeInterface,
    PositionedEvent, RequestModuleNote, admitted_definitions_filename, bind_module_placement,
    decode_admitted_definitions, decode_lowering_event, decode_lowering_refusal, decode_module_note,
    decode_native_interface, decode_request_module_note, encode_admitted_definitions,
    encode_evaluated_lowering_refusal, encode_lowering_event, encode_lowering_refusal, encode_module_note,
    encode_module_placement, encode_native_interface, lowering_refusal_evidence, native_interface_filename,
    native_interface_plan_is_empty, open_lowering_event, open_positioned_event, place_admitted_event, placed_admission,
    projected_definition, take_lowering_event,
};
pub use records::plan_function::{
    CHECKED_MEMBER_INSTANCE, LoweringDemands, PlanFunctionRecord, decode_plan_function_record, encode_entry_record,
    encode_lowering_demand, encode_plan_function_record, open_plan_function_record, plan_function_digest,
    take_plan_function_record, verify_entry_record,
};
pub use records::plan_module::{
    ADMITTED_MODULE_NOTE, CompactAdmissionPin, MAX_PLAN_MODULE_SELECTION_BYTES, PARTIAL_MODULE_NOTE,
    PLAN_MODULE_FAMILY, PLAN_MODULE_PAGE, PLAN_MODULE_REUSE_REPORT, PLAN_MODULE_SELECTION_PAGE, POSITIONED_MODULE_PAGE,
    PlanModuleFunction, PlanModuleMember, PlanModuleSelectionRecord, PlanModuleValue, PlanSelectedModule,
    PlanSelectionScope, REPOSITION_MODULE_PAGE, WHOLE_ADMISSION_SELECTOR, WholeModuleAdmission, compact_admission_pin,
    decode_plan_module, decode_plan_module_selection, decode_staged_plan_module_selection,
    decode_whole_module_admission, encode_plan_module, encode_plan_module_with_reuse, encode_whole_module_admission,
    read_plan_module_directory, read_plan_module_reuse, read_plan_module_selection, read_positioned_plan_members,
};
pub use records::plan_module_reuse::{PlanModuleReference, PlanModuleReuse, PlanModuleReuseMember};
pub use records::unit_interface::UnitTable;
pub use shape_metadata::{ShapeDeclaration, ShapeText, ShapeTextNode, ShapeVariant, SharedShape, StoredShape};
pub use span_file::{SpanFile, logical_span_path, with_logical_span_paths};
pub use types::{
    ListLeaf, OPEN_CARRIER_PREFIX, PlanType, SharedPlanValue, SizedNumeric, SourceSpan, TupleElement, ZipElement,
    callable_contains_loan, list_leaf_type, range_field_types, sized_plan_type, source_span, tuple_element_type,
};
pub use types::{native_coordinate, with_native_positions};

#[cfg(test)]
mod tests;

pub use records::native_handoff_fields::{
    NativeCallableFacts, NativeCallableRecord, capture_native_callable, capture_native_callee,
    capture_native_callee_kind, capture_native_external_function, capture_native_function,
    capture_native_native_attribute, decode_staged_native_product, decode_staged_native_product_view,
    decode_staged_retained_frame, encode_staged_native_product, encode_staged_retained_frame, restore_native_callable,
    restore_native_callee, restore_native_callee_kind, restore_native_external_function, restore_native_function,
    restore_native_native_attribute, restore_native_source_span, staged_native_product_schema,
};

pub use records::native_handoff_fields::{
    capture_native_foreign_function, capture_native_stored_shape, restore_native_foreign_function,
    restore_native_stored_shape,
};

pub use native_checked_types::{capture_native_checked_type, restore_native_checked_type};
pub use native_declaration_tables::{capture_native_declaration_tables, restore_native_declaration_tables};

pub use records::native_handoff_fields::{
    capture_native_callable_with_callees, capture_native_function_with_callees, capture_native_shape_authority,
    capture_native_shape_callee, restore_native_callable_with_callees, restore_native_function_with_callees,
    restore_native_shape_authority, restore_native_shape_callee,
};
