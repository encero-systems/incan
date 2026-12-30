//! The unit description: the typed record Oven writes for each unit it compiles, checks or analyzes, and the only
//! form the compiler reads one in. Its bytes are a Crumb row; `oven describe-unit` prints the same record as COMIC.

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{integer, items, number, text};
use crate::plan_wire_rows::{MAX_WIRE_BYTES, enum_schema, read_wire, variant_schema, write_wire};
use internal_models_bindings::{Description, Value};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// The record's model version. Each kind's model is named `incan.compiler-unit/5/<kind>`; a toolchain manifest names
/// this version as the unit schema its compiler reads, and Oven writes units only for a compiler that names its own.
pub const UNIT_RECORD_PROFILE: &str = "incan.compiler-unit/5";

/// One stored field: its name in the model, its six-byte selector and its storage type.
struct Field {
    name: &'static str,
    selector: &'static [u8],
    storage: &'static str,
}

/// Build one `Field` in a `const` context, keeping each field table one compact literal.
const fn f(name: &'static str, selector: &'static [u8], storage: &'static str) -> Field {
    Field {
        name,
        selector,
        storage,
    }
}

/// The `unit_descriptor` record, in selector order. The record types encode and decode their fields in this order.
const DESCRIPTOR: &[Field] = &[
    f("active_features", b"f00000", "list<string>"),
    f("c_abi_target", b"f00001", "option<record@756e69747467>"),
    f("c_headers", b"f00002", "list<string>"),
    f("checked_context", b"f00003", "option<string>"),
    f("checked_products", b"f00004", "option<string>"),
    f("cloves", b"f00005", "list<record@756e6974636c>"),
    f("contract_models", b"f00006", "list<string>"),
    f("covered_by", b"f00007", "list<record@756e69746376>"),
    f("declared_features", b"f00008", "list<string>"),
    f("excluded_sources", b"f00009", "list<string>"),
    f("externs", b"f00010", "list<record@756e69746578>"),
    f("kind", b"f00011", "enum@756e69746b64"),
    f("loaves", b"f00012", "list<record@756e69746c66>"),
    f("not_prepared_loaves", b"f00013", "list<string>"),
    f("package", b"f00014", "string"),
    f("profile", b"f00015", "string"),
    f("program_checks", b"f00016", "boolean"),
    f("program_entries", b"f00017", "list<string>"),
    f("project_library", b"f00018", "option<string>"),
    f("project_root", b"f00019", "string"),
    f("registry_id", b"f00020", "option<string>"),
    f("rust_abi", b"f00021", "list<string>"),
    f("rust_crates", b"f00022", "list<string>"),
    f("graph_rust_demand", b"f00023", "option<string>"),
    f("search", b"f00024", "list<string>"),
    f("search_index", b"f00025", "option<string>"),
    f("source", b"f00026", "string"),
    f("source_root", b"f00027", "string"),
    f("test_batch", b"f00028", "list<string>"),
    f("toolchain_access", b"f00029", "record@756e69746163"),
    f("trust_stop", b"f00030", "string"),
    f("version", b"f00031", "string"),
    f("vocab", b"f00032", "option<string>"),
    f("vocab_admissions", b"f00033", "list<string>"),
    f("vocab_desugarer", b"f00034", "boolean"),
    f("vocab_entry", b"f00035", "option<string>"),
    f("vocab_policy", b"f00036", "string"),
    f("vocabulary", b"f00037", "boolean"),
    f("rust_admission_refusals", b"f00038", "list<record@756e69747266>"),
    f("standalone_script", b"f00039", "boolean"),
    f("native_crate", b"f00040", "string"),
];

/// The `unit_loaf` record, in selector order.
const LOAF: &[Field] = &[
    f("dir", b"f00000", "string"),
    f("key", b"f00001", "string"),
    f("name", b"f00002", "string"),
    f("source_root", b"f00003", "option<string>"),
    f("standard", b"f00004", "boolean"),
    f("toolchain_provided", b"f00005", "boolean"),
    f("admitted_copy", b"f00006", "boolean"),
    f("native_crate", b"f00007", "string"),
];

/// The `native_crate` record, in selector order.
const NATIVE_CRATE: &[Field] = &[f("name", b"f00000", "string"), f("path", b"f00001", "string")];

/// The `unit_clove` record, in selector order.
const CLOVE: &[Field] = &[
    f("compiler", b"f00000", "string"),
    f("configurations", b"f00001", "list<record@756e69746366>"),
    f("cplusplus", b"f00002", "boolean"),
    f("include", b"f00003", "list<string>"),
    f("library", b"f00004", "string"),
    f("name", b"f00005", "string"),
    f("public_headers", b"f00006", "list<string>"),
    f("root", b"f00007", "string"),
];

/// The `clove_configuration` record, in selector order.
const CLOVE_CONFIGURATION: &[Field] = &[
    f("archive", b"f00000", "string"),
    f("definitions", b"f00001", "list<string>"),
    f("identity", b"f00002", "string"),
    f("name", b"f00003", "string"),
];

/// The `unit_target` record, in selector order.
const TARGET: &[Field] = &[
    f("api_level", b"f00000", "option<i64>"),
    f("definitions", b"f00001", "list<string>"),
    f("deployment_target", b"f00002", "option<string>"),
    f("sdk", b"f00003", "option<record@756e69746370>"),
    f("target", b"f00004", "string"),
    f("toolchain", b"f00005", "option<record@756e69746370>"),
];

/// The `unit_capability` record, in selector order.
const CAPABILITY: &[Field] = &[f("capability", b"f00000", "string"), f("version", b"f00001", "string")];

/// The `unit_access` record, in selector order.
const ACCESS: &[Field] = &[
    f("sysroot_dependencies", b"f00000", "list<string>"),
    f("toolchain_components", b"f00001", "list<string>"),
    f("unstable_features", b"f00002", "list<string>"),
];

/// The `unit_rust_refusal` record, in selector order.
const RUST_REFUSAL: &[Field] = &[
    f("changed", b"f00000", "list<enum@756e69747269>"),
    f("crate", b"f00001", "string"),
    f("reason", b"f00002", "enum@756e69747272"),
    f("linked", b"f00003", "list<string>"),
];

/// The `unit_coverage` record, in selector order.
const COVERAGE: &[Field] = &[f("authority", b"f00000", "string"), f("loaf", b"f00001", "string")];

/// Every record kind: its row selector, its name and its fields. The first is the root.
const KINDS: [(&[u8], &str, &[Field]); 10] = [
    (b"unitdf\x00", "unit_descriptor", DESCRIPTOR),
    (b"unitlf\x00", "unit_loaf", LOAF),
    (b"unitex\x00", "native_crate", NATIVE_CRATE),
    (b"unitcl\x00", "unit_clove", CLOVE),
    (b"unitcf\x00", "clove_configuration", CLOVE_CONFIGURATION),
    (b"unittg\x00", "unit_target", TARGET),
    (b"unitcp\x00", "unit_capability", CAPABILITY),
    (b"unitac\x00", "unit_access", ACCESS),
    (b"unitrf\x00", "unit_rust_refusal", RUST_REFUSAL),
    (b"unitcv\x00", "unit_coverage", COVERAGE),
];

/// One closed set a record field names a member of: its selector, its name and each member's identity and spelling.
/// A member is stored as the enum alternative, and the record's text and readers spell it.
struct Spellings {
    selector: &'static [u8],
    name: &'static str,
    members: &'static [(&'static [u8], &'static str)],
}

/// The kind of unit a record describes.
const UNIT_KIND: Spellings = Spellings {
    selector: b"unitkd\x00",
    name: "unit_kind",
    members: &[(b"v00000", "program"), (b"v00001", "library"), (b"v00002", "test")],
};

/// Why checked metadata may not read a local Rust crate's facts.
const RUST_REFUSAL_REASON: Spellings = Spellings {
    selector: b"unitrr\x00",
    name: "rust_refusal_reason",
    members: &[(b"v00000", "missing"), (b"v00001", "stale")],
};

/// One kind of input whose change makes a local Rust crate's facts stale.
const RUST_INPUT_KIND: Spellings = Spellings {
    selector: b"unitri\x00",
    name: "rust_input_kind",
    members: &[
        (b"v00000", "compiler"),
        (b"v00001", "command"),
        (b"v00002", "sources"),
        (b"v00003", "artifacts"),
        (b"v00004", "environment"),
    ],
};

/// Every closed set the records name, after the record kinds in the model list.
const ENUMS: [&Spellings; 3] = [&UNIT_KIND, &RUST_REFUSAL_REASON, &RUST_INPUT_KIND];

impl Spellings {
    /// The set's enum model, one fieldless alternative per member.
    fn description(&self) -> Description {
        let variants = self
            .members
            .iter()
            .map(|(identity, spelling)| variant_schema(identity, spelling, &[]))
            .collect();
        enum_schema(self.selector, &format!("{UNIT_RECORD_PROFILE}/{}", self.name), variants)
    }

    /// The stored alternative a spelling names; an unknown spelling is refused before the record is written.
    fn value(&self, spelling: &str) -> Result<Value, String> {
        self.members
            .iter()
            .find(|(_, member)| *member == spelling)
            .map(|(identity, _)| Value::Enum(identity.to_vec(), Vec::new()))
            .ok_or_else(|| format!("unknown {} `{spelling}`", self.name.replace('_', " ")))
    }

    /// The spelling of a stored alternative of this set.
    fn read(&self, stored: &Value) -> Result<String, String> {
        let Value::Enum(identity, payload) = stored else {
            return Err(format!("expected a unit record {}", self.name.replace('_', " ")));
        };
        self.members
            .iter()
            .find(|(member, _)| *member == identity.as_slice() && payload.is_empty())
            .map(|(_, spelling)| (*spelling).to_owned())
            .ok_or_else(|| format!("unknown {} alternative", self.name.replace('_', " ")))
    }
}

/// One description per record kind, in `KINDS` order, then one per closed set, in `ENUMS` order.
fn descriptions() -> Vec<Description> {
    KINDS
        .iter()
        .map(|(selector, kind, fields)| {
            let model: Vec<ModelField> = fields
                .iter()
                .map(|field| ModelField::new(field.selector, field.name, field.storage))
                .collect();
            model_description(selector, &format!("{UNIT_RECORD_PROFILE}/{kind}"), &model)
        })
        .chain(ENUMS.iter().map(|set| set.description()))
        .collect()
}

/// One unit: its source, its package and every Loaf it reaches.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitRecord {
    pub kind: String,
    pub source: String,
    pub program_entries: Vec<String>,
    pub test_batch: Vec<String>,
    pub project_library: Option<String>,
    pub excluded_sources: Vec<String>,
    pub program_checks: bool,
    pub project_root: String,
    pub source_root: String,
    pub package: String,
    /// The native crate this unit is compiled as: its producer's choice, which every reader takes as recorded.
    pub native_crate: String,
    pub standalone_script: bool,
    pub registry_id: Option<String>,
    pub version: String,
    pub profile: String,
    pub checked_context: Option<String>,
    pub checked_products: Option<String>,
    pub declared_features: Vec<String>,
    pub active_features: Vec<String>,
    pub loaves: Vec<UnitLoafRecord>,
    pub rust_crates: Vec<String>,
    pub contract_models: Vec<String>,
    pub c_headers: Vec<String>,
    pub cloves: Vec<UnitCloveRecord>,
    pub c_abi_target: Option<UnitTargetRecord>,
    pub vocab: Option<String>,
    pub vocab_entry: Option<String>,
    pub vocabulary: bool,
    pub vocab_admissions: Vec<String>,
    pub vocab_policy: String,
    pub vocab_desugarer: bool,
    pub covered_by: Vec<UnitCoverageRecord>,
    pub not_prepared_loaves: Vec<String>,
    pub rust_admission_refusals: Vec<UnitRustRefusalRecord>,
    pub trust_stop: String,
    pub externs: Vec<UnitNativeCrateRecord>,
    pub search: Vec<String>,
    pub search_index: Option<String>,
    pub rust_abi: Vec<String>,
    pub graph_rust_demand: Option<String>,
    pub toolchain_access: UnitAccessRecord,
}
crate::incan_debug::incan_debug!(UnitRecord {
    kind,
    source,
    program_entries,
    test_batch,
    project_library,
    excluded_sources,
    program_checks,
    project_root,
    source_root,
    package,
    native_crate,
    standalone_script,
    registry_id,
    version,
    profile,
    checked_context,
    checked_products,
    declared_features,
    active_features,
    loaves,
    rust_crates,
    contract_models,
    c_headers,
    cloves,
    c_abi_target,
    vocab,
    vocab_entry,
    vocabulary,
    vocab_admissions,
    vocab_policy,
    vocab_desugarer,
    covered_by,
    not_prepared_loaves,
    rust_admission_refusals,
    trust_stop,
    externs,
    search,
    search_index,
    rust_abi,
    graph_rust_demand,
    toolchain_access
});

/// One Loaf a unit reaches.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitLoafRecord {
    pub key: String,
    pub name: String,
    pub dir: String,
    pub standard: bool,
    pub toolchain_provided: bool,
    pub source_root: Option<String>,
    /// Whether the Loaf's source is a copy Oven admitted from a local directory, which `oven update` refreshes.
    pub admitted_copy: bool,
    /// The native crate the Loaf's producer compiled its library as, which the unit binds and names its items by.
    pub native_crate: String,
}
crate::incan_debug::incan_debug!(UnitLoafRecord {
    key,
    name,
    dir,
    standard,
    toolchain_provided,
    source_root,
    admitted_copy,
    native_crate
});

/// One exact native library bound to the crate alias the unit names.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitNativeCrateRecord {
    pub name: String,
    pub path: String,
}
crate::incan_debug::incan_debug!(UnitNativeCrateRecord { name, path });

/// One Clove a unit reaches.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitCloveRecord {
    pub name: String,
    pub root: String,
    pub library: String,
    pub public_headers: Vec<String>,
    pub include: Vec<String>,
    pub cplusplus: bool,
    pub compiler: String,
    pub configurations: Vec<UnitCloveConfigurationRecord>,
}
crate::incan_debug::incan_debug!(UnitCloveRecord {
    name,
    root,
    library,
    public_headers,
    include,
    cplusplus,
    compiler,
    configurations
});

/// One compiled configuration of a Clove.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitCloveConfigurationRecord {
    pub name: String,
    pub definitions: Vec<String>,
    pub archive: String,
    pub identity: String,
}
crate::incan_debug::incan_debug!(UnitCloveConfigurationRecord {
    name,
    definitions,
    archive,
    identity
});

/// The declared C interop target checked C bindings verify against instead of the host.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitTargetRecord {
    pub target: String,
    pub api_level: Option<i64>,
    pub deployment_target: Option<String>,
    pub definitions: Vec<String>,
    pub toolchain: Option<UnitCapabilityRecord>,
    pub sdk: Option<UnitCapabilityRecord>,
}
crate::incan_debug::incan_debug!(UnitTargetRecord {
    target,
    api_level,
    deployment_target,
    definitions,
    toolchain,
    sdk
});

/// A declared toolchain or SDK capability and its version requirement, empty for any version.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitCapabilityRecord {
    pub capability: String,
    pub version: String,
}
crate::incan_debug::incan_debug!(UnitCapabilityRecord { capability, version });

/// The rustc-internal access the unit's Loaf declares; empty lists declare none.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitAccessRecord {
    pub unstable_features: Vec<String>,
    pub toolchain_components: Vec<String>,
    pub sysroot_dependencies: Vec<String>,
}
crate::incan_debug::incan_debug!(UnitAccessRecord {
    unstable_features,
    toolchain_components,
    sysroot_dependencies
});

/// A local Rust crate whose facts checked metadata may not read, with why and its link path.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitRustRefusalRecord {
    pub krate: String,
    pub reason: String,
    pub changed: Vec<String>,
    pub linked: Vec<String>,
}
crate::incan_debug::incan_debug!(UnitRustRefusalRecord {
    krate,
    reason,
    changed,
    linked
});

/// The trust authority covering one selected Loaf's compile-time code.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UnitCoverageRecord {
    pub loaf: String,
    pub authority: String,
}
crate::incan_debug::incan_debug!(UnitCoverageRecord { loaf, authority });

/// Place `values` under the selectors of `fields`, which list them in the same order.
fn record(fields: &[Field], values: Vec<Value>) -> Value {
    debug_assert_eq!(fields.len(), values.len());
    Value::Record(
        fields
            .iter()
            .zip(values)
            .map(|(field, value)| required_value(field.selector, value))
            .collect(),
    )
}

/// One text field.
fn text_value(value: &str) -> Value {
    Value::Text(value.to_owned())
}

/// One list of texts.
fn texts_value(values: &[String]) -> Value {
    Value::List(values.iter().map(|value| text_value(value)).collect())
}

/// One optional field: absent, or present with its value.
fn optional(value: Option<Value>) -> Value {
    value.map_or(Value::NoneValue, |inside| Value::Some(vec![inside]))
}

/// One optional text field.
fn optional_text(value: &Option<String>) -> Value {
    optional(value.as_deref().map(text_value))
}

/// One list of nested records.
fn records<T>(values: &[T], value: impl Fn(&T) -> Value) -> Value {
    Value::List(values.iter().map(value).collect())
}

/// The fields of one stored record of a known kind, read in selector order.
struct Fields<'a> {
    values: std::slice::Iter<'a, internal_models_bindings::ValueField>,
}

impl<'a> Fields<'a> {
    /// Require exactly the kind's fields, each under its selector.
    fn open(fields: &[Field], stored: &'a Value) -> Result<Self, String> {
        let Value::Record(encoded) = stored else {
            return Err("expected a unit record".into());
        };
        if encoded.len() != fields.len() {
            return Err("unit record field count differs".into());
        }
        if fields
            .iter()
            .zip(encoded)
            .any(|(field, value)| value.identity != field.selector)
        {
            return Err("unit record field selector differs".into());
        }
        Ok(Self { values: encoded.iter() })
    }

    /// The next field's value.
    fn next(&mut self) -> Result<&'a Value, String> {
        self.values
            .next()
            .map(|field| &field.value)
            .ok_or_else(|| "unit record ended early".to_owned())
    }

    /// The next field as text.
    fn text(&mut self) -> Result<String, String> {
        text(self.next()?)
    }

    /// The next field as a list of texts.
    fn texts(&mut self) -> Result<Vec<String>, String> {
        self.list(text)
    }

    /// The next field as a Boolean.
    fn flag(&mut self) -> Result<bool, String> {
        match self.next()? {
            Value::Boolean(flag) => Ok(*flag),
            _ => Err("expected a unit record Boolean".into()),
        }
    }

    /// The next field as an optional value of one kind.
    fn optional<T>(&mut self, read: impl Fn(&Value) -> Result<T, String>) -> Result<Option<T>, String> {
        match self.next()? {
            Value::NoneValue => Ok(None),
            Value::Some(inside) => match inside.as_slice() {
                [value] => read(value).map(Some),
                _ => Err("invalid optional unit record field".into()),
            },
            _ => Err("expected an optional unit record field".into()),
        }
    }

    /// The next field as optional text.
    fn optional_text(&mut self) -> Result<Option<String>, String> {
        self.optional(text)
    }

    /// The next field as a list of values of one kind.
    fn list<T>(&mut self, read: impl Fn(&Value) -> Result<T, String>) -> Result<Vec<T>, String> {
        items(self.next()?)?.iter().map(read).collect()
    }
}

impl UnitRecord {
    /// The stored row, in `DESCRIPTOR` order; a kind or a refusal outside its closed set is refused.
    fn value(&self) -> Result<Value, String> {
        Ok(record(
            DESCRIPTOR,
            vec![
                texts_value(&self.active_features),
                optional(self.c_abi_target.as_ref().map(UnitTargetRecord::value)),
                texts_value(&self.c_headers),
                optional_text(&self.checked_context),
                optional_text(&self.checked_products),
                records(&self.cloves, UnitCloveRecord::value),
                texts_value(&self.contract_models),
                records(&self.covered_by, UnitCoverageRecord::value),
                texts_value(&self.declared_features),
                texts_value(&self.excluded_sources),
                records(&self.externs, UnitNativeCrateRecord::value),
                UNIT_KIND.value(&self.kind)?,
                records(&self.loaves, UnitLoafRecord::value),
                texts_value(&self.not_prepared_loaves),
                text_value(&self.package),
                text_value(&self.profile),
                Value::Boolean(self.program_checks),
                texts_value(&self.program_entries),
                optional_text(&self.project_library),
                text_value(&self.project_root),
                optional_text(&self.registry_id),
                texts_value(&self.rust_abi),
                texts_value(&self.rust_crates),
                optional_text(&self.graph_rust_demand),
                texts_value(&self.search),
                optional_text(&self.search_index),
                text_value(&self.source),
                text_value(&self.source_root),
                texts_value(&self.test_batch),
                self.toolchain_access.value(),
                text_value(&self.trust_stop),
                text_value(&self.version),
                optional_text(&self.vocab),
                texts_value(&self.vocab_admissions),
                Value::Boolean(self.vocab_desugarer),
                optional_text(&self.vocab_entry),
                text_value(&self.vocab_policy),
                Value::Boolean(self.vocabulary),
                Value::List(
                    self.rust_admission_refusals
                        .iter()
                        .map(UnitRustRefusalRecord::value)
                        .collect::<Result<_, _>>()?,
                ),
                Value::Boolean(self.standalone_script),
                text_value(&self.native_crate),
            ],
        ))
    }

    /// Read the stored row, in `DESCRIPTOR` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(DESCRIPTOR, stored)?;
        Ok(Self {
            active_features: fields.texts()?,
            c_abi_target: fields.optional(UnitTargetRecord::read)?,
            c_headers: fields.texts()?,
            checked_context: fields.optional_text()?,
            checked_products: fields.optional_text()?,
            cloves: fields.list(UnitCloveRecord::read)?,
            contract_models: fields.texts()?,
            covered_by: fields.list(UnitCoverageRecord::read)?,
            declared_features: fields.texts()?,
            excluded_sources: fields.texts()?,
            externs: fields.list(UnitNativeCrateRecord::read)?,
            kind: UNIT_KIND.read(fields.next()?)?,
            loaves: fields.list(UnitLoafRecord::read)?,
            not_prepared_loaves: fields.texts()?,
            package: fields.text()?,
            profile: fields.text()?,
            program_checks: fields.flag()?,
            program_entries: fields.texts()?,
            project_library: fields.optional_text()?,
            project_root: fields.text()?,
            registry_id: fields.optional_text()?,
            rust_abi: fields.texts()?,
            rust_crates: fields.texts()?,
            graph_rust_demand: fields.optional_text()?,
            search: fields.texts()?,
            search_index: fields.optional_text()?,
            source: fields.text()?,
            source_root: fields.text()?,
            test_batch: fields.texts()?,
            toolchain_access: UnitAccessRecord::read(fields.next()?)?,
            trust_stop: fields.text()?,
            version: fields.text()?,
            vocab: fields.optional_text()?,
            vocab_admissions: fields.texts()?,
            vocab_desugarer: fields.flag()?,
            vocab_entry: fields.optional_text()?,
            vocab_policy: fields.text()?,
            vocabulary: fields.flag()?,
            rust_admission_refusals: fields.list(UnitRustRefusalRecord::read)?,
            standalone_script: fields.flag()?,
            native_crate: fields.text()?,
        })
    }
}

impl UnitLoafRecord {
    /// The stored row, in `LOAF` order.
    fn value(&self) -> Value {
        record(
            LOAF,
            vec![
                text_value(&self.dir),
                text_value(&self.key),
                text_value(&self.name),
                optional_text(&self.source_root),
                Value::Boolean(self.standard),
                Value::Boolean(self.toolchain_provided),
                Value::Boolean(self.admitted_copy),
                text_value(&self.native_crate),
            ],
        )
    }

    /// Read the stored row, in `LOAF` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(LOAF, stored)?;
        Ok(Self {
            dir: fields.text()?,
            key: fields.text()?,
            name: fields.text()?,
            source_root: fields.optional_text()?,
            standard: fields.flag()?,
            toolchain_provided: fields.flag()?,
            admitted_copy: fields.flag()?,
            native_crate: fields.text()?,
        })
    }
}

impl UnitNativeCrateRecord {
    /// The stored row, in `NATIVE_CRATE` order.
    fn value(&self) -> Value {
        record(NATIVE_CRATE, vec![text_value(&self.name), text_value(&self.path)])
    }

    /// Read the stored row, in `NATIVE_CRATE` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(NATIVE_CRATE, stored)?;
        Ok(Self {
            name: fields.text()?,
            path: fields.text()?,
        })
    }
}

impl UnitCloveRecord {
    /// The stored row, in `CLOVE` order.
    fn value(&self) -> Value {
        record(
            CLOVE,
            vec![
                text_value(&self.compiler),
                records(&self.configurations, UnitCloveConfigurationRecord::value),
                Value::Boolean(self.cplusplus),
                texts_value(&self.include),
                text_value(&self.library),
                text_value(&self.name),
                texts_value(&self.public_headers),
                text_value(&self.root),
            ],
        )
    }

    /// Read the stored row, in `CLOVE` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(CLOVE, stored)?;
        Ok(Self {
            compiler: fields.text()?,
            configurations: fields.list(UnitCloveConfigurationRecord::read)?,
            cplusplus: fields.flag()?,
            include: fields.texts()?,
            library: fields.text()?,
            name: fields.text()?,
            public_headers: fields.texts()?,
            root: fields.text()?,
        })
    }
}

impl UnitCloveConfigurationRecord {
    /// The stored row, in `CLOVE_CONFIGURATION` order.
    fn value(&self) -> Value {
        record(
            CLOVE_CONFIGURATION,
            vec![
                text_value(&self.archive),
                texts_value(&self.definitions),
                text_value(&self.identity),
                text_value(&self.name),
            ],
        )
    }

    /// Read the stored row, in `CLOVE_CONFIGURATION` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(CLOVE_CONFIGURATION, stored)?;
        Ok(Self {
            archive: fields.text()?,
            definitions: fields.texts()?,
            identity: fields.text()?,
            name: fields.text()?,
        })
    }
}

impl UnitTargetRecord {
    /// The stored row, in `TARGET` order.
    fn value(&self) -> Value {
        record(
            TARGET,
            vec![
                optional(self.api_level.map(integer)),
                texts_value(&self.definitions),
                optional_text(&self.deployment_target),
                optional(self.sdk.as_ref().map(UnitCapabilityRecord::value)),
                text_value(&self.target),
                optional(self.toolchain.as_ref().map(UnitCapabilityRecord::value)),
            ],
        )
    }

    /// Read the stored row, in `TARGET` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(TARGET, stored)?;
        Ok(Self {
            api_level: fields.optional(api_level)?,
            definitions: fields.texts()?,
            deployment_target: fields.optional_text()?,
            sdk: fields.optional(UnitCapabilityRecord::read)?,
            target: fields.text()?,
            toolchain: fields.optional(UnitCapabilityRecord::read)?,
        })
    }
}

/// An Android API level is a `u32`.
fn api_level(value: &Value) -> Result<i64, String> {
    let level = number(value)?;
    if !(0..=i64::from(u32::MAX)).contains(&level) {
        return Err("unit record API level outside u32".into());
    }
    Ok(level)
}

impl UnitCapabilityRecord {
    /// The stored row, in `CAPABILITY` order.
    fn value(&self) -> Value {
        record(
            CAPABILITY,
            vec![text_value(&self.capability), text_value(&self.version)],
        )
    }

    /// Read the stored row, in `CAPABILITY` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(CAPABILITY, stored)?;
        Ok(Self {
            capability: fields.text()?,
            version: fields.text()?,
        })
    }
}

impl UnitAccessRecord {
    /// The stored row, in `ACCESS` order.
    fn value(&self) -> Value {
        record(
            ACCESS,
            vec![
                texts_value(&self.sysroot_dependencies),
                texts_value(&self.toolchain_components),
                texts_value(&self.unstable_features),
            ],
        )
    }

    /// Read the stored row, in `ACCESS` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(ACCESS, stored)?;
        Ok(Self {
            sysroot_dependencies: fields.texts()?,
            toolchain_components: fields.texts()?,
            unstable_features: fields.texts()?,
        })
    }
}

impl UnitRustRefusalRecord {
    /// The stored row, in `RUST_REFUSAL` order; a reason or input kind outside its closed set is refused.
    fn value(&self) -> Result<Value, String> {
        Ok(record(
            RUST_REFUSAL,
            vec![
                Value::List(
                    self.changed
                        .iter()
                        .map(|kind| RUST_INPUT_KIND.value(kind))
                        .collect::<Result<_, _>>()?,
                ),
                text_value(&self.krate),
                RUST_REFUSAL_REASON.value(&self.reason)?,
                texts_value(&self.linked),
            ],
        ))
    }

    /// Read the stored row, in `RUST_REFUSAL` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(RUST_REFUSAL, stored)?;
        Ok(Self {
            changed: fields.list(|stored| RUST_INPUT_KIND.read(stored))?,
            krate: fields.text()?,
            reason: RUST_REFUSAL_REASON.read(fields.next()?)?,
            linked: fields.texts()?,
        })
    }
}

impl UnitCoverageRecord {
    /// The stored row, in `COVERAGE` order.
    fn value(&self) -> Value {
        record(COVERAGE, vec![text_value(&self.authority), text_value(&self.loaf)])
    }

    /// Read the stored row, in `COVERAGE` order.
    fn read(stored: &Value) -> Result<Self, String> {
        let mut fields = Fields::open(COVERAGE, stored)?;
        Ok(Self {
            authority: fields.text()?,
            loaf: fields.text()?,
        })
    }
}

/// Encode one unit as its Crumb row: the form Oven hands the compiler.
pub fn encode_unit_document(unit: &UnitRecord) -> Result<Vec<u8>, String> {
    write_wire(KINDS[0].0, &descriptions(), unit.value()?)
}

/// Decode one unit from its Crumb row, refusing a row written for another model version.
pub fn decode_unit_document(encoded: &[u8]) -> Result<UnitRecord, String> {
    let stored = read_wire(encoded, KINDS[0].0, &descriptions()).map_err(schema_mismatch)?;
    UnitRecord::read(&stored)
}

/// The dotted COMIC name each model's text path starts with: the model version, spelled as a COMIC name.
const UNIT_RECORD_TEXT_PATH: &str = "incan.compiler_unit.v5";

/// Every model with its six-byte selector and its COMIC path, the root's first, for the COMIC view.
fn text_models() -> Vec<(Vec<u8>, String, Description)> {
    let names = KINDS
        .iter()
        .map(|(selector, kind, _)| (*selector, *kind))
        .chain(ENUMS.iter().map(|set| (set.selector, set.name)));
    names
        .zip(descriptions())
        .map(|((selector, name), description)| {
            (
                selector[..6].to_vec(),
                format!("{UNIT_RECORD_TEXT_PATH}.{name}"),
                description,
            )
        })
        .collect()
}

/// Print one encoded unit as its COMIC text, which `oven describe-unit` shows.
pub fn unit_document_text(encoded: &[u8]) -> Result<String, String> {
    let stored = read_wire(encoded, KINDS[0].0, &descriptions()).map_err(schema_mismatch)?;
    internal_models_bindings::render_record(&text_models(), stored)
}

/// Read a unit from its canonical COMIC text, as `oven describe-unit` printed it.
pub fn read_unit_document_text(source: &str) -> Result<UnitRecord, String> {
    let stored = internal_models_bindings::read_record(&source.to_owned(), &text_models())?;
    UnitRecord::read(&stored)
}

/// Read one regular unit document under the same encoded byte limit as the unit record codec.
pub fn read_unit_document_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unit description is not a regular file",
        ));
    }
    let limit = u64::try_from(MAX_WIRE_BYTES).map_err(io::Error::other)?;
    let oversized = || io::Error::new(io::ErrorKind::InvalidData, "unit description exceeds its byte limit");
    if metadata.len() > limit {
        return Err(oversized());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).map_err(io::Error::other)?);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() > usize::try_from(limit).map_err(io::Error::other)? {
        return Err(oversized());
    }
    Ok(bytes)
}

/// The unit schema this crate writes and reads: its model version.
pub fn unit_schema() -> String {
    UNIT_RECORD_PROFILE.to_owned()
}

/// Name a description written for another model version than this reader's, rather than only the byte its reference
/// differs at: an Oven and a compiler of different generations wrote and read it.
fn schema_mismatch(error: String) -> String {
    if !error.contains("description_mismatch") {
        return error;
    }
    format!(
        "{error}: this unit description was written for another unit schema than this reader's, \
         `{UNIT_RECORD_PROFILE}`; an Oven and a compiler of different generations wrote and read it, so build Oven \
         with this toolchain"
    )
}

#[cfg(test)]
#[path = "unit_document_tests.rs"]
mod tests;
