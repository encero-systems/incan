//! Publish the exact completed unit as content-bound module records, opening prior bytes only on a resident miss.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use incan_mir_plan_native::{
    FunctionSlot, INTERFACE_PART_SUFFIX, INTERFACE_PARTS, INTERFACE_REPORT, InterfaceParts, NativeInterface, Plan,
    SourceSpan, UnitTable, decode_interface_module, encode_interface_module_from, encode_native_interface,
    interface_module_id, interface_module_positions, valid_interface_digest,
};
use sha2::{Digest, Sha256};

use crate::file_access;
use crate::plan_modules::StagedFrames;
use crate::producer_trace::{enter_producer, finish_producer};
use crate::record_plan_outputs::PublicationBodies;
use crate::scalar_store::report_scalar_refusal;

pub(crate) const INTERFACE_IDENTITY: &str = "native-interface";
/// Write accounting for this activation, independent of the interface identity.
pub const INTERFACE_COST: &str = "native-interface.cost.crumb";
const MAX_KEPT_FUNCTIONS: usize = 8192;
/// Retained bytes across both the current and previous keyed interface snapshots.
const MAX_KEPT_BYTES: usize = 2 << 30;

/// The last keyed unit's already verified values, shared with the positioned module slots where possible.
/// A match is useful only when the new request independently selected that exact part digest.
#[derive(Default)]
struct KeptParts {
    unit: Option<KeptUnit>,
    modules: BTreeMap<String, KeptModule>,
    bytes: usize,
}

struct KeptUnit {
    tables: BTreeMap<&'static str, PartCharge>,
    plan: Plan,
}

impl KeptUnit {
    /// An empty owner for part values until their published digests and byte charges settle.
    fn empty(span: &SourceSpan) -> Self {
        Self {
            tables: BTreeMap::new(),
            plan: empty_tables(span),
        }
    }
}

struct KeptModule {
    binding: PartCharge,
    slots: Vec<FunctionSlot>,
}

struct PartCharge {
    digest: String,
    bytes: usize,
}

static KEPT: Mutex<KeptParts> = Mutex::new(KeptParts {
    unit: None,
    modules: BTreeMap::new(),
    bytes: 0,
});

/// Construct an empty owner for independently managed unit tables.
fn empty_tables(span: &SourceSpan) -> Plan {
    Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span.clone())
}

/// Publish the same checked native interface for either compilation route.
pub fn publish_whole_plan_record(plan: &Plan, report: &Path) -> Result<(), String> {
    publish_interface_record(plan, report, None).map(|_| ())
}

/// Create the standalone report directory and publish the interface from declarations and ordered body leases.
pub fn publish_whole_plan_record_from(
    tables: &Plan,
    bodies: &(impl PublicationBodies + ?Sized),
    report: &Path,
) -> Result<(), String> {
    if !tables.functions.is_empty() {
        return Err("native publication tables contain executable products".into());
    }
    file_access::create_dir(report)?;
    publish_interface_record_from(tables, bodies, report, None).map(|_| ())
}

/// Publish only changed parts of the completed Plan and always bind their exact contents and joined order.
pub(crate) fn publish_interface_record(plan: &Plan, report: &Path, products: Option<&Path>) -> Result<bool, String> {
    let staged = products.map(StagedFrames::new);
    publish_interface_record_from(plan, &plan.functions[..], report, staged.as_ref())
}

/// Publish the declaration tables and ordered module contributions through their immutable product reader.
pub(crate) fn publish_interface_record_from(
    plan: &Plan,
    bodies: &(impl PublicationBodies + ?Sized),
    report: &Path,
    products: Option<&StagedFrames>,
) -> Result<bool, String> {
    let report_text = report.to_string_lossy();
    let attempt = enter_producer("compiler", INTERFACE_IDENTITY, &report_text, "encode");
    let mut publication = InterfacePublication::new(report, products)?;
    let directory = match publication.prepare(plan, bodies) {
        Ok(directory) => directory,
        Err(PartError::Codec(refusal)) => {
            finish_producer(attempt, "refused");
            report_scalar_refusal(Some(&report_text), INTERFACE_IDENTITY, INTERFACE_IDENTITY, &refusal)?;
            return Ok(false);
        }
        Err(PartError::Io(reason)) => return Err(reason),
    };
    publication.finish(directory)?;
    finish_producer(attempt, "produced");
    Ok(true)
}

enum PartError {
    Codec(String),
    Io(String),
}

struct InterfacePublication<'a> {
    report: &'a Path,
    products: Option<&'a StagedFrames>,
    previous: BTreeMap<String, String>,
    prior_kept: KeptParts,
    kept: KeptParts,
    retain_parts: bool,
    bytes: usize,
    nanos: u128,
    written: usize,
}

impl<'a> InterfacePublication<'a> {
    /// Open the exact bindings selected by Oven for this request. A whole request has no predecessor.
    fn new(report: &'a Path, products: Option<&'a StagedFrames>) -> Result<Self, String> {
        let mut previous = BTreeMap::new();
        let mut prior_kept = KeptParts::default();
        if let Some(products) = products {
            let path = products.directory().join(INTERFACE_PARTS);
            if path.is_file() {
                let index = file_access::read_text(&path)?;
                for line in index.lines() {
                    let (part, digest) = line.split_once('\t').ok_or("invalid selected interface part")?;
                    // Versioned predecessor table names remain in the index until this publication replaces them.
                    // The current unit inventory below opens only its own names.
                    let unit_table = part.strip_prefix("unit-").is_some_and(|table| {
                        !table.is_empty()
                            && table
                                .bytes()
                                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                    });
                    if !valid_interface_digest(digest)
                        || (!valid_interface_digest(part) && !unit_table)
                        || previous.insert(part.to_owned(), digest.to_owned()).is_some()
                    {
                        return Err("invalid or duplicate selected interface part".into());
                    }
                }
            }
            if let Ok(mut kept) = KEPT.lock() {
                prior_kept = std::mem::take(&mut *kept);
            }
        }
        Ok(Self {
            report,
            products,
            previous,
            prior_kept,
            kept: KeptParts::default(),
            retain_parts: false,
            bytes: 0,
            nanos: 0,
            written: 0,
        })
    }

    /// Build the part bindings from the positioned module contributions and retain the joined order separately.
    fn prepare(
        &mut self,
        plan: &Plan,
        bodies: &(impl PublicationBodies + ?Sized),
    ) -> Result<InterfaceParts, PartError> {
        self.retain_parts = self.products.is_some() && bodies.len() <= MAX_KEPT_FUNCTIONS;
        let mut parts = self.unit(plan)?;
        let mut order = vec![0; bodies.len()];
        for (source, members) in interface_module_positions(bodies.len(), |position| bodies.file_at(position)) {
            let id = interface_module_id(source).map_err(PartError::Codec)?;
            let digest = self.module(&id, &members, bodies)?;
            for position in members {
                order[position] = parts.len();
            }
            parts.push((id, digest));
        }
        Ok(InterfaceParts { parts, order })
    }

    /// Select each unit table independently and encode only tables whose exact value changed.
    fn unit(&mut self, plan: &Plan) -> Result<Vec<(String, String)>, PartError> {
        let mut previous = self
            .prior_kept
            .unit
            .take()
            .unwrap_or_else(|| KeptUnit::empty(&plan.span));
        let mut retained = KeptUnit::empty(&plan.span);
        let mut parts = Vec::with_capacity(UnitTable::ALL.len());
        for &table in UnitTable::ALL {
            let name = table.name();
            let binding = self.unit_binding(plan, table, &mut previous)?;
            parts.push((name.to_owned(), binding.digest.clone()));
            if self.can_keep(binding.bytes) {
                self.kept.bytes += binding.bytes;
                table.swap(&mut previous.plan, &mut retained.plan);
                retained.tables.insert(name, binding);
            } else {
                table.swap(&mut previous.plan, &mut empty_tables(&plan.span));
            }
        }
        if !retained.tables.is_empty() {
            self.kept.unit = Some(retained);
        }
        Ok(parts)
    }

    /// Check one selected table and yield the binding for the value now in the scratch owner.
    fn unit_binding(
        &mut self,
        plan: &Plan,
        table: UnitTable,
        previous: &mut KeptUnit,
    ) -> Result<PartCharge, PartError> {
        let name = table.name();
        let prior = previous.tables.remove(name);
        if let Some(part) = &prior {
            self.prior_kept.bytes -= part.bytes;
        }
        if let Some(selected) = self.previous.get(name) {
            let bytes = match prior {
                Some(part) if part.digest == *selected => part.bytes,
                _ => {
                    let bytes = self.selected(name)?;
                    table.swap(&mut previous.plan, &mut empty_tables(&plan.span));
                    table.restore(&bytes, &mut previous.plan).map_err(PartError::Io)?;
                    bytes.len()
                }
            };
            if table.agrees(plan, &previous.plan) {
                return Ok(PartCharge {
                    digest: selected.clone(),
                    bytes,
                });
            }
        }
        table.swap(&mut previous.plan, &mut empty_tables(&plan.span));
        let encoded = table.encode(plan, &mut previous.plan).map_err(PartError::Codec)?;
        Ok(PartCharge {
            digest: self.publish_part(name, &encoded)?,
            bytes: encoded.len(),
        })
    }

    /// Lend the previous positioned module when its final functions are equal, without encoding its payload.
    fn module(
        &mut self,
        part: &str,
        members: &[usize],
        bodies: &(impl PublicationBodies + ?Sized),
    ) -> Result<String, PartError> {
        let kept = self.prior_kept.modules.remove(part);
        if let Some(module) = &kept {
            self.prior_kept.bytes -= module.binding.bytes;
        }
        if let Some(digest) = self.previous.get(part) {
            let (previous, bytes) = match kept {
                Some(module) if module.binding.digest == *digest => (module.slots, module.binding.bytes),
                _ => {
                    let encoded = self.selected(part)?;
                    (decode_interface_module(&encoded).map_err(PartError::Io)?, encoded.len())
                }
            };
            if same_members(&previous, members, bodies)? {
                let binding = PartCharge {
                    digest: digest.clone(),
                    bytes,
                };
                if self.can_keep(bytes) {
                    self.kept.bytes += bytes;
                    self.kept.modules.insert(
                        part.to_owned(),
                        KeptModule {
                            binding,
                            slots: previous,
                        },
                    );
                }
                return Ok(digest.clone());
            }
        }
        let encoded = encode_interface_module_from(members.iter().map(|&position| bodies.open(position)))
            .map_err(PartError::Codec)?;
        let digest = self.publish_part(part, &encoded)?;
        let bytes = encoded.len();
        if self.can_keep(bytes)
            && let Some(slots) = bodies.retained_slots(members)
        {
            self.kept.bytes += bytes;
            let binding = PartCharge {
                digest: digest.clone(),
                bytes,
            };
            self.kept.modules.insert(part.to_owned(), KeptModule { binding, slots });
        }
        Ok(digest)
    }

    /// Count all retained predecessor and successor bytes before lending another part to the worker.
    fn can_keep(&self, bytes: usize) -> bool {
        self.retain_parts
            && self
                .kept
                .bytes
                .saturating_add(self.prior_kept.bytes)
                .saturating_add(bytes)
                <= MAX_KEPT_BYTES
    }

    /// Authenticate a previous part through the selected immutable store extent.
    fn selected(&self, part: &str) -> Result<Vec<u8>, PartError> {
        let products = self
            .products
            .ok_or_else(|| PartError::Io("interface part has no selected store".into()))?;
        let path = products.directory().join(format!("{part}{INTERFACE_PART_SUFFIX}"));
        let digest = self
            .previous
            .get(part)
            .ok_or_else(|| PartError::Io("interface part has no selected digest".into()))?;
        let expected = hex::decode(digest)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| PartError::Io("interface part has an invalid selected digest".into()))?;
        products.selected_page(&path, &expected).map_err(PartError::Io)
    }

    /// Write one changed part. The report's index becomes visible only after all referenced parts have settled.
    fn publish_part(&mut self, part: &str, encoded: &[u8]) -> Result<String, PartError> {
        let digest = format!("{:x}", Sha256::digest(encoded));
        self.write(&format!("{part}{INTERFACE_PART_SUFFIX}"), encoded)
            .map_err(PartError::Io)?;
        self.written += 1;
        Ok(digest)
    }

    /// Commit the report root last. Failed or refused assembly cannot publish a partial interface.
    fn finish(mut self, directory: InterfaceParts) -> Result<(), String> {
        use std::fmt::Write as _;

        let encoded = encode_native_interface(&NativeInterface {
            plan: directory.encode()?,
        })?;
        let mut index = String::new();
        for (part, digest) in directory.parts {
            writeln!(&mut index, "{part}\t{digest}").map_err(|error| error.to_string())?;
        }
        self.write(INTERFACE_PARTS, index.as_bytes())?;
        self.write(INTERFACE_REPORT, &encoded)?;
        let cost = internal_models::NativeInterfaceCost {
            bytes: self
                .bytes
                .try_into()
                .map_err(|_| "interface bytes exceed the cost domain")?,
            write_ns: self
                .nanos
                .try_into()
                .map_err(|_| "interface time exceeds the cost domain")?,
            parts: self
                .written
                .try_into()
                .map_err(|_| "interface parts exceed the cost domain")?,
        };
        let encoded = incan_semantics_core::incan_call!(internal_models::encode_native_interface_cost(&cost))?;
        file_access::write_file(self.report.join(INTERFACE_COST), encoded)?;
        if self.products.is_some()
            && let Ok(mut kept) = KEPT.lock()
        {
            *kept = self.kept;
        }
        Ok(())
    }

    /// Account for report payload writes at the compiler boundary.
    fn write(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let started = Instant::now();
        file_access::write_file(self.report.join(name), bytes)?;
        self.nanos += started.elapsed().as_nanos();
        self.bytes += bytes.len();
        Ok(())
    }
}

/// Compare existing placed products against the exact roster order before retaining their module binding.
fn same_members(
    previous: &[FunctionSlot],
    current: &[usize],
    bodies: &(impl PublicationBodies + ?Sized),
) -> Result<bool, PartError> {
    if previous.len() != current.len() {
        return Ok(false);
    }
    for (retained, &position) in previous.iter().zip(current) {
        if !bodies.matches_retained(position, retained).map_err(PartError::Io)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Read a complete report produced without a predecessor, for local comparisons and compiler tests.
pub fn read_report_plan(report: &Path, encoded: &[u8]) -> Result<Plan, String> {
    resolve_report_plan(encoded, |part| {
        file_access::read_file(report.join(format!("{part}{INTERFACE_PART_SUFFIX}"))).map_err(String::from)
    })
}

/// Restore an interface against its selected part values, including recorded seed interfaces.
pub fn resolve_report_plan(encoded: &[u8], open: impl FnMut(&str) -> Result<Vec<u8>, String>) -> Result<Plan, String> {
    let interface = incan_mir_plan_native::decode_native_interface(encoded)?;
    match InterfaceParts::decode(&interface.plan) {
        Ok(directory) => directory.restore(open),
        Err(current) => incan_mir_plan_native::decode_record_plan(&interface.plan).map_err(|_| current),
    }
}
