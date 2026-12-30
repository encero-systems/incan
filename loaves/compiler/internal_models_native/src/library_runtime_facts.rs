//! Typed compiler records for executable membership and the runtime callables those units select.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::RuntimeCallableBinding;
use incan_semantics_core::executable_representation::{CoverageReason, DeclarationCoverage};
use internal_models_bindings::{Description, IntegerValue, Metadata, Value, crumb_message, description_hash};
use serde::{Deserialize, Serialize};

use crate::crumb_rows::{ModelField, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::library_fact_families::RecordFamily;
use crate::library_fact_values::project;

const PUBLIC: &[u8] = b"libpub\0";
const BINDINGS: &[u8] = b"librbs\0";
const BINDING: &[u8] = b"librbi\0";
const RANGE: &[u8] = b"libxrg\0";
const IDENTITIES: &[u8] = b"idents";
const CALLABLES: &[u8] = b"calls_";
const CANONICAL: &[u8] = b"canoni";
const PATH: &[u8] = b"path__";
const COVERAGE: &[u8] = b"coverg";
const FRAGMENT: &[u8] = b"fragmt";
const EXPORTED: &[u8] = b"public";
const SURFACE: &[u8] = b"surfce";

/// One exactly selected executable declaration range.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RangeRecord {
    /// Digest of the executable sidecar that owns this range.
    pub surface_digest: String,
    /// Checked declaration authorized at this address.
    pub identity: CanonicalSymbolId,
    /// Whether a consumer may use the declaration as an executable root.
    pub public: bool,
    /// Authorization and requirements specific to this declaration.
    pub coverage: DeclarationCoverage,
    /// Exact fragment digest when the coverage supplies a payload.
    pub fragment_digest: Option<String>,
}

/// Shared Crumb description of one independently selected runtime fact family.
struct Shape {
    family: RecordFamily,
    selector: &'static [u8],
    description: Description,
    hash: Vec<u8>,
}

static SHAPES: LazyLock<Result<[Shape; 4], String>> = LazyLock::new(|| {
    Ok([
        Shape::new(
            RecordFamily::PublicIdentities,
            PUBLIC,
            &[ModelField::new(IDENTITIES, "identities", "list<binary>")],
        )?,
        Shape::new(
            RecordFamily::RuntimeBindings,
            BINDINGS,
            &[ModelField::new(CALLABLES, "bindings", "list<tuple<string,binary>>")],
        )?,
        Shape::new(
            RecordFamily::RuntimeBinding,
            BINDING,
            &[
                ModelField::new(CANONICAL, "canonical", "binary"),
                ModelField::new(PATH, "path", "string"),
            ],
        )?,
        Shape::new(
            RecordFamily::ExecutableRange,
            RANGE,
            &[
                ModelField::new(CANONICAL, "identity", "binary"),
                ModelField::new(
                    COVERAGE,
                    "coverage",
                    "tuple<u8,option<tuple<u64,u64,list<binary>>>,option<u8>,option<binary>>",
                ),
                ModelField::new(FRAGMENT, "fragment_digest", "option<binary>"),
                ModelField::new(EXPORTED, "public", "boolean"),
                ModelField::new(SURFACE, "surface_digest", "binary"),
            ],
        )?,
    ])
});

impl Shape {
    /// Bind an exact address family and its storage shape once for every reader.
    fn new(family: RecordFamily, selector: &'static [u8], fields: &[ModelField]) -> Result<Self, String> {
        let path = format!("compiler.library.{}/1", family.as_str());
        let description = model_description(selector, &path, fields);
        let hash = description_hash(&description.metadata, &mut operation_budget(0)?, false)
            .map_err(|error| crumb_message(&error))?
            .digest;
        Ok(Self {
            family,
            selector,
            description,
            hash,
        })
    }

    /// Write one checked membership or callable fact with its exact model prefix.
    fn encode<const N: usize>(&self, values: [(&[u8], Value); N]) -> Result<Vec<u8>, String> {
        let fields = values
            .into_iter()
            .map(|(key, value)| required_value(key, value))
            .collect();
        let mut bytes = self.hash.clone();
        bytes.extend(encode_graph_row(self.selector, &self.description, fields)?);
        Ok(bytes)
    }

    /// Move the exact shape's selected cells into their checked projection.
    fn cells<const N: usize>(&self, bytes: &[u8]) -> Result<[Value; N], String> {
        let fields = decode_graph_row(bytes, self.selector, &self.description, N)?
            .into_iter()
            .map(|field| field.value)
            .collect::<Vec<_>>();
        fields.try_into().map_err(|_| "invalid runtime fact field count".into())
    }
}

/// Select the requested family's shared description when this codec owns it.
fn shape(family: RecordFamily) -> Result<Option<&'static Shape>, String> {
    if !matches!(
        family,
        RecordFamily::PublicIdentities
            | RecordFamily::RuntimeBindings
            | RecordFamily::RuntimeBinding
            | RecordFamily::ExecutableRange
    ) {
        return Ok(None);
    }
    Ok(SHAPES
        .as_ref()
        .map_err(Clone::clone)?
        .iter()
        .find(|shape| family == shape.family))
}

/// Authenticate exact runtime record shapes through the archive's surface-schema roster.
pub fn schema(family: RecordFamily) -> Result<Option<(&'static [u8], &'static [u8])>, String> {
    Ok(shape(family)?.map(|shape| (shape.hash.as_slice(), shape.selector)))
}

/// Retain the checked canonical ordering of all public executable declarations.
pub fn encode_public_identities(identities: &BTreeSet<CanonicalSymbolId>) -> Result<Vec<u8>, String> {
    let shape = shape(RecordFamily::PublicIdentities)?.ok_or("missing public identities shape")?;
    shape.encode([(IDENTITIES, Value::List(identities.iter().map(identity).collect()))])
}

/// Retain the complete runtime callable roster in source path order.
pub fn encode_runtime_bindings(bindings: &[RuntimeCallableBinding]) -> Result<Vec<u8>, String> {
    let shape = shape(RecordFamily::RuntimeBindings)?.ok_or("missing runtime bindings shape")?;
    let values = bindings
        .iter()
        .map(|item| Value::Tuple(vec![Value::Text(item.path.clone()), identity(&item.canonical)]));
    shape.encode([(CALLABLES, Value::List(values.collect()))])
}

/// Store one independently addressable runtime callable path.
pub fn encode_runtime_binding(binding: &RuntimeCallableBinding) -> Result<Vec<u8>, String> {
    let shape = shape(RecordFamily::RuntimeBinding)?.ok_or("missing runtime binding shape")?;
    shape.encode([
        (CANONICAL, identity(&binding.canonical)),
        (PATH, Value::Text(binding.path.clone())),
    ])
}

/// Publish executable coverage and digest authority at the exact checked declaration address.
pub fn encode_executable_range(range: &RangeRecord) -> Result<Vec<u8>, String> {
    let shape = shape(RecordFamily::ExecutableRange)?.ok_or("missing executable range shape")?;
    let fragment = range.fragment_digest.as_deref().map(digest).transpose()?;
    shape.encode([
        (CANONICAL, identity(&range.identity)),
        (COVERAGE, coverage(&range.coverage)),
        (FRAGMENT, optional(fragment)),
        (EXPORTED, Value::Boolean(range.public)),
        (SURFACE, digest(&range.surface_digest)?),
    ])
}

/// Restore the current typed facts for existing logical consumers and canonical digest verification.
pub fn decode(bytes: &[u8]) -> Result<Option<Metadata>, String> {
    for shape in SHAPES.as_ref().map_err(Clone::clone)? {
        let Some(row) = bytes.strip_prefix(shape.hash.as_slice()) else {
            continue;
        };
        let value = match shape.family {
            RecordFamily::PublicIdentities => {
                let [Value::List(identities)] = shape.cells(row)? else {
                    return Err("invalid library public identities".into());
                };
                let mut selected = BTreeSet::new();
                for value in identities {
                    let identity = decode_identity(value)?;
                    if selected.last().is_some_and(|prior| prior >= &identity) {
                        return Err("public executable identities are not in checked order".into());
                    }
                    selected.insert(identity);
                }
                project(&selected)?
            }
            RecordFamily::RuntimeBindings => {
                let [Value::List(bindings)] = shape.cells(row)? else {
                    return Err("invalid library runtime bindings".into());
                };
                let selected = bindings.into_iter().map(binding).collect::<Result<Vec<_>, _>>()?;
                project(&selected)?
            }
            RecordFamily::RuntimeBinding => {
                let [canonical, Value::Text(path)] = shape.cells(row)? else {
                    return Err("invalid library runtime binding".into());
                };
                project(&RuntimeCallableBinding {
                    path,
                    canonical: decode_identity(canonical)?,
                })?
            }
            RecordFamily::ExecutableRange => {
                let [target, coverage, fragment, Value::Boolean(public), surface] = shape.cells(row)? else {
                    return Err("invalid executable range fields".into());
                };
                project(&RangeRecord {
                    surface_digest: digest_spelling(surface)?,
                    identity: decode_identity(target)?,
                    public,
                    coverage: read_coverage(coverage)?,
                    fragment_digest: open_optional(fragment)?.map(digest_spelling).transpose()?,
                })?
            }
            _ => return Err("unknown runtime fact family".into()),
        };
        return Ok(Some(value));
    }
    Ok(None)
}

/// Write the one active executable coverage alternative and its typed payload.
fn coverage(value: &DeclarationCoverage) -> Value {
    let (tag, bounds, reason, owner) = match value {
        DeclarationCoverage::Covered {
            offset,
            length,
            requirements,
        } => (
            0,
            optional(Some(Value::Tuple(vec![
                unsigned(*offset),
                unsigned(*length),
                Value::List(requirements.iter().map(identity).collect()),
            ]))),
            Value::NoneValue,
            Value::NoneValue,
        ),
        DeclarationCoverage::Uncovered(reason) => (
            1,
            Value::NoneValue,
            optional(Some(unsigned(reason_slot(*reason)))),
            Value::NoneValue,
        ),
        DeclarationCoverage::TypeContext { owner } => {
            (2, Value::NoneValue, Value::NoneValue, optional(Some(identity(owner))))
        }
        DeclarationCoverage::CompilerProvided => (3, Value::NoneValue, Value::NoneValue, Value::NoneValue),
    };
    Value::Tuple(vec![unsigned(tag), bounds, reason, owner])
}

/// Recover the coverage selected by the discriminator, refusing contradictory payloads.
fn read_coverage(value: Value) -> Result<DeclarationCoverage, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid executable coverage".into());
    };
    let Ok([tag, bounds, reason, owner]) = <[Value; 4]>::try_from(fields) else {
        return Err("invalid executable coverage fields".into());
    };
    match (
        number(tag)?,
        open_optional(bounds)?,
        open_optional(reason)?,
        open_optional(owner)?,
    ) {
        (0, Some(Value::Tuple(bounds)), None, None) => {
            let Ok([offset, length, Value::List(requirements)]) = <[Value; 3]>::try_from(bounds) else {
                return Err("invalid covered executable range".into());
            };
            Ok(DeclarationCoverage::Covered {
                offset: number(offset)?,
                length: number(length)?,
                requirements: requirements
                    .into_iter()
                    .map(decode_identity)
                    .collect::<Result<Vec<_>, _>>()?,
            })
        }
        (1, None, Some(reason), None) => {
            let reason = match number(reason)? {
                0 => CoverageReason::UnsupportedConstruct,
                1 => CoverageReason::PrivateDependency,
                2 => CoverageReason::UnresolvedReference,
                3 => CoverageReason::RequiredDeclarationUnavailable,
                4 => CoverageReason::NoExecutableDeclaration,
                _ => return Err("unknown executable coverage refusal".into()),
            };
            Ok(DeclarationCoverage::Uncovered(reason))
        }
        (2, None, None, Some(owner)) => Ok(DeclarationCoverage::TypeContext {
            owner: decode_identity(owner)?,
        }),
        (3, None, None, None) => Ok(DeclarationCoverage::CompilerProvided),
        _ => Err("executable coverage fields disagree with its alternative".into()),
    }
}

/// Assign an explicit versioned slot to each checked refusal.
fn reason_slot(reason: CoverageReason) -> u64 {
    match reason {
        CoverageReason::UnsupportedConstruct => 0,
        CoverageReason::PrivateDependency => 1,
        CoverageReason::UnresolvedReference => 2,
        CoverageReason::RequiredDeclarationUnavailable => 3,
        CoverageReason::NoExecutableDeclaration => 4,
    }
}

/// Store one checked SHA-256 authority in its fixed byte domain.
fn digest(spelling: &str) -> Result<Value, String> {
    let bytes = crate::hex_text::unhexlify(spelling)?;
    if bytes.len() != 32 || crate::hex_text::hexlify(&bytes) != spelling {
        return Err("invalid executable range digest".into());
    }
    Ok(Value::Binary(bytes))
}

/// Restore the canonical spelling after verifying the selected digest width.
fn digest_spelling(value: Value) -> Result<String, String> {
    match value {
        Value::Binary(bytes) if bytes.len() == 32 => Ok(crate::hex_text::hexlify(&bytes)),
        _ => Err("invalid executable range digest bytes".into()),
    }
}

/// Preserve the distinction between absent fragment authority and a present value.
fn optional(value: Option<Value>) -> Value {
    value.map_or(Value::NoneValue, |value| Value::Some(vec![value]))
}

/// Admit the optional payload in its declared domain.
fn open_optional(value: Value) -> Result<Option<Value>, String> {
    match value {
        Value::NoneValue => Ok(None),
        Value::Some(values) => match <[Value; 1]>::try_from(values) {
            Ok([value]) => Ok(Some(value)),
            _ => Err("invalid executable range option".into()),
        },
        _ => Err("expected executable range option".into()),
    }
}

/// Write a checked extent or alternative selector with an exact unsigned domain.
fn unsigned(number: u64) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(number)))
}

/// Recover a checked extent or alternative selector without accepting a textual spelling.
fn number(value: Value) -> Result<u64, String> {
    match value {
        Value::Integer(IntegerValue::Unsigned(number)) => u64::try_from(number).map_err(|error| error.to_string()),
        _ => Err("expected executable range unsigned field".into()),
    }
}

/// Read a caller binding from the complete runtime roster.
fn binding(value: Value) -> Result<RuntimeCallableBinding, String> {
    let Value::Tuple(fields) = value else {
        return Err("invalid runtime callable binding".into());
    };
    let Ok([Value::Text(path), canonical]) = <[Value; 2]>::try_from(fields) else {
        return Err("invalid runtime callable binding fields".into());
    };
    Ok(RuntimeCallableBinding {
        path,
        canonical: decode_identity(canonical)?,
    })
}

/// Reuse the canonical checked identity payload as one typed identity field.
fn identity(value: &CanonicalSymbolId) -> Value {
    Value::Binary(incan_semantics_core::emitted_symbol::encode_checked_declaration_bytes(
        value,
    ))
}

/// Check the exact canonical identity protocol before exposing the selected declaration.
fn decode_identity(value: Value) -> Result<CanonicalSymbolId, String> {
    let Value::Binary(bytes) = value else {
        return Err("invalid canonical runtime identity".into());
    };
    incan_semantics_core::emitted_symbol::decode_checked_declaration_bytes(&bytes).map_err(|error| error.to_string())
}

/// Borrow the same registered runtime description that encodes the addressed family.
pub(crate) fn publication_model(family: RecordFamily) -> Result<Option<(&'static [u8], &'static Description)>, String> {
    Ok(shape(family)?.map(|shape| (shape.selector, &shape.description)))
}

#[cfg(test)]
mod tests {
    use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

    use super::{
        BTreeSet, CanonicalSymbolId, DeclarationCoverage, RangeRecord, RuntimeCallableBinding, encode_executable_range,
        encode_public_identities, encode_runtime_binding, encode_runtime_bindings, project,
    };

    /// Old and current runtime rows select identical declarations, including coverage and fragment authorities.
    #[test]
    fn typed_library_runtime_facts_preserve_selected_values() -> Result<(), String> {
        let canonical = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Package {
                library: "prices".into(),
                module_path: vec!["amounts".into()],
            },
            declaration_name: "price".into(),
            kind: SemanticSourceTargetKind::Function,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(17, 44),
        };
        let identities = BTreeSet::from([canonical.clone()]);
        let binding = RuntimeCallableBinding {
            path: "prices::price".into(),
            canonical: canonical.clone(),
        };
        let bindings = [binding.clone()];
        let range = RangeRecord {
            surface_digest: "ab".repeat(32),
            identity: canonical,
            public: true,
            coverage: DeclarationCoverage::Covered {
                offset: 48,
                length: 60,
                requirements: Vec::new(),
            },
            fragment_digest: Some("cd".repeat(32)),
        };
        let cases = [
            (
                "public-identities",
                project(&identities)?,
                encode_public_identities(&identities)?,
            ),
            (
                "runtime-bindings",
                project(&bindings)?,
                encode_runtime_bindings(&bindings)?,
            ),
            ("runtime-binding", project(&binding)?, encode_runtime_binding(&binding)?),
            ("executable-range", project(&range)?, encode_executable_range(&range)?),
        ];
        for (family, value, typed) in cases {
            let prior = crate::library_fact_values::canonical_bytes(&value)?;
            let restored = crate::library_fact_values::read_value(&typed)?;
            assert_eq!(crate::library_fact_values::canonical_bytes(&restored)?, prior);
            println!("{family} logical bytes {} -> {}", prior.len(), typed.len());
        }
        Ok(())
    }
}
