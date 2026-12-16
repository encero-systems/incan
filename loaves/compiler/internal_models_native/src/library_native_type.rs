//! Checked Rust nominal declarations and structural evidence in a typed signature cell.

use std::sync::LazyLock;

use incan_lang::interop::metadata::{RustItemKind, RustMethodSig, RustThreadSafety, RustTypeInfo};
use internal_models_bindings::{Description, Metadata, Value};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_declaration_index::{decode_unsigned, unsigned};
use crate::library_declaration_rows::LibraryDeclarationKind;
use crate::library_native_function;
use crate::library_trait_implementation::{open_option, option, strings, texts};

mod fields;
mod shapes;
use fields::{defaults, list, optional_text, read_optional_text, tuple};

const SELECTOR: &[u8] = b"librty\0";
const DIGEST: &[u8] = b"digest";
const KIND: &[u8] = b"kind__";
const PATH: &[u8] = b"path__";
const PROOF: &[u8] = b"proof_";
const SLOTS: &[u8] = b"slots_";

static DESCRIPTION: LazyLock<Description> = LazyLock::new(|| {
    let shape = shapes::LAYOUT;
    let method = library_native_function::CALLABLE_LAYOUT;
    let size = fields::SIZE;
    let completeness = fields::COMPLETENESS;
    let derives = fields::DERIVES;
    let references = fields::REFERENCES;
    let ty = format!(
        "option<tuple<boolean,{size},{size},list<string>,list<option<string>>,{references},{derives},boolean,option<string>,{completeness},list<tuple<string,{method},list<string>,option<string>>>,list<tuple<string,string,{shape}>>,list<tuple<string,list<{shape}>,list<string>,list<string>,list<u8>>>>>"
    );
    model_description(
        SELECTOR,
        "compiler.library.rust-nominal-signature/1",
        &[
            ModelField::new(DIGEST, "signature_digest", "option<binary>"),
            ModelField::new(KIND, "native_type", &ty),
            ModelField::new(PATH, "path", "option<string>"),
            ModelField::new(
                PROOF,
                "thread_safety",
                "option<tuple<option<string>,list<string>,list<option<string>>,option<list<string>>,list<tuple<u32,boolean,boolean>>>>",
            ),
            ModelField::new(SLOTS, "implementations", "list<u32>"),
        ],
    )
});

/// An independently selected nominal declaration and its references into the common declaration directory.
pub struct NominalSignature<'a> {
    /// Definition spelling selected by Rustc, if present.
    pub path: Option<&'a str>,
    /// Checked type layout and source-facing native member signatures.
    pub info: Option<&'a RustTypeInfo>,
    /// Producer's exact Rust declaration signature digest.
    pub digest: Option<&'a [u8; 32]>,
    /// Alias target and binders are stored in the separate substitution payload.
    pub alias: bool,
    /// Ordinary implementation ordinals in the declaration's checked directory order.
    pub implementations: &'a [u32],
    /// Checked thread-safety evidence, if it is independently available for this owner.
    pub structural: Option<StructuralSignature<'a>>,
}

/// The native structural proof and its own ordered references to implementation rows.
pub struct StructuralSignature<'a> {
    /// Rustc's owner path for these structural facts.
    pub path: Option<&'a str>,
    /// Structural inputs and the implementation evidence used by Rustc.
    pub evidence: &'a RustThreadSafety,
    /// The common directory's exact ordinal for each selected implementation witness.
    pub implementations: &'a [u32],
}

/// Store type facts, alias-independent layout and structural evidence without embedding any generic metadata.
pub fn encode(signature: NominalSignature<'_>) -> Result<Vec<u8>, String> {
    let proof = signature.structural.map(structural).transpose()?;
    encode_graph_row(
        SELECTOR,
        &DESCRIPTION,
        vec![
            required_value(
                DIGEST,
                option(signature.digest.map(|digest| Value::Binary(digest.to_vec()))),
            ),
            required_value(KIND, option(signature.info.map(|ty| type_info(ty, signature.alias)))),
            required_value(PATH, optional_text(signature.path)),
            required_value(PROOF, option(proof)),
            required_value(
                SLOTS,
                Value::List(
                    signature
                        .implementations
                        .iter()
                        .map(|&slot| unsigned(u64::from(slot)))
                        .collect(),
                ),
            ),
        ],
    )
}

/// Project the native type fields without repeating source alias substitution or implementation bytes.
fn type_info(info: &RustTypeInfo, alias: bool) -> Value {
    Value::Tuple(vec![
        Value::Boolean(info.has_lifetime_params),
        fields::size(info.native_sized.as_ref()),
        fields::size(info.native_meta_sized.as_ref()),
        texts(if alias { &[] } else { &info.type_params }),
        defaults(&info.type_param_defaults),
        Value::List(
            info.mutable_reference_type_params
                .iter()
                .map(fields::reference)
                .collect(),
        ),
        Value::List(info.expanded_derive_traits.iter().map(fields::derive).collect()),
        Value::Boolean(info.has_const_params),
        optional_text(if alias { None } else { info.alias_target.as_deref() }),
        fields::completeness(&info.metadata_completeness),
        Value::List(info.methods.iter().map(method).collect()),
        Value::List(info.fields.iter().map(fields::field).collect()),
        Value::List(info.variants.iter().map(fields::variant).collect()),
    ])
}

/// Preserve the member's declaring impl specialization alongside its callable contract.
fn method(method: &RustMethodSig) -> Value {
    Value::Tuple(vec![
        Value::Text(method.name.clone()),
        library_native_function::callable(&method.signature),
        texts(&method.impl_type_params),
        optional_text(method.impl_self_type.as_deref()),
    ])
}

/// Store only the structural proof's own flags and edges, never another copy of a template.
fn structural(proof: StructuralSignature<'_>) -> Result<Value, String> {
    let evidence = proof.evidence;
    if evidence.implementations.len() != proof.implementations.len() {
        return Err("native structural evidence has a mismatched implementation inventory".into());
    }
    let edges = evidence
        .implementations
        .iter()
        .zip(proof.implementations)
        .map(|(item, &slot)| {
            Value::Tuple(vec![
                unsigned(u64::from(slot)),
                Value::Boolean(item.negative),
                Value::Boolean(item.complete),
            ])
        });
    Ok(Value::Tuple(vec![
        optional_text(proof.path),
        texts(&evidence.type_params),
        defaults(&evidence.type_param_defaults),
        option(evidence.parts.as_deref().map(texts)),
        Value::List(edges.collect()),
    ]))
}

/// Recover the same semantic signature used by predecessor consumers, independently of the physical cell.
pub fn read_metadata(bytes: Vec<u8>, kind: LibraryDeclarationKind) -> Result<Metadata, String> {
    if !bytes.starts_with(b"CRMB\x01") {
        return crate::library_fact_values::read_embedded(bytes);
    }
    let values = decode_graph_row(&bytes, SELECTOR, &DESCRIPTION, 5)?;
    let Ok([digest, ty, path, proof, slots]) =
        <[Value; 5]>::try_from(values.into_iter().map(|field| field.value).collect::<Vec<_>>())
    else {
        return Err("invalid native nominal signature fields".into());
    };
    let digest = decode_digest(digest)?;
    let path = read_optional_text(path)?;
    let ty = open_option(ty)?.map(read_type_info).transpose()?;
    if ty.is_some() != digest.is_some() {
        return Err("native nominal type and signature digest disagree".into());
    }
    let implementations = list(slots, slot)?;
    let structural = open_option(proof)?.map(read_structural).transpose()?;
    let (thread_safety, structural_implementations) = structural.unzip();
    let has_type = ty.is_some();
    let predecessor = TypeProjection {
        path,
        kind: ty.map(RustItemKind::Type),
        signature_digest: digest.as_ref().map(|digest| crate::hex_text::hexlify(digest)),
        implementation_slots: has_type.then_some(implementations),
        thread_safety,
        structural_implementations,
    };
    let mut metadata = crate::library_fact_values::project(&predecessor)?;
    if kind == LibraryDeclarationKind::TypeAlias {
        remove_alias_fields(&mut metadata)?;
    }
    Ok(metadata)
}

/// Restore a checked type without reopening any referenced implementation or alias target.
fn read_type_info(value: Value) -> Result<RustTypeInfo, String> {
    let [
        Value::Boolean(has_lifetime_params),
        native_sized,
        native_meta_sized,
        type_params,
        params_defaults,
        mutable,
        derives,
        Value::Boolean(has_const_params),
        alias_target,
        completeness,
        methods,
        fields,
        variants,
    ] = tuple(value)?
    else {
        return Err("invalid native nominal type fields".into());
    };
    Ok(RustTypeInfo {
        has_lifetime_params,
        native_sized: fields::read_size(native_sized)?,
        native_meta_sized: fields::read_size(native_meta_sized)?,
        type_params: strings(type_params)?,
        type_param_defaults: list(params_defaults, read_optional_text)?,
        mutable_reference_type_params: list(mutable, fields::read_reference)?,
        expanded_derive_traits: list(derives, fields::read_derive)?,
        has_const_params,
        alias_target: read_optional_text(alias_target)?,
        metadata_completeness: fields::read_completeness(completeness)?,
        methods: list(methods, read_method)?,
        implemented_traits: Vec::new(),
        fields: list(fields, fields::read_field)?,
        variants: list(variants, fields::read_variant)?,
    })
}

/// Reopen an inherent method within the checked type and the native impl that declared it.
fn read_method(value: Value) -> Result<RustMethodSig, String> {
    let [Value::Text(name), signature, impl_params, impl_self] = tuple(value)? else {
        return Err("invalid native nominal signature method".into());
    };
    Ok(RustMethodSig {
        name,
        signature: library_native_function::read_callable(signature)?,
        impl_type_params: strings(impl_params)?,
        impl_self_type: read_optional_text(impl_self)?,
    })
}

/// Restore the structural proof and preserve the independently checked status of each template edge.
fn read_structural(value: Value) -> Result<(StructuralProjection, Vec<(u32, bool, bool)>), String> {
    let [path, params, type_defaults, parts, edges] = tuple(value)?;
    let edges = list(edges, |value| {
        let [ordinal, Value::Boolean(negative), Value::Boolean(complete)] = tuple(value)? else {
            return Err("invalid native structural implementation edge".into());
        };
        Ok((slot(ordinal)?, negative, complete))
    })?;
    let proof = StructuralProjection {
        path: read_optional_text(path)?,
        kind: RustItemKind::ThreadSafety(RustThreadSafety {
            type_params: strings(params)?,
            type_param_defaults: list(type_defaults, read_optional_text)?,
            parts: open_option(parts)?.map(strings).transpose()?,
            implementations: Vec::new(),
        }),
    };
    Ok((proof, edges))
}

/// Keep the exact optional native digest, never one derived from the transported type shape.
fn decode_digest(value: Value) -> Result<Option<[u8; 32]>, String> {
    match open_option(value)? {
        None => Ok(None),
        Some(Value::Binary(digest)) => digest
            .try_into()
            .map(Some)
            .map_err(|_| "invalid Rust signature digest width".into()),
        _ => Err("invalid native nominal signature digest".into()),
    }
}

/// Admit one ordinal before any consumer can address an implementation record.
fn slot(value: Value) -> Result<u32, String> {
    u32::try_from(decode_unsigned(value)?).map_err(|error| error.to_string())
}

/// Leave the alias's independently selected target and binder fields out of its predecessor signature.
fn remove_alias_fields(metadata: &mut Metadata) -> Result<(), String> {
    let Metadata::Map(fields) = metadata else {
        return Err("missing native alias signature fields".into());
    };
    let Some(Metadata::Map(kind)) = fields
        .iter_mut()
        .find(|field| field.key == "kind")
        .map(|field| &mut field.value)
    else {
        return Err("missing native alias signature kind".into());
    };
    let Some(Metadata::Map(fields)) = kind
        .iter_mut()
        .find(|field| field.key == "Type")
        .map(|field| &mut field.value)
    else {
        return Err("missing native alias signature type".into());
    };
    fields.retain(|field| !matches!(field.key.as_str(), "alias_target" | "type_params"));
    Ok(())
}

#[derive(Serialize)]
struct TypeProjection {
    path: Option<String>,
    kind: Option<RustItemKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    implementation_slots: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_safety: Option<StructuralProjection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    structural_implementations: Option<Vec<(u32, bool, bool)>>,
}

#[derive(Serialize)]
struct StructuralProjection {
    path: Option<String>,
    kind: RustItemKind,
}
