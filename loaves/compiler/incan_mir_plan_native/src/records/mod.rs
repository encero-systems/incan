//! Plan records: keyed function products, layouts, checked carrier types, instance requests and the native
//! interface of the compiler-owned native-plan profile. Positioned modules share fields within each published part.

pub mod body;
pub mod codec;
pub mod frame_headers;
pub(crate) mod frame_requests;
pub mod function;
pub(crate) mod interface_parts;
mod interface_tables;
pub mod layout;
pub mod lowering_events;
mod module_bytes;
mod module_codec;
mod module_schema;
mod open_headers;
mod open_traits;
pub mod plan_function;
pub mod plan_module;
pub(super) mod plan_module_reuse;
mod schema_body_records;
mod schema_function_records;
mod schema_layout_records;
mod schema_layout_type_records;
mod schema_nominal_identities;
pub mod shape_authority;
pub(crate) mod unit_interface;
mod wire_body_records;
pub(crate) mod wire_function_records;
mod wire_layout_records;
mod wire_layout_type_records;
mod wire_nominal_identities;
pub(crate) mod wire_schema;
mod wire_shape_metadata;
mod wire_sized_numeric;

/// Everything the profile's shape projections name.
mod prelude {
    pub(crate) use super::layout::{read_source_span, wire_source_span};
    pub(crate) use super::wire_body_records::{
        StoredOperand, StoredPlace, StoredSpan, StoredStatement, StoredType, read_stored_operand, read_stored_place,
        read_stored_span, read_stored_statement, read_stored_type, wire_stored_operand, wire_stored_place,
        wire_stored_span, wire_stored_statement, wire_stored_type,
    };
    pub(crate) use super::wire_layout_type_records::{
        read_carrier, read_checked_type, read_plan_type, read_tuple_element, wire_carrier, wire_checked_type,
        wire_plan_type, wire_tuple_element,
    };
    pub(crate) use super::wire_nominal_identities::{read_product_nominal, wire_product_nominal};
    pub(crate) use crate::body::{FieldLifecycle, FieldMetadata, Parameter};
    pub(crate) use crate::nominal::{NominalKind, ProductNominal};
    pub(crate) use crate::plan::{
        Carrier, EnumDeclaration, EnumVariant, FallibleIteratorMethods, IteratorMethods, ModelDeclaration,
        NativeTraitAdoption, NativeTraitMethod, ZipCarrier,
    };
    pub(crate) use crate::positions::WirePositions;
    pub(crate) use crate::record_types::{
        CheckedCallableParam, CheckedCallableParamKind, CheckedInputAccess, CheckedNumericType, CheckedPrimitiveType,
        CheckedRuntimeBuiltin, CheckedType,
    };
    pub(crate) use crate::types::{ListLeaf, PlanType, SizedNumeric, TupleElement};
    pub(crate) use crate::wire::{
        Wire, WireField, alternative, boolean_value, list, number, optional, read_float, read_list, read_optional,
        required, text, unit, unsigned_value, wire_fields, wire_variant,
    };
}

pub(crate) mod native_handoff_fields;
