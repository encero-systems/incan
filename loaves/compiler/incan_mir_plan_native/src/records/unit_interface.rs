//! Independently stored unit inventories. A module body edit can leave every table's encoded value in place.

use super::codec::{binary_list, export_record_fields, read_binary_list, read_export, wire_export};
use super::function::{decode_noted_runtime, encode_runtime};
use super::interface_tables::{
    read_generic_enum, read_generic_model, read_span, read_static, read_text_list, text_list, wire_generic_enum,
    wire_generic_model, wire_span, wire_static,
};
use super::layout::{
    decode_enums, decode_models, decode_zip_carriers, encode_enums, encode_models, encode_zip_carriers,
};
use super::wire_schema::UNIT_TABLE_SCHEMA;
use crate::plan::{Plan, PlanExport};
use crate::wire::{
    GRAPH_RECORD_BYTES, Shape, ShapeBody, Wire, WireField, alternative, field, list, read_list, read_wire, variant,
    write_wire_within,
};

const TABLE: &[u8] = b"mirtbl\0";

macro_rules! unit_tables {
    ($($table:ident($member:ident, $tag:literal, $name:literal, $storage:literal, $encode:ident, $decode:ident
        $(, $agrees:ident)?)),+ $(,)?) => {
        /// The unit facts that change independently of its positioned modules.
        #[derive(Clone, Copy)]
        pub enum UnitTable {
            $(#[doc = concat!("The unit's ", $name, " table.")] $table),+
        }

        impl UnitTable {
            /// The required inventory in canonical directory order.
            pub const ALL: &'static [Self] = &[$(Self::$table),+];

            /// The filesystem and store slot for this kind of unit fact.
            pub fn name(self) -> &'static str {
                match self { $(Self::$table => concat!("unit-", $name)),+ }
            }

            /// Transfer this table between publication snapshots without copying its values.
            pub fn swap(self, left: &mut Plan, right: &mut Plan) {
                match self { $(Self::$table => std::mem::swap(&mut left.$member, &mut right.$member)),+ }
            }

            /// Compare only the facts owned by this table.
            pub fn agrees(self, plan: &Plan, previous: &Plan) -> bool {
                match self { $(Self::$table => unit_tables!(@agrees plan.$member, previous.$member $(, $agrees)?)),+ }
            }

            /// Encode the changed table and restore it into the retained snapshot to check losslessness.
            pub fn encode(self, plan: &Plan, retained: &mut Plan) -> Result<Vec<u8>, String> {
                self.encode_within(plan, retained, GRAPH_RECORD_BYTES)
            }

            /// Encode under a byte allowance; a refusal names the table, its row count and the sizes the writer met.
            pub(crate) fn encode_within(
                self,
                plan: &Plan,
                retained: &mut Plan,
                allowance: i64,
            ) -> Result<Vec<u8>, String> {
                let (tag, value) = match self { $(Self::$table => ($tag, $encode(&plan.$member)?)),+ };
                let rows = match &value {
                    Wire::List(rows) => rows.len(),
                    _ => 1,
                };
                let bytes = write_wire_within(TABLE, &UNIT_TABLE_SCHEMA, alternative(tag, vec![value]), allowance)
                    .map_err(|error| format!("{} of {rows} rows: {error}", self.name()))?;
                self.restore(&bytes, retained)?;
                if !self.agrees(plan, retained) {
                    return Err(format!("native interface codec changed {}", self.name()));
                }
                Ok(bytes)
            }

            /// Restore this exact unit table into the unit whose directory selected it.
            pub fn restore(self, bytes: &[u8], plan: &mut Plan) -> Result<(), String> {
                let row = read_wire(bytes, TABLE, &UNIT_TABLE_SCHEMA)?;
                let Wire::Enum(tag, fields) = row else {
                    return Err("native unit table requires an alternative".into());
                };
                let [WireField { value, .. }]: [_; 1] = fields.try_into().map_err(|_| "invalid unit table field count")?;
                match (self, tag.as_slice()) {
                    $((Self::$table, $tag) => plan.$member = $decode(value)?),+,
                    _ => return Err(format!("native interface selected another table for {}", self.name())),
                }
                Ok(())
            }
        }

        /// One Crumb alternative for each independently selected unit table.
        pub(super) static UNIT_TABLE_SHAPE: Shape = Shape {
            selector: TABLE,
            path: "incan.native-plan-table/1",
            body: ShapeBody::Enum(&[
                $(variant($tag, stringify!($table), &[field(b"\x5f\xec\xeb\x66\xff\xc8", "0", $storage)])),+
            ]),
        };
    };
    (@agrees $left:expr, $right:expr) => { $left == $right };
    (@agrees $left:expr, $right:expr, $compare:ident) => { $compare(&$left, &$right) };
}

unit_tables! {
    Enums(enums, b"enums_", "enums", "list<binary>", wire_enums, read_enums),
    Exports(exports, b"export", "exports", "list<tuple<string,string>>", wire_exports, read_exports, exports_agree),
    GenericEnums(generic_enums, b"genenu", "generic-enums",
        "list<tuple<string,list<string>,list<tuple<string,list<enum@67656e747970>>>,list<string>,tuple<string,i64,i64>>>",
        wire_generic_enums, read_generic_enums),
    GenericModels(generic_models, b"genmod", "generic-models",
        "list<tuple<string,string,list<string>,list<tuple<string,enum@67656e747970,boolean>>,list<string>,tuple<string,i64,i64>>>",
        wire_generic_models, read_generic_models),
    // Field metadata has a new description. Version this table independently of the other native interface parts.
    Models(models, b"models", "models-v2", "list<binary>", wire_models, read_models),
    Programs(programs, b"progra", "programs", "list<string>", wire_text, read_unit_text),
    Runtime(externals, b"runtim", "runtime", "list<binary>", wire_runtime, read_runtime),
    Span(span, b"span__", "span", "tuple<string,i64,i64>", wire_unit_span, read_unit_span),
    Statics(statics, b"static", "statics", "list<tuple<i64,enum@bf18bf9e46ed,string,tuple<string,i64,i64>,boolean>>",
        wire_statics, read_statics),
    Tests(tests, b"tests_", "tests", "list<string>", wire_text, read_unit_text),
    ZipCarriers(zip_carriers, b"zipcar", "zip-carriers", "list<binary>", wire_zip, read_zip),
}

/// Compare each ordered export by its wire fields so bound and restored tables can share a record.
fn exports_agree(left: &[PlanExport], right: &[PlanExport]) -> bool {
    left.iter()
        .map(export_record_fields)
        .eq(right.iter().map(export_record_fields))
}

/// Wire lists of values whose owning codec writes a typed payload for each row.
macro_rules! binary_table {
    ($write:ident, $read:ident, $ty:ty, $encode:ident, $decode:ident) => {
        fn $write(values: &[$ty]) -> Result<Wire, String> {
            Ok(binary_list($encode(values)?))
        }
        fn $read(value: Wire) -> Result<Vec<$ty>, String> {
            $decode(&read_binary_list(value)?)
        }
    };
}

binary_table!(
    wire_enums,
    read_enums,
    crate::plan::EnumDeclaration,
    encode_enums,
    decode_enums
);
binary_table!(
    wire_models,
    read_models,
    crate::plan::ModelDeclaration,
    encode_models,
    decode_models
);
binary_table!(
    wire_zip,
    read_zip,
    crate::plan::ZipCarrier,
    encode_zip_carriers,
    decode_zip_carriers
);

/// Encode and decode inventories whose table is a list of typed, inline values.
macro_rules! table_list {
    ($write:ident, $read:ident, $ty:ty, $encode:ident, $decode:ident) => {
        fn $write(values: &[$ty]) -> Result<Wire, String> {
            list(values, $encode)
        }
        fn $read(value: Wire) -> Result<Vec<$ty>, String> {
            read_list(&value, $decode)
        }
    };
}

table_list!(
    wire_exports,
    read_exports,
    crate::plan::PlanExport,
    wire_export,
    read_export
);
table_list!(
    wire_generic_enums,
    read_generic_enums,
    crate::plan::GenericEnumDeclaration,
    wire_generic_enum,
    read_generic_enum
);
table_list!(
    wire_generic_models,
    read_generic_models,
    crate::plan::GenericModelDeclaration,
    wire_generic_model,
    read_generic_model
);
table_list!(
    wire_statics,
    read_statics,
    crate::plan::StaticCell,
    wire_static,
    read_static
);

/// The unit's runtime table uses the same checked binding codec as function products.
fn wire_runtime(values: &[crate::plan::ExternalFunction]) -> Result<Wire, String> {
    Ok(binary_list(encode_runtime(values)?))
}

/// Restore runtime signatures independently of the function tables.
fn read_runtime(value: Wire) -> Result<Vec<crate::plan::ExternalFunction>, String> {
    decode_noted_runtime(&read_binary_list(value)?).map(|(values, _)| values)
}

/// Store the ordered selected entry names.
fn wire_text(values: &[String]) -> Result<Wire, String> {
    Ok(text_list(values))
}

/// Retain the unit's own diagnostic span.
fn wire_unit_span(span: &crate::types::SourceSpan) -> Result<Wire, String> {
    Ok(wire_span(span))
}

/// Restore the ordered names without retaining the wire nodes.
fn read_unit_text(value: Wire) -> Result<Vec<String>, String> {
    read_text_list(&value)
}

/// Restore the unit diagnostic location.
fn read_unit_span(value: Wire) -> Result<crate::types::SourceSpan, String> {
    read_span(&value)
}
