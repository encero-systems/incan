//! Crumb schema for one compiler-checked signature reflection result.

use std::sync::LazyLock;

use crate::crumb_rows::{ModelField, model_description, operation_budget};
use crate::library_declaration_cells::{read_frame, write_length};
use crate::namespace_rows::{
    NamespaceAtom, checked_projection_fields, decode_prepared_checked_projection, encode_prepared_checked_projection,
};
use crate::plan_wire_rows::{PreparedWireReader, enum_schema, variant_schema};
use internal_models_bindings::{complete_view, take_mapped_bytes};

const ROOT: &[u8] = b"sigref\0";
const TYPE: &[u8] = b"sigtyp\0";
const DOC: &[u8] = b"sigpro\0";
const CRUMB_REFERENCE: &[u8] = b"CRMB\x01\x01\x00";

static READER: LazyLock<Result<PreparedWireReader, String>> = LazyLock::new(|| {
    let reflection = model_description(
        ROOT,
        "compiler.signature-reflection/2",
        &[
            ModelField::new(
                b"params",
                "parameters",
                "list<tuple<option<string>,string,enum@736967747970,boolean,boolean>>",
            ),
            ModelField::new(b"return", "return_type", "enum@736967747970"),
            ModelField::new(b"recvrs", "receiver", "option<tuple<string,string>>"),
            ModelField::new(b"typarm", "type_parameters", "list<string>"),
            ModelField::new(b"name__", "name", "option<string>"),
            ModelField::new(b"ident_", "identity", "option<string>"),
            ModelField::new(b"doc___", "documentation", "enum@73696770726f"),
            ModelField::new(b"sread_", "source_read", "option<tuple<string,string>>"),
            ModelField::new(
                b"pread_",
                "published_read",
                "option<tuple<string,string,option<binary>>>",
            ),
        ],
    );
    let types = enum_schema(
        TYPE,
        "compiler.signature-reflection.type/1",
        vec![
            variant_schema(b"disply", "Display", &[ModelField::new(b"value_", "name", "string")]),
            variant_schema(
                b"specal",
                "Specialized",
                &[ModelField::new(b"value_", "type", "enum@b0e0f36c4c22")],
            ),
        ],
    );
    let documentation = enum_schema(
        DOC,
        "compiler.signature-reflection.documentation/1",
        vec![
            variant_schema(b"absent", "None", &[]),
            variant_schema(
                b"source",
                "Source",
                &[ModelField::new(b"value_", "declaration", "string")],
            ),
            variant_schema(
                b"publsh",
                "Published",
                &[ModelField::new(b"value_", "prose", "record@fefefb4a64ba")],
            ),
        ],
    );
    let mut schemas = crate::namespace_schema::signature_reflection_type_descriptions();
    schemas.extend([reflection, types, documentation]);
    PreparedWireReader::create(ROOT, &schemas, "checked signature reflection")
});

static DICTIONARY: LazyLock<Result<Vec<u8>, String>> = LazyLock::new(|| {
    let reader = READER.as_ref().map_err(Clone::clone)?;
    let empty = reader.empty_envelope(&mut operation_budget(0)?)?;
    let (&count, dictionary) = payload(&empty)?
        .split_last()
        .ok_or("missing signature reflection dictionary")?;
    if count != 0 {
        return Err("invalid signature reflection dictionary envelope".into());
    }
    Ok(dictionary.to_vec())
});

/// Persist a typed reflection row. The checking profile binds its shared description dictionary once.
pub fn encode(value: &NamespaceAtom) -> Result<Vec<u8>, String> {
    let bytes = encode_prepared_checked_projection(READER.as_ref().map_err(Clone::clone)?, value)?;
    let expected = DICTIONARY.as_ref().map_err(Clone::clone)?;
    payload(&bytes)?
        .strip_prefix(expected.as_slice())
        .map(<[u8]>::to_vec)
        .ok_or("signature reflection row differs from its reference dictionary".into())
}

/// Restore the current checked type and documentation without replaying the source query.
pub fn decode(row: &[u8]) -> Result<NamespaceAtom, String> {
    decode_prepared_checked_projection(READER.as_ref().map_err(Clone::clone)?, &reference_envelope(row)?)
}

/// The independently selected published and project-source documentation witnesses of one checked query.
#[derive(Debug, PartialEq, Eq)]
pub struct SignatureReflectionReads {
    /// A selected Loaf binding, declaration anchor and observed parsed-documentation revision.
    pub published: Option<(String, String, String)>,
    /// A logical source module and its documentation owner, resolved through the compiler's project source map.
    pub source: Option<(String, String)>,
}

/// Read both documentation witnesses in one bounded view, without decoding signature types or prose.
pub fn signature_reflection_reads(record: Vec<u8>) -> Result<SignatureReflectionReads, String> {
    let mut bytes = reference_envelope(&record)?;
    let mapping = take_mapped_bytes(&mut bytes)?;
    let view = complete_view(&mapping).ok_or("missing checked signature reflection view")?;
    let reader = READER.as_ref().map_err(Clone::clone)?;
    let selected = checked_projection_fields(reader, &view, &[b"pread_".to_vec(), b"sread_".to_vec()])?;
    let Ok([published, source]) = <[NamespaceAtom; 2]>::try_from(selected) else {
        return Err("missing checked signature documentation read fields".into());
    };
    let published = optional_read(published)?.map(parse_read).transpose()?;
    let source = optional_read(source)?
        .map(|items| {
            let Ok([NamespaceAtom::Text(module), NamespaceAtom::Text(owner)]) = <[NamespaceAtom; 2]>::try_from(items)
            else {
                return Err("invalid source signature documentation read".to_owned());
            };
            Ok((module, owner))
        })
        .transpose()?;
    Ok(SignatureReflectionReads { published, source })
}

/// Admit an optional typed tuple without accepting a malformed current witness as absence.
fn optional_read(value: NamespaceAtom) -> Result<Option<Vec<NamespaceAtom>>, String> {
    match value {
        NamespaceAtom::Missing => Ok(None),
        NamespaceAtom::Present(values) => {
            let Ok([NamespaceAtom::TupleItems(items)]) = <[NamespaceAtom; 1]>::try_from(values) else {
                return Err("invalid signature documentation read option".into());
            };
            Ok(Some(items))
        }
        _ => Err("invalid signature documentation read field".into()),
    }
}

/// Unwrap the codec's reference frame without interpreting any reflection cells.
fn payload(bytes: &[u8]) -> Result<&[u8], String> {
    let mut framed = bytes
        .strip_prefix(CRUMB_REFERENCE)
        .ok_or("invalid signature reflection reference frame")?;
    let data = read_frame(&mut framed)?;
    if !framed.is_empty() {
        return Err("trailing signature reflection reference data".into());
    }
    Ok(data)
}

/// Bind a bounded physical row to its fixed complete reference dictionary before admitting a field.
fn reference_envelope(row: &[u8]) -> Result<Vec<u8>, String> {
    let dictionary = DICTIONARY.as_ref().map_err(Clone::clone)?;
    let length = dictionary
        .len()
        .checked_add(row.len())
        .ok_or("signature reflection row size overflow")?;
    let mut bytes = Vec::with_capacity(CRUMB_REFERENCE.len() + 8 + length);
    bytes.extend_from_slice(CRUMB_REFERENCE);
    write_length(&mut bytes, length);
    bytes.extend_from_slice(dictionary);
    bytes.extend_from_slice(row);
    Ok(bytes)
}

/// Restore an exact provider binding, declaration anchor and digest-or-absence witness.
pub fn parse_read(items: Vec<NamespaceAtom>) -> Result<(String, String, String), String> {
    let Ok([NamespaceAtom::Text(provider), NamespaceAtom::Text(anchor), revision]) =
        <[NamespaceAtom; 3]>::try_from(items)
    else {
        return Err("invalid published signature documentation read".into());
    };
    let revision = match revision {
        NamespaceAtom::Missing => "absent".to_owned(),
        NamespaceAtom::Present(values) => match <[NamespaceAtom; 1]>::try_from(values) {
            Ok([NamespaceAtom::Binary(bytes)]) if bytes.len() == 32 => crate::hex_text::hexlify(&bytes),
            _ => return Err("invalid signature documentation revision".into()),
        },
        _ => return Err("invalid signature documentation revision option".into()),
    };
    Ok((provider, anchor, revision))
}

#[cfg(test)]
mod tests {
    use super::{NamespaceAtom as Atom, SignatureReflectionReads, decode, encode, signature_reflection_reads};
    use crate::checker_records::{
        CHECKER_PROFILE, CanonicalField, CheckedFamily, CheckedRecord, CheckedReflection, decode_owned_record,
        encode_record,
    };
    use crate::namespace_rows::NamespaceField;

    /// Construct a Crumb field by the checked schema's stable member identity.
    fn field(key: &[u8; 6], value: Atom) -> NamespaceField {
        let identity = key.iter().fold(0, |identity, byte| identity << 8 | u64::from(*byte));
        NamespaceField { identity, value }
    }

    /// Preserve typed reflections beside indexed fields, storing repeated nominal names once, with or without a
    /// reflection.
    #[test]
    fn typed_signature_reflection_retains_its_published_read() -> Result<(), String> {
        let member = field(b"disply", Atom::Missing).identity;
        let doc = field(b"absent", Atom::Missing).identity;
        let value = Atom::Fields(vec![
            field(b"params", Atom::Items(Vec::new())),
            field(
                b"return",
                Atom::Alternative(member, vec![field(b"value_", Atom::Text("int".into()))]),
            ),
            field(b"recvrs", Atom::Missing),
            field(b"typarm", Atom::Items(Vec::new())),
            field(b"name__", Atom::Missing),
            field(b"ident_", Atom::Missing),
            field(b"doc___", Atom::Alternative(doc, Vec::new())),
            field(
                b"sread_",
                Atom::Present(vec![Atom::TupleItems(vec![
                    Atom::Text("prices".into()),
                    Atom::Text("price".into()),
                ])]),
            ),
            field(
                b"pread_",
                Atom::Present(vec![Atom::TupleItems(vec![
                    Atom::Text("dependency".into()),
                    Atom::Text("prices::price".into()),
                    Atom::Missing,
                ])]),
            ),
        ]);
        let reflection = encode(&value)?;
        assert!(matches!(decode(&reflection)?, Atom::Fields(_)));
        assert_eq!(
            signature_reflection_reads(reflection.clone())?,
            SignatureReflectionReads {
                published: Some(("dependency".into(), "prices::price".into(), "absent".into())),
                source: Some(("prices".into(), "price".into())),
            },
        );
        let mut record = CheckedRecord {
            held: vec![crate::CheckedHeldStore {
                graph: "owner-node".into(),
                node: 1,
                holder: "destination".into(),
                replaces: true,
                loans: vec![0, 2],
                sources: vec!["source".into()],
            }],
            profile: CHECKER_PROFILE.into(),
            owner: "probe".into(),
            root: format!("sha256:{}", "a1".repeat(32)),
            family: CheckedFamily::Local,
            fields: Vec::new(),
            native_layouts: Vec::new(),
            native_callbacks: Vec::new(),
            reflections: vec![CheckedReflection {
                node: "node".into(),
                record: reflection,
            }],
        };
        let nominal = "__incan_carrier_model_52_7075623a3a6f76656e5f70726f6a6563745f6c6962726172793a3a656e67696e655f77697265_12_5265636f72645368617065";
        record.fields = (0..16)
            .map(|index| CanonicalField {
                family: "type".into(),
                node: format!("node/{index:02}"),
                selector: "expr".into(),
                values: vec!["named".into(), nominal.into()],
            })
            .collect();
        let current = encode_record(&record).map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            current
                .windows(nominal.len())
                .filter(|bytes| *bytes == nominal.as_bytes())
                .count(),
            1
        );
        assert_eq!(
            decode_owned_record(&current, CHECKER_PROFILE, "probe").map_err(|error| format!("{error:?}"))?,
            record
        );
        // A positional row can no longer carry a reflection, in the typed or the older JSON spelling.
        let reflections = std::mem::take(&mut record.reflections);
        let plain = encode_record(&record).map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            plain
                .windows(nominal.len())
                .filter(|bytes| *bytes == nominal.as_bytes())
                .count(),
            1
        );
        assert_eq!(
            decode_owned_record(&plain, CHECKER_PROFILE, "probe").map_err(|error| format!("{error:?}"))?,
            record
        );
        // Native demands use their own typed Crumb field in both model variants.
        record.native_layouts = vec![
            crate::CheckedNativeLayout {
                owner: "demo::Opaque".into(),
                kind: crate::NativeLayoutKind::OpaqueCopy,
            },
            crate::CheckedNativeLayout {
                owner: "demo::Record".into(),
                kind: crate::NativeLayoutKind::Struct,
            },
            crate::CheckedNativeLayout {
                owner: "demo::Variants".into(),
                kind: crate::NativeLayoutKind::Enum,
            },
        ];
        record.native_callbacks = vec![crate::CheckedNativeCallback {
            owner: "demo::invoke".into(),
            slots: vec![(0, 1), (2, 0)],
        }];
        for reflected in [false, true] {
            if reflected {
                record.reflections = reflections.clone();
            }
            let encoded = encode_record(&record).map_err(|error| format!("{error:?}"))?;
            assert_eq!(
                decode_owned_record(&encoded, CHECKER_PROFILE, "probe").map_err(|error| format!("{error:?}"))?,
                record
            );
        }
        record.native_layouts.reverse();
        assert!(
            encode_record(&record).is_err(),
            "native demands must be uniquely ordered"
        );
        record.native_layouts.reverse();
        record.fields = vec![CanonicalField {
            family: "signature-reflection".into(),
            node: "node".into(),
            selector: "typed".into(),
            values: vec![crate::hex_text::hexlify(&reflections[0].record)],
        }];
        assert!(encode_record(&record).is_err());
        Ok(())
    }
}
