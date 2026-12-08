//! Canonical native interface roots bind independent module values and the exact joined function order.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use sha2::{Digest, Sha256};

use super::codec::{read_reference, wire_reference};
use super::function::{decode_noted_product, encode_interface_function};
use super::unit_interface::UnitTable;
use crate::nominal::ProductNominal;
use crate::plan::{FunctionSlot, Plan};
use crate::types::source_span;
use crate::wire::{
    MAX_RECORD_BYTES, Schema, Shape, ShapeBody, Wire, field, list, number, read_list, read_wire, required, text,
    tuple_items, write_wire,
};

/// The file name for the transport index of a partitioned interface.
pub const INTERFACE_PARTS: &str = "native-interface.parts";
/// The suffix of the files carrying a partitioned interface's payloads.
pub const INTERFACE_PART_SUFFIX: &str = ".interface-part";
const DIRECTORY: &[u8] = b"mirset\0";
const MODULE: &[u8] = b"mirmod\0";
/// A storage profile for an independently compressed positioned module. Its decoded row uses MODULE_SCHEMA.
const MODULE_STORAGE: &[u8] = b"incan.native-plan-module/2\0";

static DIRECTORY_SHAPE: Shape = Shape {
    selector: DIRECTORY,
    path: "incan.native-plan-set/1",
    body: ShapeBody::Record(&[
        field(b"order_", "order", "list<i64>"),
        field(b"parts_", "parts", "list<tuple<string,string>>"),
    ]),
};
static MODULE_SHAPE: Shape = Shape {
    selector: MODULE,
    path: "incan.native-plan-module/1",
    body: ShapeBody::Record(&[field(
        b"functs",
        "functions",
        "list<tuple<binary,list<tuple<string,i64,string>>>>",
    )]),
};
static DIRECTORY_SCHEMA: Schema = Schema::new(&[&DIRECTORY_SHAPE]);
static MODULE_SCHEMA: Schema = Schema::new(&[&MODULE_SHAPE]);

/// Ordered content bindings. The unit tables precede module parts in source-file order.
pub struct InterfaceParts {
    /// Each part's logical name and SHA-256 digest.
    pub parts: Vec<(String, String)>,
    /// For each joined Plan function, the part supplying its next function.
    pub order: Vec<usize>,
}

impl InterfaceParts {
    /// Write the canonical directory. Both routes use the same content bindings and ordering.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        write_wire(
            DIRECTORY,
            &DIRECTORY_SCHEMA,
            Wire::Record(vec![
                required(
                    b"order_",
                    list(&self.order, |part| {
                        Ok(Wire::integer(i64::try_from(*part).map_err(|error| error.to_string())?))
                    })?,
                ),
                required(
                    b"parts_",
                    list(&self.parts, |(name, digest)| {
                        Ok(Wire::Tuple(vec![Wire::Text(name.clone()), Wire::Text(digest.clone())]))
                    })?,
                ),
            ]),
        )
    }

    /// Read the unit and module bindings without opening their payloads.
    pub fn decode(encoded: &[u8]) -> Result<Self, String> {
        let Wire::Record(fields) = read_wire(encoded, DIRECTORY, &DIRECTORY_SCHEMA)? else {
            return Err("native interface directory requires a record".into());
        };
        let [order, parts]: [_; 2] = fields.try_into().map_err(|_| "invalid native interface directory")?;
        let parts = read_list(&parts.value, |part| {
            let fields = tuple_items(part, 2)?;
            Ok((text(&fields[0])?, text(&fields[1])?))
        })?;
        let order = read_list(&order.value, |item| {
            usize::try_from(number(item)?).map_err(|error| error.to_string())
        })?;
        let mut names = BTreeSet::new();
        let (tables, modules) = parts
            .split_at_checked(UnitTable::ALL.len())
            .ok_or("native interface directory lacks its required unit tables")?;
        if tables
            .iter()
            .zip(UnitTable::ALL)
            .any(|((name, _), table)| name != table.name())
            || order.iter().any(|&part| part < tables.len() || part >= parts.len())
            || modules
                .iter()
                .any(|(name, _)| !valid_interface_digest(name) || !names.insert(name))
            || parts.iter().any(|(_, digest)| !valid_interface_digest(digest))
        {
            return Err("invalid native interface part bindings".into());
        }
        Ok(Self { parts, order })
    }

    /// Restore the selected unit and validate each dependency before placing functions in joined order.
    pub fn restore(&self, mut open: impl FnMut(&str) -> Result<Vec<u8>, String>) -> Result<Plan, String> {
        let (tables, parts) = self
            .parts
            .split_at_checked(UnitTable::ALL.len())
            .ok_or("native interface directory lacks its required unit tables")?;
        let mut plan = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), source_span("", 1, 1));
        for (part, table) in tables.iter().zip(UnitTable::ALL) {
            table.restore(&checked_part(part, &mut open)?, &mut plan)?;
        }
        let mut modules = vec![VecDeque::new(); tables.len()];
        for part in parts {
            let stored = checked_part(part, &mut open)?;
            let current = stored.starts_with(MODULE_STORAGE);
            let members = decode_interface_module(&stored)?;
            let source = members
                .first()
                .ok_or("native interface contains an empty module")?
                .span
                .file
                .as_str();
            if module_id_for_storage(source, current) != part.0
                || members.iter().any(|member| member.span.file.as_str() != source)
            {
                return Err("native interface part differs from its declared module".into());
            }
            modules.push(VecDeque::from(members));
        }
        for &part in &self.order {
            let function = modules
                .get_mut(part)
                .and_then(VecDeque::pop_front)
                .ok_or("native interface function order names an absent module member")?;
            plan.functions.push(function);
        }
        if modules.iter().any(|module| !module.is_empty()) {
            return Err("native interface function order omits a module member".into());
        }
        Ok(plan)
    }
}

/// Address the positioned module by its logical source file and its storage profile. A compiler upgrade cannot reuse
/// a raw module under a compressed binding, and an edit to another module leaves this address valid.
pub fn interface_module_id(source: &str) -> String {
    module_id_for_storage(source, true)
}

/// Authenticate the source address under the storage profile present in the selected directory.
fn module_id_for_storage(source: &str, current: bool) -> String {
    let mut digest = Sha256::new();
    if current {
        digest.update(MODULE_STORAGE);
    }
    digest.update(source.as_bytes());
    format!("{:x}", digest.finalize())
}

/// Check a content binding before interpreting it as an address.
pub fn valid_interface_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Partition the assembled slots by source module. Restored slots come from the selected positioned module pages.
pub fn interface_modules(plan: &Plan) -> BTreeMap<&str, Vec<(usize, &FunctionSlot)>> {
    let mut modules: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for (position, function) in plan.functions.iter().enumerate() {
        modules
            .entry(function.span.file.as_str())
            .or_default()
            .push((position, function));
    }
    modules
}

/// Encode final positioned functions using the product codec. A module uses the joined slots directly so an
/// unrelated table edit cannot change its bytes. The separately bound unit tables give those slots their meaning.
pub fn encode_interface_module(members: &[(usize, &FunctionSlot)]) -> Result<Vec<u8>, String> {
    let row = encode_module_row(members)?;
    if !decode_module_row(&row)?
        .iter()
        .eq(members.iter().map(|(_, function)| *function))
    {
        return Err("native interface codec changed a positioned module".into());
    }
    let bound = snap::raw::max_compress_len(row.len());
    let mut stored = vec![0; MODULE_STORAGE.len() + bound];
    stored[..MODULE_STORAGE.len()].copy_from_slice(MODULE_STORAGE);
    let written = snap::raw::Encoder::new()
        .compress(&row, &mut stored[MODULE_STORAGE.len()..])
        .map_err(|error| format!("cannot compress a native interface module: {error}"))?;
    stored.truncate(MODULE_STORAGE.len() + written);
    Ok(stored)
}

/// Encode the typed module row independently of its storage framing.
fn encode_module_row(members: &[(usize, &FunctionSlot)]) -> Result<Vec<u8>, String> {
    let functions = list(members, |(_, function)| {
        let (encoded, references) = encode_interface_function(function, |references| {
            Ok(references
                .iter()
                .map(|reference| {
                    let identity = reference.index.to_string();
                    ProductNominal {
                        kind: reference.kind,
                        digest: identity.clone(),
                        identity,
                    }
                })
                .collect())
        })
        .map_err(|error| format!("{}: {error}", function.name))?;
        Ok(Wire::Tuple(vec![
            Wire::Binary(encoded),
            list(&references, wire_reference)?,
        ]))
    })?;
    write_wire(
        MODULE,
        &MODULE_SCHEMA,
        Wire::Record(vec![required(b"functs", functions)]),
    )
}

/// Restore a module's functions before the directory places them into the final unit. Both storage profiles feed
/// the same typed decoder. The decompressed record must fit the Crumb admission limit before allocating for it.
pub fn decode_interface_module(encoded: &[u8]) -> Result<Vec<FunctionSlot>, String> {
    let Some(compressed) = encoded.strip_prefix(MODULE_STORAGE) else {
        return decode_module_row(encoded);
    };
    let length = snap::raw::decompress_len(compressed)
        .map_err(|error| format!("invalid native interface module frame: {error}"))?;
    if i64::try_from(length).map_or(true, |length| length > MAX_RECORD_BYTES) {
        return Err("native interface module exceeds its decompressed byte limit".into());
    }
    let row = snap::raw::Decoder::new()
        .decompress_vec(compressed)
        .map_err(|error| format!("cannot decompress a native interface module: {error}"))?;
    decode_module_row(&row)
}

/// Admit the Crumb schema and read the complete functions in their module order.
fn decode_module_row(encoded: &[u8]) -> Result<Vec<FunctionSlot>, String> {
    let Wire::Record(fields) = read_wire(encoded, MODULE, &MODULE_SCHEMA)? else {
        return Err("native interface module requires a record".into());
    };
    let [functions]: [_; 1] = fields.try_into().map_err(|_| "invalid native interface module")?;
    read_list(&functions.value, |value| {
        let pair = tuple_items(value, 2)?;
        let Wire::Binary(product) = &pair[0] else {
            return Err("native interface function requires a product".into());
        };
        let references = read_list(&pair[1], read_reference)?;
        let (function, _, _) = decode_noted_product(product, &references)?;
        Ok(function.into())
    })
}

/// Authenticate a resolved part against the directory that selected it.
fn checked_part(
    (part, digest): &(String, String),
    open: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let encoded = open(part)?;
    let observed = format!("{:x}", Sha256::digest(&encoded));
    if observed != *digest {
        return Err(format!("native interface part {part} differs from its selected digest"));
    }
    Ok(encoded)
}
