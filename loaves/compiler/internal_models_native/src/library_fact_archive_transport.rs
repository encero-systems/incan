//! Write a library fact archive from the producer's exact checked rows and signature cells.

use std::collections::BTreeMap;
use std::ops::Range;

use sha2::{Digest, Sha256};

use super::{
    CRUMB_REFERENCE_ROW, DirectoryProfile, FactRange, MAX_INDEX_BYTES, RecordFamily, SharedSchema,
    SignatureExtentWriter, encode_directory, shared_schema, split_address, wire_length,
};
use crate::library_declaration_cells::read_frame;
use crate::library_declaration_rows::EmittedDeclaration;
use crate::library_declaration_rows::archive::DeclarationIdentities;

/// Admit the publisher's declared singleton forms during the existing one input-identity census.
fn declared_roots(ordered: &[(String, RecordFamily, Vec<u8>)]) -> Result<(bool, bool), String> {
    let mut typed_install = false;
    let mut typed_contract = false;
    for (key, family, value) in ordered {
        if *family == RecordFamily::InstallRecord {
            let (schema, _) = crate::library_install_record::schema()?;
            if !value.starts_with(schema) {
                return Err(format!(
                    "install record selected form {} differs from supported form {}",
                    crate::hex_text::hexlify(&value[..value.len().min(32)]),
                    crate::hex_text::hexlify(schema)
                ));
            }
            typed_install = true;
        }
        if *family == RecordFamily::ContractMetadata && split_address(key)?.1 == 0 {
            let (schema, _) = crate::library_contract_record::schema()?;
            if !value.starts_with(schema) {
                return Err(format!(
                    "contract metadata selected form {} differs from supported form {}",
                    crate::hex_text::hexlify(&value[..value.len().min(32)]),
                    crate::hex_text::hexlify(schema)
                ));
            }
            typed_contract = true;
        }
    }
    Ok((typed_contract, typed_install))
}

/// Choose only the physical placement. Logical records and their model and revision checks stay identical.
pub(super) fn encode_transport(
    mut ordered: Vec<(String, RecordFamily, Vec<u8>)>,
    shared: Option<&mut SignatureExtentWriter>,
) -> Result<(Vec<u8>, String, bool), String> {
    let (typed_contract, typed_install) = declared_roots(&ordered)?;
    ordered.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let use_atlas = typed_contract && shared.is_some();
    let (signatures, declarations) = shared_signatures(&ordered, use_atlas)?;
    let mut declarations = declarations.into_iter().peekable();
    let extents = if signatures.is_empty() || !use_atlas {
        Vec::new()
    } else {
        let writer = shared.ok_or("missing shared signature writer")?;
        signatures
            .keys()
            .map(|cell| writer.select(cell))
            .collect::<Result<Vec<_>, _>>()?
    };
    let profile = match (typed_contract, typed_install, signatures.is_empty()) {
        (true, install, empty) => DirectoryProfile::Contract {
            install,
            implementations: !empty,
        },
        (false, true, true) => DirectoryProfile::TypedInstall,
        (false, true, false) => DirectoryProfile::SharedInstallImplementations,
        (false, false, true) => DirectoryProfile::TypedVocabulary,
        (false, false, false) => DirectoryProfile::SharedVocabularyImplementations,
    };
    let mut kinds = Vec::new();
    let mut ranges: Vec<FactRange> = Vec::with_capacity(ordered.len());
    let mut output = Vec::new();
    let mut identities = DeclarationIdentities::default();
    let mut previous = None;
    let mut schema = SharedSchema::default();
    for (position, (key, family, bytes)) in ordered.iter().enumerate() {
        if previous == Some(key) {
            return Err(format!("repeated compiler record `{key}`"));
        }
        let prepared = if declarations.peek().is_some_and(|entry| entry.position == position) {
            declarations.next()
        } else {
            None
        };
        let (index, name) = if let Some(entry) = &prepared {
            (entry.ordinal, entry.name)
        } else {
            let (_, index, name) = split_address(key)?;
            (index, name)
        };
        if kinds.last() != Some(family) {
            kinds.push(*family);
            schema = shared_schema(*family, profile)?;
        }
        let schema = schema.at(index, &name)?;
        let slot = u32::try_from(kinds.len() - 1).map_err(|error| error.to_string())?;
        let payload = if let Some(entry) = &prepared {
            entry.declaration.payload()
        } else {
            schema
                .payload(bytes)?
                .filter(|payload| !payload.is_empty())
                .ok_or_else(|| format!("empty or invalid schema for compiler record `{key}`; republish with its declared compiler model"))?
        };
        // Keep the logical revision shared with the Bakery. Only the transport uses archive-local identity slots.
        let start = output.len();
        if schema.shared_implementations || (!extents.is_empty() && schema.declaration) {
            let prepared = prepared.ok_or_else(|| format!("missing signature census for compiler record `{key}`"))?;
            let slot = signatures.get(&payload[prepared.signature.clone()]).copied();
            identities.write_implementation(&prepared.declaration, prepared.signature, slot, &mut output)?;
        } else if schema.declaration {
            let declaration = match prepared {
                Some(entry) => entry.declaration,
                None => EmittedDeclaration::new(payload)?,
            };
            identities.write_row(&declaration, &mut output)?;
        } else {
            output.extend_from_slice(payload);
        }
        ranges.push((
            slot,
            index,
            name,
            Sha256::digest(bytes).into(),
            wire_length(output.len() - start)?,
        ));
        previous = Some(key);
    }
    let index = encode_directory(kinds, ranges, identities.into_symbols(), signatures, &extents, profile)?;
    let length = wire_length(index.len())?;
    if length > MAX_INDEX_BYTES {
        return Err("library record set index exceeds its byte limit".into());
    }
    let directory_digest = format!("{:x}", Sha256::digest(&index));
    output.extend(index);
    output.extend_from_slice(&length.to_le_bytes());
    Ok((output, directory_digest, !extents.is_empty()))
}

/// A census declaration's admitted row and the exact cell needed by signature transport.
struct PreparedSignature<'a> {
    position: usize,
    ordinal: u64,
    name: [u8; 32],
    declaration: EmittedDeclaration<'a>,
    signature: Range<usize>,
}

/// The deterministic map of admitted signature cells to physical transport slots.
type SignatureSlots<'a> = BTreeMap<&'a [u8], usize>;

/// Select locally shared signatures or shared extents and retain their admitted row framing for emission.
fn shared_signatures(
    records: &[(String, RecordFamily, Vec<u8>)],
    use_atlas: bool,
) -> Result<(SignatureSlots<'_>, Vec<PreparedSignature<'_>>), String> {
    let mut duplicates = BTreeMap::new();
    let mut prepared = Vec::new();
    for (position, (key, family, bytes)) in records.iter().enumerate() {
        if !use_atlas && *family != RecordFamily::TraitImplementation {
            continue;
        }
        let (_, ordinal, name) = split_address(key)?;
        let schema = shared_schema(*family, DirectoryProfile::TypedSurface)?.at(ordinal, &name)?;
        if !schema.declaration {
            continue;
        }
        let payload = schema
            .payload(bytes)?
            .ok_or_else(|| format!("invalid implementation row {key}"))?;
        let declaration = EmittedDeclaration::new(payload)?;
        let signature = declaration.signature_cell()?;
        let cell = &payload[signature.clone()];
        prepared.push(PreparedSignature {
            position,
            ordinal,
            name,
            declaration,
            signature,
        });
        let mut framed = cell;
        let value = read_frame(&mut framed)?;
        let shared = if use_atlas {
            cell.len() >= 64 && crate::library_signature_wire::is_typed(value)
        } else {
            value.starts_with(CRUMB_REFERENCE_ROW)
        };
        if framed.is_empty() && shared {
            duplicates
                .entry(cell)
                .and_modify(|seen| *seen = true)
                .or_insert(use_atlas);
        }
    }
    let slots = duplicates
        .into_iter()
        .filter_map(|(cell, duplicate)| duplicate.then_some(cell))
        .enumerate()
        .map(|(slot, cell)| (cell, slot))
        .collect();
    Ok((slots, prepared))
}

#[cfg(test)]
mod tests {
    use super::{RecordFamily, shared_signatures};
    use crate::library_declaration_rows::{
        LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
    };
    use crate::library_fact_families::record_address;
    use crate::library_native_constant;

    /// Atlas selection retains the original typed declaration frame and an addressable signature cell.
    #[test]
    fn shared_signature_census_retains_the_original_row_and_cell() -> Result<(), String> {
        let family = RecordFamily::Const;
        let name = "probe::LIMIT";
        let signature = library_native_constant::encode(Some(name), "int", &[3; 32])?;
        let bytes = encode_library_declaration(
            &LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Const,
                identity: name.to_owned(),
            },
            LibraryDeclarationRow {
                language: "rust".to_owned(),
                library: "probe".to_owned(),
                exported: true,
                signature: signature.clone(),
                signature_positions: None,
                references: Vec::new(),
                storage: None,
                body_digest: None,
            },
        )?;
        let records = [(record_address(family, 7, name), family, bytes)];
        let (slots, prepared) = shared_signatures(&records, true)?;
        let [entry] = prepared.as_slice() else {
            return Err("missing prepared declaration".into());
        };
        assert_eq!((entry.position, entry.ordinal), (0, 7));
        let payload = entry.declaration.payload();
        let cell = &payload[entry.signature.clone()];
        assert!(cell.ends_with(&signature));
        assert_eq!(slots.get(cell), Some(&0));
        assert!(std::ptr::eq(
            payload.as_ptr(),
            records[0].2[records[0].2.len() - payload.len()..].as_ptr(),
        ));
        let (local_slots, local_prepared) = shared_signatures(&records, false)?;
        assert!(local_slots.is_empty() && local_prepared.is_empty());
        Ok(())
    }
}
