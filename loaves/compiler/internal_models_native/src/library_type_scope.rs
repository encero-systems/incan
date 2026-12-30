//! Typed Loaf module type scopes selected by the existing named-record address.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use incan_semantics_core::{CanonicalSymbolId, SymbolNamespace, SymbolOrigin};
use internal_models_bindings::{Description, Metadata, Value, crumb_message, description_hash};
use serde::Serialize;

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};

const SELECTOR: &[u8] = b"libtys\0";
const MODULE: &[u8] = b"module";
const NAMES: &[u8] = b"names_";
const STANDARD: &[u8] = b"stndrd";

static SHAPE: LazyLock<Result<(Description, Vec<u8>), String>> = LazyLock::new(|| {
    let description = model_description(
        SELECTOR,
        "compiler.library.type-scope/1",
        &[
            ModelField::new(MODULE, "module", "list<string>"),
            ModelField::new(
                NAMES,
                "names",
                "list<tuple<string,list<string>,string,boolean,option<binary>>>",
            ),
            ModelField::new(STANDARD, "standard", "boolean"),
        ],
    );
    let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
        .map_err(|error| crumb_message(&error))?
        .digest;
    Ok((description, hash))
});

/// A published type spelling within one admitted Loaf module.
pub struct TypeSpelling {
    /// The spelling used by this module.
    pub spelling: String,
    /// The declaration's module path below the Loaf root.
    pub module: Vec<String>,
    /// The type or trait declaration's own spelling.
    pub name: String,
    /// Whether this spelling selects an independently published scoped declaration.
    pub scoped: bool,
    /// The checked identity, if the producer publishes one at that address.
    pub identity: Option<CanonicalSymbolId>,
}

/// Return the shared type-scope schema and its selector for authenticated range lookup.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    let (_, hash) = SHAPE.as_ref().map_err(Clone::clone)?;
    Ok((hash.as_slice(), SELECTOR))
}

/// Store the ordered spellings for one selected module, retaining absent canonical identities.
pub fn encode(
    module: Vec<String>,
    standard: bool,
    spellings: impl Iterator<Item = Result<TypeSpelling, String>>,
) -> Result<Vec<u8>, String> {
    let (description, hash) = SHAPE.as_ref().map_err(Clone::clone)?;
    let names = spellings
        .map(|spelling| {
            let spelling = spelling?;
            let identity = spelling.identity.map_or(Value::NoneValue, |value| {
                Value::Some(vec![Value::Binary(
                    incan_semantics_core::emitted_symbol::encode_checked_declaration_bytes(&value),
                )])
            });
            Ok(Value::Tuple(vec![
                Value::Text(spelling.spelling),
                path(spelling.module),
                Value::Text(spelling.name),
                Value::Boolean(spelling.scoped),
                identity,
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let row = encode_graph_row(
        SELECTOR,
        description,
        vec![
            required_value(MODULE, path(module)),
            required_value(NAMES, Value::List(names)),
            required_value(STANDARD, Value::Boolean(standard)),
        ],
    )?;
    let mut encoded = Vec::with_capacity(hash.len() + row.len());
    encoded.extend_from_slice(hash);
    encoded.extend(row);
    Ok(encoded)
}

/// Restore the selected scope's predecessor projection for legacy consumers and semantic hashing.
pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    let (description, hash) = SHAPE.as_ref().map_err(Clone::clone)?;
    let Some(row) = bytes.strip_prefix(hash.as_slice()) else {
        return Ok(None);
    };
    let mut fields = decode_graph_row(row, SELECTOR, description, 3)?.into_iter();
    let Some(module) = fields.next().filter(|field| field.identity == MODULE) else {
        return Err("invalid type scope module".into());
    };
    let Some(names) = fields.next().filter(|field| field.identity == NAMES) else {
        return Err("invalid type scope spellings".into());
    };
    let Some(standard) = fields.next().filter(|field| field.identity == STANDARD) else {
        return Err("invalid standard type scope field".into());
    };
    let (Value::List(names), Value::Boolean(standard)) = (names.value, standard.value) else {
        return Err("invalid type scope fields".into());
    };
    let mut by_spelling = BTreeMap::new();
    for row in names {
        let (spelling, resolved) = read_spelling(row)?;
        if by_spelling
            .last_key_value()
            .is_some_and(|(previous, _)| previous >= &spelling)
        {
            return Err("type scope spellings are not in canonical order".into());
        }
        by_spelling.insert(spelling, resolved);
    }
    crate::library_fact_values::project(&LegacyScope {
        module: read_path(module.value)?,
        standard,
        names: by_spelling,
    })
    .map(Some)
}

/// Decode one checked spelling without opening any other module's scope.
fn read_spelling(row: Value) -> Result<(String, LegacyType), String> {
    let Value::Tuple(fields) = row else {
        return Err("invalid type scope spelling row".into());
    };
    let Ok(
        [
            Value::Text(spelling),
            module,
            Value::Text(name),
            Value::Boolean(scoped),
            identity,
        ],
    ) = <[Value; 5]>::try_from(fields)
    else {
        return Err("invalid type scope spelling fields".into());
    };
    let identity = match identity {
        Value::NoneValue => None,
        Value::Some(items) => {
            let Ok([item]) = <[Value; 1]>::try_from(items) else {
                return Err("invalid type scope identity option".into());
            };
            Some(read_identity(item)?)
        }
        _ => return Err("invalid type scope identity field".into()),
    };
    Ok((
        spelling,
        LegacyType {
            module: read_path(module)?,
            name,
            scoped,
            identity,
        },
    ))
}

/// Reconstruct the exported canonical identity's old field names from its checked binary representation.
pub(crate) fn read_identity(value: Value) -> Result<LegacyIdentity, String> {
    let Value::Binary(bytes) = value else {
        return Err("invalid canonical type scope identity".into());
    };
    let value = incan_semantics_core::emitted_symbol::decode_checked_declaration_bytes(&bytes)
        .map_err(|error| error.to_string())?;
    if value.scope_discriminant.is_some() {
        return Err("type scope identity has a local scope discriminator".into());
    }
    let namespace = match value.namespace {
        SymbolNamespace::OrdinaryLexical => "ordinary_lexical",
        SymbolNamespace::Member => "member",
        SymbolNamespace::ModulePath => "module_path",
    };
    let origin = match value.origin {
        SymbolOrigin::Package { library, module_path } => LegacyOrigin::Package { library, module_path },
        SymbolOrigin::RustCrate(path) => LegacyOrigin::RustCrate { path },
        SymbolOrigin::Builtin => LegacyOrigin::Builtin,
        SymbolOrigin::Module(_) => return Err("type scope identity uses an unpublished module origin".into()),
    };
    Ok(LegacyIdentity {
        namespace,
        origin,
        declaration_name: value.declaration_name,
        kind: value.kind.as_str().to_owned(),
        declaration_span: LegacySpan {
            expansion: value.declaration_span.expansion,
            start: u64::try_from(value.declaration_span.start).map_err(|error| error.to_string())?,
            end: u64::try_from(value.declaration_span.end).map_err(|error| error.to_string())?,
        },
    })
}

/// Wrap a module path in the declared ordered string-list field.
pub(crate) fn path(value: Vec<String>) -> Value {
    Value::List(value.into_iter().map(Value::Text).collect())
}

/// Validate every component of the selected exported path.
pub(crate) fn read_path(value: Value) -> Result<Vec<String>, String> {
    let Value::List(parts) = value else {
        return Err("invalid type scope path".into());
    };
    parts
        .into_iter()
        .map(|part| match part {
            Value::Text(text) => Ok(text),
            _ => Err("invalid type scope path component".into()),
        })
        .collect()
}

// The predecessor's projection is needed only for consumers and semantic hashing. None of these names are stored.
#[derive(Serialize)]
struct LegacyScope {
    module: Vec<String>,
    standard: bool,
    names: BTreeMap<String, LegacyType>,
}

#[derive(Serialize)]
struct LegacyType {
    module: Vec<String>,
    name: String,
    scoped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    identity: Option<LegacyIdentity>,
}

#[derive(Serialize)]
pub(crate) struct LegacyIdentity {
    namespace: &'static str,
    origin: LegacyOrigin,
    declaration_name: String,
    kind: String,
    declaration_span: LegacySpan,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LegacyOrigin {
    Package { library: String, module_path: Vec<String> },
    RustCrate { path: Vec<String> },
    Builtin,
}

#[derive(Serialize)]
struct LegacySpan {
    expansion: Option<[u8; 32]>,
    start: u64,
    end: u64,
}

/// Borrow the registered current root and its exact description for publication field-index admission.
pub(crate) fn publication_model() -> Result<(&'static [u8], &'static Description), String> {
    Ok((SELECTOR, &SHAPE.as_ref().map_err(Clone::clone)?.0))
}
