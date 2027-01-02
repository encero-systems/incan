//! Positioned function rows share text, native types and call targets within their module.
//!
//! The profile digest binds the declared field order and the enum alternatives. In the row, the text and typed
//! dictionaries and nominal references precede the functions that read them. References within a typed dictionary are
//! backward-only. Each function is materialized and restored before reading the next one.

use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::rc::Rc;

use super::function::{project_positioned_function, restore_positioned_function};
use super::module_bytes::{Input, put_count, put_signed, put_unsigned};
use super::module_schema::{Body, Cell, Field, Profile, Revision, Table};
use super::shape_authority::{decode_shape_authority, encode_shape_authority};
use crate::nominal::{NominalKind, NominalReference, NominalRemap, bind_module_remap, capture_module_remap};
use crate::plan::{Function, FunctionSlot};
use crate::positions::WirePositions;
use crate::wire::{Wire, WireField, required, text};

const MODULE_CELLS: usize = 16_777_216;
const MODULE_TEXT_BYTES: usize = 134_217_728;
const DEPTH: usize = 128;
/// Bind the new required authority section; earlier modules are absent, without an earlier-form reader.
const SHAPE_AUTHORITY_FORM: &[u8] = b"incan.positioned-shapes/1\n";

/// Encode positioned functions in their joined order, using only module-local ordinals.
pub(super) fn encode<Body: Deref<Target = Function>>(
    members: impl ExactSizeIterator<Item = Result<Body, String>>,
) -> Result<Vec<u8>, String> {
    let profile = Profile::get()?;
    let mut writer = Writer::new(profile);
    let mut remap = capture_module_remap();
    let mut functions = Vec::new();
    put_count(members.len(), &mut functions);
    for function in members {
        let function = function?;
        let wire = project_positioned_function(&function, &mut remap)
            .map_err(|error| format!("{}: {error}", function.name))?;
        writer.shape(profile.function, wire, &mut functions)?;
    }

    let shapes = crate::shape_authority::ShapeScope::finish(&mut remap.shapes)?;
    let authority = encode_shape_authority(&shapes)?;
    let mut nominals = writer.write_nominals(remap.references);
    let mut output = Vec::new();
    output.extend_from_slice(SHAPE_AUTHORITY_FORM);
    output.extend_from_slice(profile.digest(writer.revision));
    put_count(authority.len(), &mut output);
    output.extend_from_slice(&authority);
    write_dictionary(writer.text, &mut output, String::as_bytes);
    output.append(&mut nominals);
    for table in writer.tables {
        write_dictionary(table, &mut output, Vec::as_slice);
    }
    output.append(&mut functions);
    Ok(output)
}

/// Read the exact versioned profile and restore the positioned functions without creating boxed function envelopes.
pub(super) fn decode(row: &[u8]) -> Result<Vec<FunctionSlot>, String> {
    let mut bodies = ModuleBodies::open(row)?;
    let mut functions = Vec::with_capacity(bodies.count);
    for _ in 0..bodies.count {
        functions.push(bodies.read()?.into());
    }
    bodies.finish()?;
    Ok(functions)
}

/// Verify publication against the original body reader without retaining a second decoded module.
pub(super) fn verify<Body: Deref<Target = Function>>(
    row: &[u8],
    expected: impl ExactSizeIterator<Item = Result<Body, String>>,
) -> Result<(), String> {
    let mut bodies = ModuleBodies::open(row)?;
    if bodies.count != expected.len() {
        return Err("native interface codec changed a positioned module".into());
    }
    for function in expected {
        if bodies.read()? != *function? {
            return Err("native interface codec changed a positioned module".into());
        }
    }
    bodies.finish()
}

/// The immutable row and the dictionaries shared by each successive body read.
struct ModuleBodies<'a> {
    input: Input<'a>,
    reader: Reader<'static>,
    remap: NominalRemap,
    positions: WirePositions,
    count: usize,
}

impl<'a> ModuleBodies<'a> {
    /// Validate the profile and all shared declarations before making a function visible.
    fn open(row: &'a [u8]) -> Result<Self, String> {
        let profile = Profile::get()?;
        let mut input = Input::new(row, MODULE_CELLS, MODULE_TEXT_BYTES);
        if input.take(SHAPE_AUTHORITY_FORM.len())? != SHAPE_AUTHORITY_FORM {
            return Err("INCAN-NATIVE-SHAPE-AUTHORITY: positioned module has no current shape authority; rebuild the native request".into());
        }
        let revision = profile.revision(input.take(profile.digest(Revision::Original).len())?)?;
        let authority_size = input.index()?;
        let authority = std::sync::Arc::new(decode_shape_authority(input.take(authority_size)?)?);
        let mut reader = Reader::new(profile, revision);
        reader.read_text(&mut input)?;
        let mut remap = bind_module_remap(reader.read_nominals(&mut input)?, MODULE_TEXT_BYTES);
        remap.shapes = Some(crate::shape_authority::ShapeScope::Restore(authority));
        for table in Table::ALL {
            reader.read_table(table, &mut input)?;
        }
        let count = input.count()?;
        Ok(Self {
            input,
            reader,
            remap,
            positions: WirePositions::preserve(),
            count,
        })
    }

    /// Restore the next body using the already authenticated declarations and offset budget.
    fn read(&mut self) -> Result<Function, String> {
        let mut height = 0;
        let function = self
            .reader
            .shape(self.reader.profile.function, &mut self.input, 0, &mut height, false)?;
        restore_positioned_function(&function, &self.positions, &mut self.remap)
    }

    /// Refuse trailing bytes after the caller has consumed the full declared roster.
    fn finish(self) -> Result<(), String> {
        self.input.finish()
    }
}

/// Write dictionary values in their assigned order, retaining the existing payload allocation until it is emitted.
fn write_dictionary<T>(values: HashMap<T, usize>, output: &mut Vec<u8>, bytes: impl Fn(&T) -> &[u8]) {
    let mut ordered: Vec<_> = values.into_iter().collect();
    ordered.sort_unstable_by_key(|(_, ordinal)| *ordinal);
    put_count(ordered.len(), output);
    for (value, _) in ordered {
        let data = bytes(&value);
        put_count(data.len(), output);
        output.extend_from_slice(data);
    }
}

/// The writer owns each distinct string or encoded dictionary entry once, keyed by its complete stored value.
struct Writer<'a> {
    profile: &'a Profile,
    revision: Revision,
    text: HashMap<String, usize>,
    tables: [HashMap<Vec<u8>, usize>; 3],
}

impl<'a> Writer<'a> {
    /// Start empty dictionaries for one module.
    fn new(profile: &'a Profile) -> Self {
        Self {
            profile,
            revision: Revision::Original,
            text: HashMap::new(),
            tables: std::array::from_fn(|_| HashMap::new()),
        }
    }

    /// Move a string into the module dictionary or reuse the ordinal of its existing allocation.
    fn text_ordinal(&mut self, text: String) -> usize {
        let next = self.text.len();
        *self.text.entry(text).or_insert(next)
    }

    /// Lend the path from the Plan until the first span requires its dictionary entry.
    fn file_ordinal(&mut self, file: &str) -> usize {
        if let Some(&ordinal) = self.text.get(file) {
            return ordinal;
        }
        self.text_ordinal(file.to_owned())
    }

    /// Keep the exact native position and name behind every module-local nominal ordinal.
    fn write_nominals(&mut self, references: Vec<NominalReference>) -> Vec<u8> {
        let mut bytes = Vec::new();
        put_count(references.len(), &mut bytes);
        for reference in references {
            bytes.push(match reference.kind {
                NominalKind::Model => 0,
                NominalKind::Enum => 1,
                NominalKind::Static => 2,
            });
            put_signed(reference.index, &mut bytes);
            put_count(self.text_ordinal(reference.name), &mut bytes);
        }
        bytes
    }

    /// Encode a shape's payload in declaration order. A table occurrence replaces its temporary bytes with an index.
    fn shape(&mut self, shape: usize, value: Wire, output: &mut Vec<u8>) -> Result<(), String> {
        let shape = &self.profile.shapes[shape];
        let start = output.len();
        match (&shape.body, value) {
            (Body::Record(fields), Wire::Record(values)) => self.fields(fields, values, output)?,
            (Body::Enum(variants), Wire::Enum(identity, values)) => {
                self.variant(variants, &identity, values, output)?;
            }
            (Body::Enum(variants), Wire::RevisedEnum(identity, _, values)) => {
                self.variant(variants, identity, values, output)?;
            }
            _ => return Err("positioned module cell differs from its declared shape".into()),
        }
        if let Some(table) = shape.table {
            let entries = &mut self.tables[table.index()];
            let ordinal = if let Some(&ordinal) = entries.get(&output[start..]) {
                ordinal
            } else {
                let ordinal = entries.len();
                entries.insert(output[start..].to_vec(), ordinal);
                ordinal
            };
            output.truncate(start);
            put_count(ordinal, output);
        }
        Ok(())
    }

    /// Encode a closed alternative with a schema-local tag.
    fn variant(
        &mut self,
        variants: &[super::module_schema::Variant],
        identity: &[u8],
        values: Vec<WireField>,
        output: &mut Vec<u8>,
    ) -> Result<(), String> {
        let (index, variant) = variants
            .iter()
            .enumerate()
            .find(|(_, variant)| variant.identity == identity)
            .ok_or("undeclared positioned module alternative")?;
        self.revision = self.revision.max(variant.revision);
        put_count(index, output);
        self.fields(&variant.fields, values, output)
    }

    /// Match the projection's field identities before omitting them from the stored row.
    fn fields(&mut self, fields: &[Field], values: Vec<WireField>, output: &mut Vec<u8>) -> Result<(), String> {
        if fields.len() != values.len() {
            return Err("wrong positioned module field count".into());
        }
        for (field, value) in fields.iter().zip(values) {
            if field.identity != value.identity {
                return Err("positioned module field has the wrong identity".into());
            }
            self.cell(&field.cell, value.value, output)?;
        }
        Ok(())
    }

    /// Project scalars and containers under the exact declared field contract.
    fn cell(&mut self, cell: &Cell, value: Wire, output: &mut Vec<u8>) -> Result<(), String> {
        match (cell, value) {
            (Cell::Shape(shape), value) => self.shape(*shape, value, output)?,
            (Cell::Text, Wire::Text(text)) => {
                put_count(self.text_ordinal(text), output);
            }
            (Cell::Float, Wire::Float(64, bits)) if bits.len() == 8 => output.extend_from_slice(&bits),
            (Cell::Binary, Wire::Binary(bytes)) => {
                put_count(bytes.len(), output);
                output.extend_from_slice(&bytes);
            }
            (Cell::Text, Wire::SourceFile(file)) => put_count(self.file_ordinal(file.as_str()), output),
            (Cell::Flag, Wire::Boolean(flag)) => output.push(u8::from(flag)),
            (Cell::Signed, Wire::Signed(number)) => {
                put_signed(i64::try_from(number).map_err(|e| e.to_string())?, output)
            }
            (Cell::Unsigned, Wire::Unsigned(number)) => {
                put_unsigned(u64::try_from(number).map_err(|e| e.to_string())?, output)
            }
            (Cell::Byte, Wire::Unsigned(number)) => output.push(u8::try_from(number).map_err(|e| e.to_string())?),
            (Cell::List(item), Wire::List(values)) => {
                put_count(values.len(), output);
                for value in values {
                    self.cell(item, value, output)?;
                }
            }
            (Cell::Optional(_), Wire::NoneValue) => output.push(0),
            (Cell::Optional(item), Wire::Some(values)) => {
                let [value] = values.try_into().map_err(|_| "invalid positioned module option")?;
                output.push(1);
                self.cell(item, value, output)?;
            }
            _ => return Err("invalid positioned module field value".into()),
        }
        Ok(())
    }
}

/// A shared decoded cell plus the limits charged whenever a function reads it.
struct Entry {
    value: Rc<Wire>,
    cells: usize,
    text_bytes: usize,
    depth: usize,
}

/// One module's shared projection tables. Dropping the reader frees the transient projections.
struct Reader<'a> {
    profile: &'a Profile,
    revision: Revision,
    text: Vec<(Rc<Wire>, usize)>,
    tables: [Vec<Entry>; 3],
}

impl<'a> Reader<'a> {
    /// Prepare a reader whose lookup tables will be filled in dependency order.
    fn new(profile: &'a Profile, revision: Revision) -> Self {
        Self {
            profile,
            revision,
            text: Vec::new(),
            tables: std::array::from_fn(|_| Vec::new()),
        }
    }

    /// Materialize each UTF-8 string exactly once. Indexed path references borrow this text through a shared handle.
    fn read_text(&mut self, input: &mut Input<'_>) -> Result<(), String> {
        let count = input.count()?;
        input.charge(count)?;
        self.text.reserve(count);
        let mut seen = HashSet::new();
        for _ in 0..count {
            let length = input.index()?;
            let data = input.take(length)?;
            if !seen.insert(data) {
                return Err("duplicate positioned module text".into());
            }
            let text = std::str::from_utf8(data).map_err(|error| error.to_string())?;
            input.charge_text(length)?;
            self.text.push((Rc::new(Wire::Text(text.to_owned())), length));
        }
        Ok(())
    }

    /// Resolve each nominal ordinal to its exact position and native name in the selected unit.
    fn read_nominals(&self, input: &mut Input<'_>) -> Result<Vec<NominalReference>, String> {
        let count = input.count()?;
        input.charge(count)?;
        let mut references = Vec::with_capacity(count);
        let mut seen = HashSet::new();
        for _ in 0..count {
            let kind = match input.byte()? {
                0 => NominalKind::Model,
                1 => NominalKind::Enum,
                2 => NominalKind::Static,
                _ => return Err("unknown positioned module nominal kind".into()),
            };
            let index = input.signed()?;
            let ordinal = input.index()?;
            if !seen.insert((kind, index, ordinal)) {
                return Err("duplicate positioned module nominal reference".into());
            }
            let (name, length) = self.text.get(ordinal).ok_or("unknown positioned module nominal name")?;
            input.charge_text(*length)?;
            references.push(NominalReference {
                kind,
                index,
                name: text(name)?,
            });
        }
        Ok(references)
    }

    /// Decode entries against already available tables and withhold forward references, duplicates and extra bytes.
    fn read_table(&mut self, table: Table, input: &mut Input<'_>) -> Result<(), String> {
        let count = input.count()?;
        let shape = table.shape()?;
        let mut seen = HashSet::new();
        for _ in 0..count {
            let length = input.index()?;
            let bytes = input.take(length)?;
            if !seen.insert(bytes) {
                return Err("duplicate positioned module cell".into());
            }
            let before = input.elements;
            let text_before = input.text_bytes;
            let mut cell = Input::new(bytes, before, text_before);
            let mut depth = 0;
            let value = self.shape(shape, &mut cell, 0, &mut depth, false)?;
            input.elements = cell.elements;
            input.text_bytes = cell.text_bytes;
            cell.finish()?;
            self.tables[table.index()].push(Entry {
                value: Rc::new(value),
                cells: before - input.elements,
                text_bytes: text_before - input.text_bytes,
                depth,
            });
        }
        Ok(())
    }

    /// Reconstruct one declared record or positional alternative, borrowing shared entries from the module tables.
    fn shape(
        &self,
        shape: usize,
        input: &mut Input<'_>,
        depth: usize,
        height: &mut usize,
        share: bool,
    ) -> Result<Wire, String> {
        let shape = &self.profile.shapes[shape];
        if share && let Some(table) = shape.table {
            let entry = self.tables[table.index()]
                .get(input.index()?)
                .ok_or("unknown positioned module cell")?;
            input.charge(entry.cells)?;
            input.charge_text(entry.text_bytes)?;
            check_depth(depth + entry.depth, height)?;
            return Ok(Wire::Shared(Rc::clone(&entry.value)));
        }
        input.charge(1)?;
        check_depth(depth, height)?;
        match &shape.body {
            Body::Record(fields) => Ok(Wire::Record(self.fields(fields, input, depth, height)?)),
            Body::Enum(variants) => {
                let variant = variants
                    .get(input.index()?)
                    .filter(|variant| variant.revision <= self.revision)
                    .ok_or("unknown positioned module alternative")?;
                Ok(Wire::Enum(
                    variant.identity.to_vec(),
                    self.fields(&variant.fields, input, depth, height)?,
                ))
            }
        }
    }

    /// Restore fields in identity order for both record and alternative accessors.
    fn fields(
        &self,
        fields: &[Field],
        input: &mut Input<'_>,
        depth: usize,
        height: &mut usize,
    ) -> Result<Vec<WireField>, String> {
        let mut values = Vec::with_capacity(fields.len());
        for field in fields {
            values.push(required(
                field.identity,
                self.cell(&field.cell, input, depth + 1, height)?,
            ));
        }
        values.sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
        Ok(values)
    }

    /// Decode one declared field and bound its allocation before visiting child cells.
    fn cell(&self, cell: &Cell, input: &mut Input<'_>, depth: usize, height: &mut usize) -> Result<Wire, String> {
        if let Cell::Shape(shape) = cell {
            return self.shape(*shape, input, depth, height, true);
        }
        input.charge(1)?;
        check_depth(depth, height)?;
        Ok(match cell {
            Cell::Text => {
                let (text, length) = self.text.get(input.index()?).ok_or("unknown positioned module text")?;
                input.charge_text(*length)?;
                Wire::Shared(Rc::clone(text))
            }
            Cell::Float => Wire::Float(64, input.take(8)?.to_vec()),
            Cell::Binary => {
                let length = input.index()?;
                input.charge_text(length)?;
                Wire::Binary(input.take(length)?.to_vec())
            }
            Cell::Flag => Wire::Boolean(read_flag(input)?),
            Cell::Signed => Wire::integer(input.signed()?),
            Cell::Unsigned => Wire::Unsigned(u128::from(input.unsigned()?)),
            Cell::Byte => Wire::Unsigned(u128::from(input.byte()?)),
            Cell::List(item) => {
                let count = input.count()?;
                let mut values = Vec::with_capacity(count);
                for _ in 0..count {
                    values.push(self.cell(item, input, depth + 1, height)?);
                }
                Wire::List(values)
            }
            Cell::Optional(item) if read_flag(input)? => Wire::Some(vec![self.cell(item, input, depth + 1, height)?]),
            Cell::Optional(_) => Wire::NoneValue,
            Cell::Shape(_) => return Err("positioned module shape was not selected".into()),
        })
    }
}

/// Charge the complete expanded depth, including subtrees reached by ordinal.
fn check_depth(depth: usize, height: &mut usize) -> Result<(), String> {
    if depth > DEPTH {
        return Err("positioned module exceeds its nesting allowance".into());
    }
    *height = (*height).max(depth);
    Ok(())
}

/// Admit the two canonical boolean encodings used by flags and optional values.
fn read_flag(input: &mut Input<'_>) -> Result<bool, String> {
    match input.byte()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("invalid positioned module flag".into()),
    }
}
