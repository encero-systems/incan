//! Encode the complete unit's checked native interface with the same function codec as keyed products.

use std::collections::BTreeSet;

use super::interface_tables::{
    read_generic_enum, read_generic_model, read_span, read_static, read_text_list, text_list, wire_generic_enum,
    wire_generic_model, wire_span, wire_static,
};
use super::open_headers::{read_open_headers, wire_open_headers};
use super::open_traits::{read_open_trait, wire_open_trait};
use super::unit_interface::UnitTable;
use super::wire_schema::{NATIVE_INTERFACE_SCHEMA, OPEN_INTERFACE_SCHEMA};
use crate::nominal::{NominalKind, NominalReference, ProductNominal};
use crate::plan::{Plan, PlanExport};
use crate::records::function::{decode_noted_product, decode_noted_runtime, encode_interface_function, encode_runtime};
use crate::records::layout::{
    decode_enums, decode_models, decode_zip_carriers, encode_enums, encode_models, encode_zip_carriers,
};
use crate::records::plan_function::encode_entry_record;
use crate::wire::{
    Shape, ShapeBody, Wire, field, list, number, read_list, read_wire, required, text, tuple_items, write_wire,
};

/// The root selector of a unit's native interface.
const PLAN_ROOT: &[u8] = b"mirpln\0";

/// Keep the closed unit's wire identity. The open profile adds the Rust binder data that only its frames read.
macro_rules! native_interface {
    ($shape:ident, $version:literal $(, $extra:expr)*) => {
        pub(super) static $shape: Shape = Shape {
            selector: PLAN_ROOT,
            path: $version,
            body: ShapeBody::Record(&[
        field(b"enums_", "enums", "list<binary>"),
        field(b"export", "exports", "list<tuple<string,string>>"),
        field(b"functs", "functions", "list<binary>"),
        field(
            b"genenu",
            "generic_enums",
            "list<tuple<string,list<string>,list<tuple<string,list<enum@67656e747970>>>,list<string>,tuple<string,i64,i64>>>",
        ),
        field(
            b"genmod",
            "generic_models",
            "list<tuple<string,string,list<string>,list<tuple<string,enum@67656e747970,boolean>>,list<string>,tuple<string,i64,i64>>>",
        ),
        field(b"models", "models", "list<binary>"),
        field(b"progra", "programs", "list<string>"),
        field(b"refers", "references", "list<list<tuple<string,i64,string>>>"),
        field(b"runtim", "runtime", "list<binary>"),
        field(b"span__", "span", "tuple<string,i64,i64>"),
        field(
            b"static",
            "statics",
            "list<tuple<i64,enum@bf18bf9e46ed,string,tuple<string,i64,i64>,boolean>>",
        ),
        field(b"tests_", "tests", "list<string>"),
        field(b"zipcar", "zip_carriers", "list<binary>"),
                $($extra,)*
            ]),
        };
    };
}

native_interface!(NATIVE_PLAN, "incan.native-plan/6");
native_interface!(
    OPEN_PLAN,
    "incan.native-plan/8",
    field(
        b"opcall",
        "open_callables",
        "list<tuple<i64,list<tuple<string,list<tuple<string,list<enum@67656e747970>>>>>,option<tuple<string,string,i64,boolean,boolean,list<string>,option<tuple<string,list<i64>>>>>>>"
    ),
    field(
        b"optrai",
        "open_traits",
        "list<tuple<string,list<string>,list<tuple<string,list<enum@67656e747970>>>,list<tuple<string,option<boolean>,list<enum@67656e747970>,enum@67656e747970,option<string>>>,list<tuple<string,enum@67656e747970>>,list<tuple<enum@67656e747970,list<enum@67656e747970>,list<tuple<string,string>>,list<string>>>>>"
    )
);

/// A seed interface predating the five unit tables.
static SEED_PLAN: Shape = Shape {
    selector: PLAN_ROOT,
    path: "incan.native-plan/5",
    body: ShapeBody::Record(&[
        field(b"enums_", "enums", "list<binary>"),
        field(b"functs", "functions", "list<binary>"),
        field(b"models", "models", "list<binary>"),
        field(b"progra", "programs", "list<string>"),
        field(b"refers", "references", "list<list<tuple<string,i64,string>>>"),
        field(b"runtim", "runtime", "list<binary>"),
        field(b"span__", "span", "tuple<string,i64,i64>"),
        field(b"zipcar", "zip_carriers", "list<binary>"),
    ]),
};
static SEED_SCHEMA: crate::wire::Schema = crate::wire::Schema::new(&[&SEED_PLAN]);

/// Bind the standalone entry under the same typed row the graph retains.
pub fn encode_entry_binding(entry: &str, inputs: &[String]) -> Result<Vec<u8>, String> {
    encode_entry_record(entry, inputs)
}

/// Encode one complete plan and verify the interface preserves its native facts.
///
/// Owner-local demands and carried frames belong to keyed products. The interface has its own runtime and
/// function tables, with function references bound to the declaration slots in those tables.
pub fn encode_record_plan(plan: &Plan) -> Result<Vec<u8>, String> {
    let mut functions = Vec::with_capacity(plan.functions.len());
    let mut references = Vec::with_capacity(plan.functions.len());
    for function in &plan.functions {
        let (encoded, named) = encode_interface_function(function, |named| interface_nominals(plan, named))
            .map_err(|error| format!("{}: {error}", function.name))?;
        functions.push(Wire::Binary(encoded));
        references.push(list(&named, wire_reference)?);
    }
    let encoded = write_plan(plan, functions, references)?;
    let restored = decode_record_plan(&encoded)?;
    let tables_agree = UnitTable::ALL.iter().all(|table| table.agrees(plan, &restored));
    if !tables_agree || restored.functions != plan.functions || restored.open_traits != plan.open_traits {
        return Err("native-interface codec changed complete native plan facts".to_owned());
    }
    Ok(encoded)
}

/// Store the exact unit inventories with the supplied function payloads.
fn write_plan(plan: &Plan, functions: Vec<Wire>, references: Vec<Wire>) -> Result<Vec<u8>, String> {
    let mut fields = vec![
        required(b"enums_", binary_list(encode_enums(&plan.enums)?)),
        required(b"export", list(&plan.exports, wire_export)?),
        required(b"functs", Wire::List(functions)),
        required(b"genenu", list(&plan.generic_enums, wire_generic_enum)?),
        required(b"genmod", list(&plan.generic_models, wire_generic_model)?),
        required(b"models", binary_list(encode_models(&plan.models)?)),
        required(b"progra", text_list(&plan.programs)),
        required(b"refers", Wire::List(references)),
        required(b"runtim", binary_list(encode_runtime(&plan.externals)?)),
        required(b"span__", wire_span(&plan.span)),
        required(b"static", list(&plan.statics, wire_static)?),
        required(b"tests_", text_list(&plan.tests)),
        required(b"zipcar", binary_list(encode_zip_carriers(&plan.zip_carriers)?)),
    ];
    let open = wire_open_headers(plan)?;
    let schema = if open.is_empty() && plan.open_traits.is_empty() {
        &NATIVE_INTERFACE_SCHEMA
    } else {
        fields.push(required(b"opcall", Wire::List(open)));
        fields.push(required(b"optrai", list(&plan.open_traits, wire_open_trait)?));
        &OPEN_INTERFACE_SCHEMA
    };
    write_wire(PLAN_ROOT, schema, Wire::Record(fields))
        .map_err(|error| format!("encode native interface tables: {error}"))
}

/// Restore one exact native plan without resolving names or lowering a body. A unit replaying an interface uses
/// [`restore_record_plan`] to check the linked crates as well.
pub fn decode_record_plan(encoded: &[u8]) -> Result<Plan, String> {
    decode_noted_record_plan(encoded).map(|(plan, _)| plan)
}

/// Restore a plan for a unit that links `linked`, refusing when a function or its runtime inventory names another
/// crate.
pub fn restore_record_plan(encoded: &[u8], linked: &BTreeSet<String>) -> Result<Plan, String> {
    let (plan, crates) = decode_noted_record_plan(encoded)?;
    if let Some(name) = crates.iter().find(|name| !linked.contains(*name)) {
        return Err(format!(
            "native interface names crate {name}, which this unit does not link"
        ));
    }
    Ok(plan)
}

/// Restore the tables in their original order with every crate named by the functions and runtime inventory.
fn decode_noted_record_plan(encoded: &[u8]) -> Result<(Plan, Vec<String>), String> {
    let wire = match read_wire(encoded, PLAN_ROOT, &NATIVE_INTERFACE_SCHEMA) {
        Ok(value) => value,
        Err(current) => match read_wire(encoded, PLAN_ROOT, &SEED_SCHEMA) {
            Ok(Wire::Record(fields)) => Wire::Record(add_seed_tables(fields)?),
            _ => read_wire(encoded, PLAN_ROOT, &OPEN_INTERFACE_SCHEMA).map_err(|_| current)?,
        },
    };
    let Wire::Record(mut fields) = wire else {
        return Err("native interface requires a record".to_owned());
    };
    let (open, traits) = if fields.len() == 15 {
        let trait_table = fields.remove(7);
        let header = fields.remove(6);
        if header.identity != b"opcall" || trait_table.identity != b"optrai" {
            return Err("native plan has no open callable header table".into());
        }
        (Some(header.value), read_list(&trait_table.value, read_open_trait)?)
    } else {
        (None, Vec::new())
    };
    let [
        enums,
        exports,
        products,
        generic_enums,
        generic_models,
        models,
        programs,
        references,
        runtime,
        span,
        statics,
        tests,
        zip_carriers,
    ]: [_; 13] = fields
        .try_into()
        .map_err(|_| "native interface has the wrong field count".to_owned())?;
    let products = read_binary_list(products.value)?;
    let references = read_list(&references.value, |group| read_list(group, read_reference))?;
    if products.len() != references.len() {
        return Err("native interface function and reference counts differ".to_owned());
    }
    let mut functions = Vec::with_capacity(products.len());
    let mut crates = Vec::new();
    for (product, references) in products.into_iter().zip(references) {
        let (function, _demand, named) = decode_noted_product(&product, &references)?;
        functions.push(function);
        crates.extend(named);
    }
    if let Some(open) = open {
        read_open_headers(&open, &mut functions)?;
    }
    let (externals, named) = decode_noted_runtime(&read_binary_list(runtime.value)?)?;
    crates.extend(named);
    let mut plan = Plan::new(
        decode_enums(&read_binary_list(enums.value)?)?,
        decode_models(&read_binary_list(models.value)?)?,
        functions,
        externals,
        read_span(&span.value)?,
    );
    plan.exports = read_list(&exports.value, read_export)?;
    plan.generic_enums = read_list(&generic_enums.value, read_generic_enum)?;
    plan.generic_models = read_list(&generic_models.value, read_generic_model)?;
    plan.open_traits = traits;
    plan.programs = read_text_list(&programs.value)?;
    plan.statics = read_list(&statics.value, read_static)?;
    plan.tests = read_text_list(&tests.value)?;
    plan.zip_carriers = decode_zip_carriers(&read_binary_list(zip_carriers.value)?)?;
    Ok((plan, crates))
}

/// Supply exactly the tables the seed profile required to be empty.
fn add_seed_tables(fields: Vec<crate::wire::WireField>) -> Result<Vec<crate::wire::WireField>, String> {
    let [enums, functions, models, programs, references, runtime, span, zip]: [_; 8] =
        fields.try_into().map_err(|_| "invalid seed native plan fields")?;
    let empty = |tag| required(tag, Wire::List(Vec::new()));
    Ok(vec![
        enums,
        empty(b"export"),
        functions,
        empty(b"genenu"),
        empty(b"genmod"),
        models,
        programs,
        references,
        runtime,
        span,
        empty(b"static"),
        empty(b"tests_"),
        zip,
    ])
}

/// Bind each referenced native layout or storage cell to a declaration in this unit's interface.
fn interface_nominals(plan: &Plan, references: &[NominalReference]) -> Result<Vec<ProductNominal>, String> {
    references
        .iter()
        .map(|reference| {
            let position = usize::try_from(reference.index).ok();
            let name = match reference.kind {
                NominalKind::Static => plan
                    .statics
                    .iter()
                    .find(|cell| cell.slot == reference.index)
                    .map(|cell| cell.slot.to_string()),
                NominalKind::Model => position
                    .and_then(|index| plan.models.get(index))
                    .map(|model| model.name.clone()),
                NominalKind::Enum => position
                    .and_then(|index| plan.enums.get(index))
                    .map(|declaration| declaration.name.clone()),
            }
            .ok_or_else(|| {
                format!(
                    "native-interface function names a missing {} slot {}",
                    reference.kind.value(),
                    reference.index
                )
            })?;
            Ok(ProductNominal {
                kind: reference.kind,
                identity: name.clone(),
                digest: name,
            })
        })
        .collect()
}

/// Preserve one function-local nominal ordinal's mapping to the complete plan's original slot.
pub(super) fn wire_reference(reference: &NominalReference) -> Result<Wire, String> {
    Ok(Wire::Tuple(vec![
        Wire::Text(reference.kind.value().to_owned()),
        Wire::integer(reference.index),
        Wire::Text(reference.name.clone()),
    ]))
}

/// Restore a model, enum or static reference without deriving a slot from its spelling.
pub(super) fn read_reference(value: &Wire) -> Result<NominalReference, String> {
    let fields = tuple_items(value, 3)?;
    let kind = match text(&fields[0])?.as_str() {
        "model" => NominalKind::Model,
        "enum" => NominalKind::Enum,
        "static" => NominalKind::Static,
        _ => return Err("invalid native interface nominal kind".to_owned()),
    };
    Ok(NominalReference {
        kind,
        index: number(&fields[1])?,
        name: text(&fields[2])?,
    })
}

/// Preserve the emitted re-export's public name and exact target path.
pub(super) fn wire_export(export: &PlanExport) -> Result<Wire, String> {
    let (name, path) = export_record_fields(export);
    Ok(Wire::Tuple(vec![
        Wire::Text(name.to_owned()),
        Wire::Text(path.to_owned()),
    ]))
}

/// Lend the export fields shared by the wire record and its equality check. The checked declaration is a local binding.
pub(super) fn export_record_fields(export: &PlanExport) -> (&str, &str) {
    (&export.name, &export.path)
}

/// Restore the checked re-export without resolving its target in a consumer.
pub(super) fn read_export(value: &Wire) -> Result<PlanExport, String> {
    let fields = tuple_items(value, 2)?;
    Ok(PlanExport {
        declaration: None,
        name: text(&fields[0])?,
        path: text(&fields[1])?,
    })
}

/// Move each independently encoded native table entry into the interface.
pub(super) fn binary_list(values: Vec<Vec<u8>>) -> Wire {
    Wire::List(values.into_iter().map(Wire::Binary).collect())
}

/// Transfer an ordered binary table to its consumer without copying its payloads.
pub(super) fn read_binary_list(value: Wire) -> Result<Vec<Vec<u8>>, String> {
    let Wire::List(items) = value else {
        return Err("native plan table requires a list".to_owned());
    };
    items
        .into_iter()
        .map(|item| match item {
            Wire::Binary(data) => Ok(data),
            _ => Err("native plan table requires a typed Crumb payload".to_owned()),
        })
        .collect()
}
