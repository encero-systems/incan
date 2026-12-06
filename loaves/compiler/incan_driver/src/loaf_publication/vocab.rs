//! Validate the producer's versioned Incan registration at the ordinary library publication boundary.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{CliError, CliResult};
use crate::unit::UnitDescription;
use incan_frontend::api_metadata::ApiDeclaration;
use incan_frontend::ast::{BindingKind, CallArg, Expr, FunctionDecl, ListEntry, Literal, Spanned, Statement};
use incan_frontend::library_manifest::{MemberVisibilityExport, VocabDesugarerArtifact, VocabExports, VocabProvenance};
use incan_frontend::loaf_index::{LoafIndex, LoafNamespace};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeCheckInfo;
use incan_semantics_core::CanonicalSymbolId;

/// The existing registration DTO accompanied by its producer identity and entry module.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparedRegistration {
    /// Project-relative vocabulary entry module, retained under the legacy descriptor field spelling.
    crate_path: String,
    /// The Loaf publishing these descriptors.
    package_name: String,
    /// RFC 124 identity of the producer's complete native registration unit.
    unit_identity: String,
    /// Descriptors computed by the producer's native Incan entry.
    metadata: incan_vocab::VocabMetadata,
    /// Verified native worker compiled from this entry, when custom expansion was requested.
    #[serde(default)]
    worker: Option<VocabDesugarerArtifact>,
}

/// Read a prepared registration without running any producer code in the compiler or its consumers.
/// The published manifest retains the supported schema and validates descriptor contents through its normal reader.
pub(crate) fn prepared_registration(unit: &UnitDescription) -> CliResult<Option<VocabExports>> {
    let Some(path) = &unit.vocab else {
        return Ok(None);
    };
    let bytes = std::fs::read(path)
        .map_err(|error| CliError::failure(format!("cannot read vocabulary {}: {error}", path.display())))?;
    let prepared: PreparedRegistration = serde_json::from_slice(&bytes)
        .map_err(|error| CliError::failure(format!("invalid vocabulary {}: {error}", path.display())))?;
    require_schema_version(prepared.metadata.metadata_version)?;
    if prepared.package_name != unit.package {
        return Err(CliError::failure("vocabulary registration belongs to another Loaf"));
    }
    if prepared.unit_identity.len() != 64 || !prepared.unit_identity.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(CliError::failure("vocabulary unit identity must be a SHA-256 digest"));
    }
    if prepared.metadata.desugarer.is_some() && prepared.worker.is_none() {
        return Err(CliError::failure(
            "vocabulary registration requires a compiled native desugar export",
        ));
    }
    Ok(Some(registration_exports(
        prepared.metadata,
        VocabProvenance::Native {
            unit_identity: prepared.unit_identity,
        },
        prepared.crate_path,
        prepared.package_name,
        prepared.worker,
    )))
}

/// Decode one checked parser payload from the existing registration schema without granting worker authority.
/// The caller supplies the admitted entry, package and export digest and validates the enclosing manifest.
pub fn checked_source_vocab_exports(
    entry: String,
    package: String,
    export_digest: String,
    metadata: serde_json::Value,
) -> CliResult<VocabExports> {
    let metadata: incan_vocab::VocabMetadata = serde_json::from_value(metadata)
        .map_err(|error| CliError::failure(format!("invalid checked vocabulary metadata: {error}")))?;
    require_schema_version(metadata.metadata_version)?;
    if metadata.desugarer.is_some() {
        return Err(CliError::failure("checked vocabulary cannot request a desugarer"));
    }
    Ok(registration_exports(
        metadata,
        VocabProvenance::CheckedSource { export_digest },
        entry,
        package,
        None,
    ))
}

/// Require the registration schema understood by both native and checked vocabulary publication.
fn require_schema_version(version: u32) -> CliResult<()> {
    if version != incan_vocab::VOCAB_METADATA_VERSION {
        return Err(CliError::failure(format!(
            "vocabulary schema version {version}; supported version {}",
            incan_vocab::VOCAB_METADATA_VERSION,
        )));
    }
    Ok(())
}

/// Project the registration descriptors once for either already selected provenance.
fn registration_exports(
    metadata: incan_vocab::VocabMetadata,
    provenance: VocabProvenance,
    crate_path: String,
    package_name: String,
    desugarer_artifact: Option<VocabDesugarerArtifact>,
) -> VocabExports {
    VocabExports {
        metadata_version: metadata.metadata_version,
        provenance,
        crate_path,
        package_name,
        keyword_registrations: metadata.keyword_registrations,
        dsl_surfaces: metadata.dsl_surfaces,
        provider_manifest: metadata.library_manifest,
        desugarer_artifact,
    }
}

/// Invocation-owned checked vocabulary. JSON null denotes no declared entry or a checked ineligible registration.
#[derive(Serialize)]
#[serde(transparent)]
pub struct CheckedVocabularyReport(Option<CheckedRegistration>);

/// A designated entry remains pending until its own checker visits it.
pub(super) enum CheckedVocabularyCapture {
    Pending { entry: PathBuf, loaves: Arc<LoafIndex> },
    Observed(CliResult<CheckedVocabularyReport>),
}

/// Resolve an existing authored vocabulary under the package root before collection or capture.
pub(super) fn checked_vocabulary_source(unit: &UnitDescription) -> CliResult<Option<PathBuf>> {
    let Some(entry) = &unit.vocab_entry else {
        return Ok(None);
    };
    let root = unit.project_root.canonicalize().map_err(|error| {
        CliError::failure(format!(
            "cannot resolve project {}: {error}",
            unit.project_root.display()
        ))
    })?;
    let source = root.join(entry);
    let source = source.canonicalize().map_err(|error| {
        CliError::failure(format!(
            "cannot resolve vocabulary source {}: {error}",
            source.display()
        ))
    })?;
    if !source.starts_with(&root) || !source.is_file() || source.extension() != Some(std::ffi::OsStr::new("incn")) {
        return Err(CliError::failure(format!(
            "checked vocabulary source must be an Incan file in {}: {}",
            root.display(),
            source.display()
        )));
    }
    Ok(Some(source))
}

impl CheckedVocabularyCapture {
    /// A capture that reads the vocabulary registration of `entry`, the library's vocabulary source; a unit that names
    /// none reports no vocabulary.
    pub(super) fn new(entry: Option<PathBuf>, loaves: &Arc<LoafIndex>) -> Self {
        match entry {
            Some(entry) => Self::Pending {
                entry,
                loaves: Arc::clone(loaves),
            },
            None => Self::Observed(Ok(CheckedVocabularyReport(None))),
        }
    }

    /// Read the vocabulary registration of `module` when it is the pending entry; any other module leaves the capture
    /// pending.
    pub(super) fn visit(&mut self, module: &ParsedModule, facts: &TypeCheckInfo) {
        let Self::Pending { entry, loaves } = self else {
            return;
        };
        if module.file_path.as_path() != entry.as_path() {
            return;
        }
        let registration = crate::vocabulary::registration_export(&module.ast)
            .map(|function| CheckedVocabularyReport(checked_registration(function, facts, loaves)))
            .map_err(|errors| {
                let rendered = errors
                    .iter()
                    .map(|error| {
                        incan_frontend::diagnostics::format_error(
                            module.file_path.to_string_lossy().as_ref(),
                            &module.source,
                            error,
                        )
                    })
                    .collect::<String>();
                CliError::failure(rendered.trim_end())
            });
        *self = Self::Observed(registration);
    }

    /// The observed vocabulary report, or a refusal that names the entry when checking never visited it.
    pub(super) fn finish(self) -> CliResult<CheckedVocabularyReport> {
        match self {
            Self::Observed(report) => report,
            Self::Pending { entry, .. } => Err(CliError::failure(format!(
                "checked vocabulary source was not visited: {}",
                entry.display()
            ))),
        }
    }
}

/// Inferred immutable bindings followed by the selected registration result.
#[derive(Serialize)]
struct CheckedRegistration {
    bindings: Vec<CheckedValue>,
    result: CheckedValue,
}

/// One projection input, without executable code or a source-derived authority claim.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CheckedValue {
    Text {
        value: String,
    },
    Binding {
        index: usize,
    },
    Call {
        owner: String,
        member: String,
        receiver: Option<Box<CheckedValue>>,
        arguments: Vec<CheckedValue>,
    },
    List {
        items: Vec<CheckedValue>,
    },
    Member {
        owner: String,
        member: String,
    },
}

/// A member identified by the standard package's exact checked API declaration.
struct StandardMember<'a> {
    owner: &'a str,
    name: &'a str,
    has_receiver: bool,
}

/// The standard descriptors a checked registration may name: builder methods and enum variants, each bound to the
/// complete identity checking assigned it.
struct StandardDescriptors<'a> {
    methods: BTreeMap<CanonicalSymbolId, StandardMember<'a>>,
    variants: BTreeMap<CanonicalSymbolId, StandardMember<'a>>,
}

/// The `std.primitives.vocab` modules whose declarations a checked registration may name.
const DESCRIPTOR_MODULES: [&str; 2] = ["_descriptors", "scoped"];

/// Bind the checked standard declarations to the complete identities that checking assigned them.
fn descriptor_members(loaves: &LoafIndex) -> Option<StandardDescriptors<'_>> {
    let mut descriptors = StandardDescriptors {
        methods: BTreeMap::new(),
        variants: BTreeMap::new(),
    };
    for module_name in DESCRIPTOR_MODULES {
        let module_path = ["primitives", "vocab", module_name];
        let namespace = ["std", "primitives", "vocab", module_name].map(str::to_owned);
        let entry = loaves.owner_of(&namespace)?;
        if !matches!(entry.namespace, LoafNamespace::Standard { .. })
            || entry.artifact.manifest.name != "incan_stdlib_primitives"
        {
            return None;
        }
        let api = entry.artifact.manifest.contract_metadata.api.as_ref()?;
        let module = api
            .modules
            .iter()
            .find(|module| module.module_path.iter().map(String::as_str).eq(module_path))?;
        for declaration in &module.declarations {
            match declaration {
                ApiDeclaration::Model(model) => {
                    for method in &model.methods {
                        if method.alias_of.is_some() || !matches!(method.visibility, MemberVisibilityExport::Public) {
                            continue;
                        }
                        let Some(identity) = method.canonical.as_ref().and_then(|value| value.hydrate()) else {
                            continue;
                        };
                        let member = StandardMember {
                            owner: &model.name,
                            name: &method.name,
                            has_receiver: method.receiver.is_some(),
                        };
                        if descriptors.methods.insert(identity, member).is_some() {
                            return None;
                        }
                    }
                }
                ApiDeclaration::Enum(enumeration) => {
                    for variant in &enumeration.variants {
                        let Some(identity) = variant.canonical.as_ref().and_then(|value| value.hydrate()) else {
                            continue;
                        };
                        let member = StandardMember {
                            owner: &enumeration.name,
                            name: &variant.name,
                            has_receiver: false,
                        };
                        if descriptors.variants.insert(identity, member).is_some() {
                            return None;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Some(descriptors)
}

/// Retain the selected vocabulary entry's checked literals, local identities and standard call targets.
/// The caller supplies the checked declaration from the unit's selected vocabulary source.
fn checked_registration(
    entry: &FunctionDecl,
    facts: &TypeCheckInfo,
    loaves: &LoafIndex,
) -> Option<CheckedRegistration> {
    let descriptors = descriptor_members(loaves)?;
    let mut locals = BTreeMap::new();
    let mut bindings = Vec::new();
    let (last, prefix) = entry.body.split_last()?;
    let Statement::Return(Some(result)) = &last.node else {
        return None;
    };
    // The parser retains the function's docstring as its first expression.
    let bindings_start = match prefix.first().map(|statement| &statement.node) {
        Some(Statement::Expr(expression)) if matches!(&expression.node, Expr::Literal(Literal::String(_))) => 1,
        _ => 0,
    };
    for statement in &prefix[bindings_start..] {
        let Statement::Assignment(assignment) = &statement.node else {
            return None;
        };
        if !matches!(assignment.binding, BindingKind::Inferred | BindingKind::Let) {
            return None;
        }
        let value = checked_value(&assignment.value, facts, &descriptors, &locals)?;
        let identity = facts.resolved_write_identity(assignment.name_span, &assignment.name)?;
        if locals.insert(identity.clone(), bindings.len()).is_some() {
            return None;
        }
        bindings.push(value);
    }
    let result = checked_value(result, facts, &descriptors, &locals)?;
    Some(CheckedRegistration { bindings, result })
}

/// Read a checked literal, immutable binding, ordered list, standard enum member, or call with an exact admitted
/// standard target.
fn checked_value(
    expression: &Spanned<Expr>,
    facts: &TypeCheckInfo,
    descriptors: &StandardDescriptors<'_>,
    locals: &BTreeMap<CanonicalSymbolId, usize>,
) -> Option<CheckedValue> {
    let resolve = |value: &Spanned<Expr>| checked_value(value, facts, descriptors, locals);
    let Expr::MethodCall(receiver, _, types, arguments) = &expression.node else {
        return match &expression.node {
            Expr::Literal(Literal::String(value)) => Some(CheckedValue::Text { value: value.clone() }),
            Expr::Ident(_) => Some(CheckedValue::Binding {
                index: *locals.get(facts.resolved_identity(expression.span)?)?,
            }),
            Expr::Paren(inner) => resolve(inner),
            Expr::List(entries) => entries
                .iter()
                .map(|entry| match entry {
                    ListEntry::Element(value) => resolve(value),
                    ListEntry::Spread(_) => None,
                })
                .collect::<Option<_>>()
                .map(|items| CheckedValue::List { items }),
            Expr::Field(..) => {
                let variant = descriptors.variants.get(facts.resolved_identity(expression.span)?)?;
                Some(CheckedValue::Member {
                    owner: variant.owner.to_owned(),
                    member: variant.name.to_owned(),
                })
            }
            _ => None,
        };
    };
    if !types.is_empty() {
        return None;
    }
    let member = descriptors.methods.get(facts.resolved_identity(expression.span)?)?;
    let receiver = if member.has_receiver {
        Some(Box::new(resolve(receiver)?))
    } else {
        None
    };
    let arguments = arguments
        .iter()
        .map(|argument| match argument {
            CallArg::Positional(value) => resolve(value),
            _ => None,
        })
        .collect::<Option<_>>()?;
    Some(CheckedValue::Call {
        owner: member.owner.to_owned(),
        member: member.name.to_owned(),
        receiver,
        arguments,
    })
}
