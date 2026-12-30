//! Checker, graph and compiled-body values shared by the canonical checker-record codecs.

use internal_models_bindings::MappedView;

/// A schema-owned field: node is a structural role or stable binding reference; values follow its typed grammar.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CanonicalField {
    pub family: String,
    pub node: String,
    pub selector: String,
    pub values: Vec<String>,
}
crate::incan_debug::incan_debug!(CanonicalField {
    family,
    node,
    selector,
    values
});

/// Infrastructure/capability refusals; none is a source-language diagnostic or a legacy fallback request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecFault {
    Malformed,
    ProfileMismatch,
    OwnerMismatch,
    BodyChanged,
    Unsupported(String),
    Limit,
    LimitExceeded(String, i64, i64),
    Encoding(String),
}

/// Declaration/default output, pending local output and settled output have distinct contracts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CheckedFamily {
    Declaration,
    Local,
    Final,
}

/// One checked signature reflection at its canonical node, carried as its typed `sigref` record.
#[derive(Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CheckedReflection {
    pub node: String,
    pub record: Vec<u8>,
}

/// Native storage a checked owner requires from its currently admitted metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NativeLayoutKind {
    /// An inaccessible native Copy carrier whose fields are not exposed.
    OpaqueCopy,
    /// The complete ordered fields of a native struct.
    Struct,
    /// The complete variants and payloads of a native enum.
    Enum,
}

/// One canonical native owner and the storage projection selected while checking this body.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CheckedNativeLayout {
    /// Complete public Rust item path, independent of the consumer's import spelling.
    pub owner: String,
    /// Storage evidence the original checker requested.
    pub kind: NativeLayoutKind,
}
crate::incan_debug::incan_debug!(CheckedReflection { node, record });

/// Native callback parameter slots selected against a callee's complete generic binder order.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CheckedNativeCallback {
    /// Complete native callable path, independent of the consumer's import spelling.
    pub owner: String,
    /// Each callable parameter slot and the corresponding native type-argument slot.
    pub slots: Vec<(u32, u32)>,
}

/// A stored value's loan dependencies at one event of its structurally identified graph.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CheckedHeldStore {
    /// Structural source anchor of the owning callable graph.
    pub graph: String,
    /// Graph-local event ordinal at which the holder receives its value.
    pub node: u32,
    /// Stable declaration handle of the destination holder.
    pub holder: String,
    /// Whether this store replaces the entire previous value.
    pub replaces: bool,
    /// Strictly ordered graph-local loan ordinals created for the value.
    pub loans: Vec<u32>,
    /// Strictly ordered stable handles of contributing holders.
    pub sources: Vec<String>,
}

/// One checked owner; owner is its checked stable source identity, root its position-free semantic syntax.
///
/// Signature reflections and value-held dependencies are typed records beside the positional fields.
///
/// Defaults: typed reflection, native-demand and held-store lists are empty.
#[derive(Clone, PartialEq, Eq)]
pub struct CheckedRecord {
    pub profile: String,
    pub owner: String,
    pub root: String,
    pub family: CheckedFamily,
    pub fields: Vec<CanonicalField>,
    pub reflections: Vec<CheckedReflection>,
    /// Body-owned native storage requirements, ordered uniquely by canonical owner.
    pub native_layouts: Vec<CheckedNativeLayout>,
    /// Native callback slots required by the module callable catalog, ordered uniquely by callee.
    pub native_callbacks: Vec<CheckedNativeCallback>,
    /// Typed value-held dependencies, ordered by graph anchor and event ordinal.
    pub held: Vec<CheckedHeldStore>,
}
crate::incan_debug::incan_debug!(CheckedRecord {
    profile,
    owner,
    root,
    family,
    fields,
    reflections,
    native_layouts,
    native_callbacks,
    held
});

/// The transient native form of one checker record: positional rows for its field families, and its typed signature
/// reflections and holder dependencies beside them.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckerFields {
    pub rows: Vec<Vec<String>>,
    pub reflections: Vec<CheckedReflection>,
    /// Typed native storage requirements beside the legacy positional families.
    pub native_layouts: Vec<CheckedNativeLayout>,
    /// Native callback slots required by the module callable catalog, ordered uniquely by callee.
    pub native_callbacks: Vec<CheckedNativeCallback>,
    /// Typed value-held dependencies, carried by the Crumb codec and excluded from the legacy serde adapter.
    #[serde(skip)]
    pub held: Vec<CheckedHeldStore>,
}
crate::incan_debug::incan_debug!(CheckerFields {
    rows,
    reflections,
    native_layouts,
    native_callbacks,
    held
});

/// One graph-selected owner's checker values and opaque kernel-owned executable frame.
#[derive(Clone, PartialEq, Eq)]
pub struct GraphBodyValue {
    pub identity: String,
    pub local: Vec<u8>,
    pub r#final: Vec<u8>,
    pub body_ir: Vec<u8>,
    /// The body item the owner frame names, staged with it so the reader needs no request for it; empty when the
    /// frame holds its body inline or the item was not staged.
    pub item: Vec<u8>,
}
crate::incan_debug::incan_debug!(GraphBodyValue {
    identity,
    local,
    r#final,
    body_ir,
    item
});

/// One validated graph-selected owner projected into native checker fields plus its opaque Body IR frame.
#[derive(Clone, PartialEq, Eq)]
pub struct GraphBodyFields {
    pub identity: String,
    pub local: CheckerFields,
    pub final_fields: CheckerFields,
    pub body_ir: Vec<u8>,
    /// The staged body item the owner frame names; empty when none was staged.
    pub item: Vec<u8>,
}
crate::incan_debug::incan_debug!(GraphBodyFields {
    identity,
    local,
    final_fields,
    body_ir,
    item
});

/// One checked caller and target with the target's settled executable input contract.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SettledCallRead {
    pub reader: String,
    pub target: String,
    pub digest: String,
}
crate::incan_debug::incan_debug!(SettledCallRead { reader, target, digest });

/// One graph-selected editable namespace with its interface, Body IR and authenticated lowering witnesses.
///
/// Defaults: `lowering_inputs`, `package_roots` and `call_reads` empty, `call_reads_known` true, `identity_proof`
/// empty; `entry_exit_status_known` false and `invalid_exit_status` None.
#[derive(Clone, PartialEq, Eq)]
pub struct GraphNamespaceValue {
    /// Whether this producer checked the entry's literal status under resolved constructor identities.
    pub entry_exit_status_known: bool,
    /// Invalid literal status of the module-level main; ordinary callable uses remain legal.
    pub invalid_exit_status: Option<i64>,
    pub module: String,
    pub interface: Vec<u8>,
    pub body_ir: Vec<u8>,
    pub lowering_inputs: Vec<Vec<String>>,
    pub package_roots: Vec<String>,
    pub call_reads: Vec<SettledCallRead>,
    pub call_reads_known: bool,
    pub identity_proof: Vec<u8>,
    /// Positioned receiver evidence supplied to the declaring compilation's settled storage contract.
    pub stored_callable_evidence: Vec<u8>,
    /// The namespace's package path table: each package identity its fields store names a row of it in place of its
    /// span. Empty in a predecessor's wire schema.
    pub package_paths: Vec<Vec<u8>>,
}
crate::incan_debug::incan_debug!(GraphNamespaceValue {
    entry_exit_status_known,
    invalid_exit_status,
    module,
    interface,
    body_ir,
    lowering_inputs,
    package_roots,
    call_reads,
    call_reads_known,
    identity_proof,
    stored_callable_evidence,
    package_paths
});

/// A checked namespace whose large interface and executable payloads retain the admitted envelope.
pub struct GraphNamespaceView {
    /// Whether this producer checked the entry's literal status under resolved constructor identities.
    pub entry_exit_status_known: bool,
    /// Invalid literal status of the module-level main; ordinary callable uses remain legal.
    pub invalid_exit_status: Option<i64>,
    pub module: String,
    pub interface: MappedView,
    pub body_ir: MappedView,
    pub lowering_inputs: Vec<Vec<String>>,
    pub package_roots: Vec<String>,
    pub call_reads: Vec<SettledCallRead>,
    pub call_reads_known: bool,
    pub identity_proof: Vec<u8>,
    /// Positioned receiver evidence supplied to the declaring compilation's settled storage contract.
    pub stored_callable_evidence: Vec<u8>,
    /// The namespace's package path table, as [`GraphNamespaceValue::package_paths`].
    pub package_paths: Vec<Vec<u8>>,
    /// Opaque positioned checker diagnostics. Empty only in a predecessor's wire schema.
    pub warnings: Option<MappedView>,
}

/// One compiler-produced declaration and checking pair with its projected source owner and optional executable bytes.
///
/// Defaults: `dependency_reads` and `scope_names` empty, `admitted` absent. `scope_names` is nonempty only when the
/// frontend proves that a scalar body can consult these project names alone. `admitted` is present only on a value
/// that the decode of its compiled row authenticated.
#[derive(Clone, PartialEq, Eq)]
pub struct CompiledBodyValue {
    pub module: String,
    pub name: String,
    pub identity: String,
    pub declaration: Vec<u8>,
    pub local: Vec<u8>,
    pub r#final: Vec<u8>,
    /// Empty for a check; otherwise the kernel-owned executable owner frame a build prepared.
    pub body_ir: Vec<u8>,
    pub dependency_reads: Vec<CompiledBodyDependencyRead>,
    pub scope_names: Vec<String>,
    pub admitted: Option<AdmittedCheckerRecords>,
}
crate::incan_debug::incan_debug!(CompiledBodyValue {
    module,
    name,
    identity,
    declaration,
    local,
    r#final,
    body_ir,
    dependency_reads,
    scope_names,
    admitted
});

/// What a publication reads from one checker record, kept from the one decode that authenticated it.
///
/// `fields` holds only the fields of the families a publication binds as graph reads; every other field was needed
/// only to authenticate the record.
#[derive(Clone, PartialEq, Eq)]
pub struct AdmittedCheckerRecord {
    pub root: String,
    pub fields: Vec<CanonicalField>,
    pub reflections: Vec<CheckedReflection>,
}
crate::incan_debug::incan_debug!(AdmittedCheckerRecord {
    root,
    fields,
    reflections
});

/// One owner's three authenticated checker records, as its publication reads them.
#[derive(Clone, PartialEq, Eq)]
pub struct AdmittedCheckerRecords {
    pub declaration: AdmittedCheckerRecord,
    pub local: AdmittedCheckerRecord,
    pub r#final: AdmittedCheckerRecord,
}
crate::incan_debug::incan_debug!(AdmittedCheckerRecords {
    declaration,
    local,
    r#final
});

/// One exact package or project declaration record witnessed by a compiled owner.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CompiledBodyDependencyRead {
    pub package: Option<String>,
    pub module: String,
    pub name: String,
    pub identity: String,
    pub reference_subject: String,
}
crate::incan_debug::incan_debug!(CompiledBodyDependencyRead {
    package,
    module,
    name,
    identity,
    reference_subject
});

/// One checked owner that cannot enter the record fast path, retaining absence when identity production failed.
#[derive(Clone, PartialEq, Eq)]
pub struct CompiledBodyFallback {
    pub module: String,
    pub name: String,
    pub identity: Option<String>,
    pub reason: String,
    /// The declarations the owner's body names, resolved before it fell back; its namespace record reads them.
    pub dependency_reads: Vec<CompiledBodyDependencyRead>,
}
crate::incan_debug::incan_debug!(CompiledBodyFallback {
    module,
    name,
    identity,
    reason,
    dependency_reads
});

/// The executable declaration that supplies one positional access contract.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SettledCallContract {
    pub target: String,
    pub digest: String,
    pub reader: String,
    pub owner: String,
}
crate::incan_debug::incan_debug!(SettledCallContract {
    target,
    digest,
    reader,
    owner
});

/// One installable checked namespace plus the lowering witnesses produced by the same completed check.
///
/// Defaults: every field after `dependencies` is empty, `call_contracts` is `None`. `published_record` is the exact
/// durable namespace record produced by a compiler that can keep its decoded body.
#[derive(Clone, PartialEq, Eq)]
pub struct CompiledNamespaceValue {
    pub module: String,
    pub interface: Vec<u8>,
    pub body_ir: Vec<u8>,
    pub dependencies: Vec<String>,
    pub lowering_inputs: Vec<Vec<String>>,
    pub package_roots: Vec<String>,
    pub call_reads: Vec<SettledCallRead>,
    pub semantic_interface: Vec<u8>,
    pub member_witnesses: Vec<Vec<String>>,
    pub call_contracts: Option<Vec<SettledCallContract>>,
    pub identity_proof: Vec<u8>,
    pub published_record: Vec<u8>,
}
crate::incan_debug::incan_debug!(CompiledNamespaceValue {
    module,
    interface,
    body_ir,
    dependencies,
    lowering_inputs,
    package_roots,
    call_reads,
    semantic_interface,
    member_witnesses,
    call_contracts,
    identity_proof,
    published_record
});

/// Every namespace, owner value and explicit full-source fallback awaiting independent binary framing.
///
/// Default: `namespaces` empty.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CompiledBodyOutputs {
    pub namespaces: Vec<CompiledNamespaceValue>,
    pub values: Vec<CompiledBodyValue>,
    pub fallbacks: Vec<CompiledBodyFallback>,
}
crate::incan_debug::incan_debug!(CompiledBodyOutputs {
    namespaces,
    values,
    fallbacks
});
