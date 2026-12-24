//! Canonical native interface roots bind independent module values and the exact joined function order.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Deref;

use sha2::{Digest, Sha256};

use super::module_codec;
use super::module_schema::{Profile, Revision};
use super::unit_interface::UnitTable;
use crate::plan::{Function, FunctionSlot, Plan};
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
/// The storage profile for a module with shared positioned function cells.
const MODULE_STORAGE: &[u8] = b"incan.native-plan-module/3\0";

static DIRECTORY_SHAPE: Shape = Shape {
    selector: DIRECTORY,
    path: "incan.native-plan-set/1",
    body: ShapeBody::Record(&[
        field(b"order_", "order", "list<i64>"),
        field(b"parts_", "parts", "list<tuple<string,string>>"),
    ]),
};
static DIRECTORY_SCHEMA: Schema = Schema::new(&[&DIRECTORY_SHAPE]);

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
        let profile = Profile::get()?;
        let mut modules = vec![VecDeque::new(); tables.len()];
        for part in parts {
            let stored = checked_part(part, &mut open)?;
            let members = decode_interface_module(&stored)?;
            let source = members
                .first()
                .ok_or("native interface contains an empty module")?
                .span
                .file
                .as_str();
            if module_id(source, profile) != part.0 || members.iter().any(|member| member.span.file.as_str() != source)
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

/// Address a positioned module by source file and the stable address for this storage version.
pub fn interface_module_id(source: &str) -> Result<String, String> {
    Ok(module_id(source, Profile::get()?))
}

/// Keep the stored-protocol address as new payload revisions extend the same module storage.
fn module_id(source: &str, profile: &Profile) -> String {
    let mut digest = Sha256::new();
    digest.update(MODULE_STORAGE);
    digest.update(profile.digest(Revision::StoredProtocol));
    digest.update(source.as_bytes());
    format!("{:x}", digest.finalize())
}

/// Check a content binding before interpreting it as an address.
pub fn valid_interface_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Partition the assembled slots by source module. Restored slots come from the selected positioned module pages.
pub fn interface_modules(plan: &Plan) -> BTreeMap<&str, Vec<(usize, &FunctionSlot)>> {
    interface_module_positions(plan.functions.len(), |position| {
        plan.functions[position].span.file.as_str()
    })
    .into_iter()
    .map(|(source, positions)| {
        let members = positions
            .into_iter()
            .map(|position| (position, &plan.functions[position]))
            .collect();
        (source, members)
    })
    .collect()
}

/// Index module contributions from declaration-owned source files before opening any member product.
pub fn interface_module_positions<'a>(
    count: usize,
    file_at: impl Fn(usize) -> &'a str,
) -> BTreeMap<&'a str, Vec<usize>> {
    let mut modules: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for position in 0..count {
        modules.entry(file_at(position)).or_default().push(position);
    }
    modules
}

/// Encode final positioned functions using the product codec. A module uses the joined slots directly so an
/// unrelated table edit cannot change its bytes. The separately bound unit tables give those slots their meaning.
pub fn encode_interface_module(members: &[(usize, &FunctionSlot)]) -> Result<Vec<u8>, String> {
    encode_interface_module_from(members.iter().map(|(_, function)| Ok(&***function)))
}

/// Encode and verify one positioned module by leasing each member only for its next codec operation.
pub fn encode_interface_module_from<Body: Deref<Target = Function>>(
    bodies: impl ExactSizeIterator<Item = Result<Body, String>> + Clone,
) -> Result<Vec<u8>, String> {
    let row = module_codec::encode(bodies.clone())?;
    if i64::try_from(row.len()).map_or(true, |length| length > MAX_RECORD_BYTES) {
        return Err("native interface module exceeds its decompressed byte limit".into());
    }
    module_codec::verify(&row, bodies)?;
    let bound = snap::raw::max_compress_len(row.len());
    let mut stored = vec![0; MODULE_STORAGE.len() + bound];
    stored[..MODULE_STORAGE.len()].copy_from_slice(MODULE_STORAGE);
    let written = snap::raw::Encoder::new()
        .compress(&row, &mut stored[MODULE_STORAGE.len()..])
        .map_err(|error| format!("cannot compress a native interface module: {error}"))?;
    stored.truncate(MODULE_STORAGE.len() + written);
    Ok(stored)
}

/// Restore one bounded positioned module under the exact versioned storage profile.
pub fn decode_interface_module(encoded: &[u8]) -> Result<Vec<FunctionSlot>, String> {
    let compressed = encoded
        .strip_prefix(MODULE_STORAGE)
        .ok_or("unknown native interface module version")?;
    let length = snap::raw::decompress_len(compressed)
        .map_err(|error| format!("invalid native interface module frame: {error}"))?;
    if i64::try_from(length).map_or(true, |length| length > MAX_RECORD_BYTES) {
        return Err("native interface module exceeds its decompressed byte limit".into());
    }
    let row = snap::raw::Decoder::new()
        .decompress_vec(compressed)
        .map_err(|error| format!("cannot decompress a native interface module: {error}"))?;
    module_codec::decode(&row)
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
