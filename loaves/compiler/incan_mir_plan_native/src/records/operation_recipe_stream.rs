//! Bound operation receipt roots while preserving the original owners and shared table positions.

use std::mem;

use internal_models_native::namespace_operation_sites::SiteOrdinal;

use crate::ExternalFunction;
use crate::nominal::NominalRemap;
use crate::positions::WirePositions;
use crate::wire::{Wire, read_list, read_owned_wire, required, wire_fields, write_wire};

use super::super::schema_operation_recipe::ROOT;
use super::super::wire_operation_recipe::{RecipePlacement, write_owner, write_part, write_site};
use super::super::wire_schema::OPERATION_RECIPE_SCHEMA;
use super::{BorrowedOperationFrame, FrameOperationRecipes, FrameOperationTable, OperationFrameSelector};

/// A frame's immutable table can cross boundaries without repeating its prefixes, effects, or checked payload.
pub(in crate::records) struct RecipePart {
    /// Exact declaration and source paired with these rows.
    pub(in crate::records) selector: OperationFrameSelector,
    /// Position among consecutive parts of this frame.
    pub(in crate::records) sequence: usize,
    /// Whether this part completes the frame's shared tables.
    pub(in crate::records) last: bool,
    /// Original lexical order, without repeating parent prefixes from preceding parts.
    pub(in crate::records) sites: Vec<internal_models_native::namespace_operation_sites::LexicalSite>,
    /// Original effect order, shared by every operation that names a position.
    pub(in crate::records) effects: Vec<super::OperationEffect>,
    /// Operation rows in their original declaration order.
    pub(in crate::records) operations: Vec<super::OperationRecipe>,
}

/// Admit a sequence of typed roots in one request. Only complete and validated frames reach its consumer.
#[derive(Default)]
pub struct OperationRecipeReader {
    previous: Option<usize>,
    partial: Option<PendingFrame>,
}

struct PendingFrame {
    selector: OperationFrameSelector,
    next: usize,
    sites: Vec<internal_models_native::namespace_operation_sites::LexicalSite>,
    table: FrameOperationTable,
}

impl OperationRecipeReader {
    /// Decode this owned root once using the same nominal placement as the accompanying declaration.
    pub fn read(
        &mut self,
        bytes: Vec<u8>,
        remap: &mut NominalRemap,
        externals: &[ExternalFunction],
        mut admit: impl FnMut(FrameOperationRecipes) -> Result<(), String>,
    ) -> Result<(), String> {
        let value = read_owned_wire(bytes, ROOT, &OPERATION_RECIPE_SCHEMA)?;
        let [frames] = wire_fields(&value, 1)? else {
            return Err("invalid native recipe root".into());
        };
        let mut placement = RecipePlacement {
            remap,
            externals,
            positions: WirePositions::preserve(),
        };
        for part in read_list(&frames.value, |frame| placement.read_part(frame))? {
            self.admit(part, &mut admit)?;
        }
        Ok(())
    }

    /// Refuse a truncated owner even if the outer request supplied a complete and valid checksum.
    pub fn finish(self) -> Result<(), String> {
        if self.partial.is_some() {
            return Err("native recipe extent ends inside a checked frame".into());
        }
        Ok(())
    }

    /// Join only the next part of the exact pending owner, and validate shared references once at its end.
    fn admit(
        &mut self,
        part: RecipePart,
        admit: &mut impl FnMut(FrameOperationRecipes) -> Result<(), String>,
    ) -> Result<(), String> {
        let pending = self.partial.get_or_insert_with(|| PendingFrame {
            selector: part.selector,
            next: 0,
            sites: Vec::new(),
            table: FrameOperationTable::default(),
        });
        if pending.selector != part.selector
            || pending.next != part.sequence
            || self.previous.is_some_and(|earlier| earlier >= part.selector.pending)
        {
            return Err("unordered, duplicate, or mismatched native recipe frame part".into());
        }
        if part.sequence == 0 && part.last {
            self.previous = Some(part.selector.pending);
            self.partial = None;
            let table = FrameOperationTable {
                sites: part.sites.into(),
                effects: part.effects,
                operations: part.operations,
            };
            table.validate().map_err(|why| frame_error(&part.selector, &why))?;
            return admit(FrameOperationRecipes {
                selector: part.selector,
                table,
            });
        }
        if part.sites.is_empty() && part.effects.is_empty() && part.operations.is_empty() {
            return Err("empty native recipe continuation".into());
        }
        pending.next += 1;
        pending.sites.extend(part.sites);
        pending.table.effects.extend(part.effects);
        pending.table.operations.extend(part.operations);
        if part.last {
            let Some(mut pending) = self.partial.take() else {
                return Err("missing native recipe continuation owner".into());
            };
            pending.table.sites = pending.sites.into();
            pending
                .table
                .validate()
                .map_err(|why| frame_error(&pending.selector, &why))?;
            self.previous = Some(part.selector.pending);
            admit(FrameOperationRecipes {
                selector: pending.selector,
                table: pending.table,
            })?;
        }
        Ok(())
    }
}

/// Name the pending owner and checked origin of a frame whose table failed validation.
fn frame_error(selector: &OperationFrameSelector, why: &str) -> String {
    format!(
        "{why} in the recipe of pending frame {} ({:?} of source {})",
        selector.pending, selector.origin, selector.source,
    )
}

/// Write bounded roots in placement order and consume each encoded root before building the next.
pub fn write_operation_recipe_roots<'a, 'index>(
    frames: impl Iterator<Item = BorrowedOperationFrame<'a>>,
    remap: &mut NominalRemap,
    externals: &[ExternalFunction],
    external_positions: impl Fn(&str) -> &'index [usize],
    mut write: impl FnMut(Vec<u8>) -> Result<(), String>,
) -> Result<(), String> {
    let mut placement = RecipePlacement {
        remap,
        externals,
        positions: WirePositions::preserve(),
    };
    let mut roots = Roots::new(&mut write);
    for frame in frames {
        let mut part = WritePart::new(frame.selector, 0);
        for site in frame.table.sites.iter() {
            roots.push(&mut part, Table::Sites, write_site(site)?)?;
        }
        for effect in &frame.table.effects {
            let bound = placement.bound_external(effect, &external_positions);
            roots.push(&mut part, Table::Effects, placement.write_effect(effect, bound)?)?;
        }
        for operation in &frame.table.operations {
            roots.push(
                &mut part,
                Table::Operations(operation.address.site),
                placement.write_operation(operation)?,
            )?;
        }
        roots.complete(part)?;
    }
    roots.flush()
}

#[derive(Clone, Copy)]
enum Table {
    Sites,
    Effects,
    Operations(SiteOrdinal),
}

struct WritePart {
    selector: OperationFrameSelector,
    sequence: usize,
    bytes: usize,
    nodes: usize,
    sites: Vec<Wire>,
    effects: Vec<Wire>,
    operations: Vec<Wire>,
    tail: Option<OperationTail>,
}

/// Contiguous operation rows beneath the most recent lexical prefix within this part.
struct OperationTail {
    site: SiteOrdinal,
    start: usize,
    bytes: usize,
    nodes: usize,
}

impl WritePart {
    /// Allocate lists only when the corresponding typed table contributes rows to a root.
    fn new(selector: OperationFrameSelector, sequence: usize) -> Self {
        Self {
            selector,
            sequence,
            bytes: FRAME_HEADER,
            nodes: FRAME_NODES,
            sites: Vec::new(),
            effects: Vec::new(),
            operations: Vec::new(),
            tail: None,
        }
    }

    /// Move the trailing site into its continuation when the whole site so far and the next input fit together.
    fn continue_at(&mut self, table: Table, bytes: usize, nodes: usize) -> Self {
        let mut next = Self::new(self.selector, self.sequence + 1);
        let Table::Operations(site) = table else { return next };
        let Some(tail) = self.tail.as_ref().filter(|tail| tail.site == site) else {
            return next;
        };
        if (tail.start == 0 && self.sites.is_empty() && self.effects.is_empty())
            || !next.fits(tail.bytes + bytes, tail.nodes + nodes)
        {
            return next;
        }
        let Some(mut tail) = self.tail.take() else { return next };
        next.operations = self.operations.split_off(tail.start);
        self.bytes -= tail.bytes;
        self.nodes -= tail.nodes;
        next.bytes += tail.bytes;
        next.nodes += tail.nodes;
        tail.start = 0;
        next.tail = Some(tail);
        next
    }

    /// Check the root budget before committing a site or input to this part.
    fn fits(&self, bytes: usize, nodes: usize) -> bool {
        ROOT_HEADER + self.bytes + bytes <= ROOT_BYTES && self.nodes + nodes <= ROOT_NODES
    }

    /// Add the already encoded row and remember only the current lexical site's budget.
    fn push(&mut self, table: Table, row: Wire, bytes: usize, nodes: usize) {
        match table {
            Table::Sites => self.sites.push(row),
            Table::Effects => self.effects.push(row),
            Table::Operations(site) => {
                if self.tail.as_ref().is_none_or(|tail| tail.site != site) {
                    self.tail = Some(OperationTail {
                        site,
                        start: self.operations.len(),
                        bytes: 0,
                        nodes: 0,
                    });
                }
                if let Some(tail) = &mut self.tail {
                    tail.bytes += bytes;
                    tail.nodes += nodes;
                }
                self.operations.push(row);
            }
        }
        self.bytes += bytes;
        self.nodes += nodes;
    }

    /// Move the ordered wire rows into the part with the exact selected owner and continuation marker.
    fn finish(self, last: bool) -> Wire {
        Wire::Record(vec![
            required(b"owner_", write_owner(self.selector)),
            required(b"part__", write_part(self.sequence, last)),
            required(b"sites_", Wire::List(self.sites)),
            required(b"effect", Wire::List(self.effects)),
            required(b"ops___", Wire::List(self.operations)),
        ])
    }
}

/// One root under construction. The space reservations include field IDs, length prefixes, and the dictionary.
struct Roots<'a, Write> {
    write: &'a mut Write,
    frames: Vec<Wire>,
    bytes: usize,
    nodes: usize,
}

const ROOT_HEADER: usize = 32_768;
const FRAME_HEADER: usize = 512;
const FRAME_NODES: usize = 24;
const ROOT_BYTES: usize = (crate::wire::MAX_RECORD_BYTES as usize) / 2;
const ROOT_NODES: usize = 200_000;
const ROW_DEPTH: usize = 112;

impl<'a, Write: FnMut(Vec<u8>) -> Result<(), String>> Roots<'a, Write> {
    /// Keep a root's cost under both the byte and element writer and reader allowances.
    fn new(write: &'a mut Write) -> Self {
        Self {
            write,
            frames: Vec::new(),
            bytes: ROOT_HEADER,
            nodes: 0,
        }
    }

    /// Reserve room in this owner before attempting to pack it into the current root.
    fn push(&mut self, part: &mut WritePart, table: Table, row: Wire) -> Result<(), String> {
        let (bytes, nodes) = row_cost(&row, ROW_DEPTH)?;
        if bytes > ROOT_BYTES - ROOT_HEADER - FRAME_HEADER || nodes > ROOT_NODES - FRAME_NODES {
            return Err("one native recipe row exceeds its bounded root".into());
        }
        if !part.fits(bytes, nodes) {
            let continuation = part.continue_at(table, bytes, nodes);
            self.insert(mem::replace(part, continuation), false)?;
            self.flush()?;
        }
        part.push(table, row, bytes, nodes);
        Ok(())
    }

    /// Account for an empty issued table and seal the final part of every owner.
    fn complete(&mut self, part: WritePart) -> Result<(), String> {
        self.insert(part, true)
    }

    /// Keep a fitting frame together, even when it needs a new root after preceding owners.
    fn insert(&mut self, part: WritePart, last: bool) -> Result<(), String> {
        if self.bytes + part.bytes > ROOT_BYTES || self.nodes + part.nodes > ROOT_NODES {
            self.flush()?;
        }
        self.bytes += part.bytes;
        self.nodes += part.nodes;
        self.frames.push(part.finish(last));
        Ok(())
    }

    /// Encode, write, and release a completed root before accepting more typed values.
    fn flush(&mut self) -> Result<(), String> {
        if !self.frames.is_empty() {
            let frames = Wire::List(mem::take(&mut self.frames));
            let bytes = write_wire(
                ROOT,
                &OPERATION_RECIPE_SCHEMA,
                Wire::Record(vec![required(b"frames", frames)]),
            )?;
            (self.write)(bytes)?;
        }
        self.bytes = ROOT_HEADER;
        self.nodes = 0;
        Ok(())
    }
}

/// Compute a conservative bound from the logical writer nodes, retaining their allocations for the actual encode.
fn row_cost(wire: &Wire, depth: usize) -> Result<(usize, usize), String> {
    let Some(depth) = depth.checked_sub(1) else {
        return Err("native recipe row exceeds its bounded depth".into());
    };
    let mut cost = (64_usize, 1_usize);
    let mut add = |value: &Wire| -> Result<(), String> {
        let (bytes, nodes) = row_cost(value, depth)?;
        cost.0 = cost.0.saturating_add(bytes);
        cost.1 = cost.1.saturating_add(nodes);
        Ok(())
    };
    match wire.resolved() {
        Wire::NoneValue | Wire::Boolean(_) | Wire::Signed(_) | Wire::Unsigned(_) => {}
        Wire::Some(values) | Wire::List(values) | Wire::Tuple(values) => values.iter().try_for_each(&mut add)?,
        Wire::Record(fields) | Wire::Enum(_, fields) | Wire::RevisedEnum(_, _, fields) => {
            fields.iter().map(|field| &field.value).try_for_each(&mut add)?
        }
        Wire::Text(value) => cost.0 = cost.0.saturating_add(value.len()),
        Wire::SourceFile(value) => cost.0 = cost.0.saturating_add(value.as_str().len()),
        Wire::Binary(value) | Wire::Float(_, value) => cost.0 = cost.0.saturating_add(value.len()),
        Wire::Shared(_) | Wire::Other => return Err("unavailable native recipe wire row".into()),
    }
    Ok(cost)
}
