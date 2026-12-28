//! A module's plan record: the plan function of every body of one module, as Bakery pages it for admission.

use std::collections::HashSet;
use std::ops::Range;

use internal_models_bindings::{MappedView, view_len};
use internal_models_native::record_lengths::record_length;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::records::lowering_events::{AdmittedDefinition, projected_definition};
use crate::wire::{
    MAX_RECORD_BYTES, MappedAdmittedRow, Schema, Shape, ShapeBody, ShapeField, Wire, WireField, admit_root_view,
    boolean_value, borrowed_text, decode_graph_row, encode_graph_row, field, items, number, required, text,
    tuple_items,
};

/// The family of a module's plan record.
pub const PLAN_MODULE_FAMILY: &str = "plan-module";
/// The suffix of a module's plan record page.
pub const PLAN_MODULE_PAGE: &str = ".incnmodule";
/// Request-private effect evidence, committed inside a newly folded module's record.
pub const PLAN_MODULE_REUSE_REPORT: &str = ".module-reuse";
/// The suffix of a page whose recorded node positions are the current source's.
pub const POSITIONED_MODULE_PAGE: &str = ".incnmodule.positioned";
/// The suffix of a page whose bodies must be placed at the current source's node positions.
pub const REPOSITION_MODULE_PAGE: &str = ".incnmodule.reposition";
/// The suffix of the note of a module whose every ordinary body was restored.
pub const ADMITTED_MODULE_NOTE: &str = ".admitted";
/// The suffix of the note of a module some of whose ordinary bodies were restored.
pub const PARTIAL_MODULE_NOTE: &str = ".partially-admitted";
/// The request-private authority page for modules selected by the current Oven activation.
pub const PLAN_MODULE_SELECTION_PAGE: &str = "plan-module-selection.crumb";
/// The existing wire limit, enforced before the compiler allocates a staged module selection.
pub const MAX_PLAN_MODULE_SELECTION_BYTES: u64 = MAX_RECORD_BYTES.unsigned_abs();

const PLAN_MODULE_SELECTOR: &[u8] = b"plnmod\x00";
const SEALED_MODULE_SELECTOR: &[u8] = b"plnmu3\x00";
const CARRIER_MODULE_SELECTOR: &[u8] = b"plnmu4\x00";
const TYPED_MODULE_SELECTOR: &[u8] = b"plnmu5\x00";
const MAX_PLAN_MODULE_FUNCTIONS: usize = 65_536;
const FUNCTION_FIELDS: usize = 4;

const EVENTS: ShapeField = ShapeField {
    identity: b"events",
    name: "events",
    storage: "list<binary>",
};
const FUNCTIONS: ShapeField = ShapeField {
    identity: b"funcs_",
    name: "functions",
    storage: "list<string>",
};
const MODULE: ShapeField = ShapeField {
    identity: b"module",
    name: "module",
    storage: "string",
};
static PLAN_MODULE: Shape = Shape {
    selector: PLAN_MODULE_SELECTOR,
    path: "incan.plan-module/2",
    body: ShapeBody::Record(&[EVENTS, FUNCTIONS, MODULE]),
};
static PLAN_MODULE_SCHEMA: Schema = Schema::new(&[&PLAN_MODULE]);
const SEALED_FIELDS: &[ShapeField] = &[
    EVENTS,
    FUNCTIONS,
    MODULE,
    ShapeField {
        identity: b"reuse_",
        name: "reuse",
        storage: "binary",
    },
];
static SEALED_MODULE: Shape = Shape {
    selector: SEALED_MODULE_SELECTOR,
    path: "incan.plan-module/3",
    body: ShapeBody::Record(SEALED_FIELDS),
};
static SEALED_MODULE_SCHEMA: Schema = Schema::new(&[&SEALED_MODULE]);
static CARRIER_MODULE: Shape = Shape {
    selector: CARRIER_MODULE_SELECTOR,
    path: "incan.plan-module/4",
    body: ShapeBody::Record(SEALED_FIELDS),
};
static CARRIER_MODULE_SCHEMA: Schema = Schema::new(&[&CARRIER_MODULE]);
static TYPED_MODULE: Shape = Shape {
    selector: TYPED_MODULE_SELECTOR,
    path: "incan.plan-module/5",
    body: ShapeBody::Record(SEALED_FIELDS),
};
static TYPED_POSITIONED_MODULE_SCHEMA: Schema = Schema::new(&[&TYPED_MODULE]);

/// Detect the optional committed reuse field from the bounded Crumb description reference.
fn references_format(bytes: &[u8], selector: &[u8]) -> bool {
    internal_models_bindings::single_row_reference_prefix(&bytes[..bytes.len().min(64)].to_vec(), &selector.to_vec())
}

/// One body of a module with a plan product: the owner its plan-function record is keyed by, the canonical identity of
/// the body, its native function name, the key of its product, and the final lowering event with the product.
#[derive(Clone, PartialEq, Eq)]
pub struct PlanModuleFunction {
    pub identity: String,
    pub symbol: String,
    pub function: String,
    pub key: String,
    pub event: Vec<u8>,
}

/// A module, named as lowering names it, with the plan function of every one of its bodies.
#[derive(Clone, PartialEq, Eq)]
pub struct PlanModuleValue {
    pub module: String,
    pub functions: Vec<PlanModuleFunction>,
}

/// One Plan member's checked identity and the event's range relative to the admitted page.
pub struct PlanModuleMember {
    /// Stable source declaration identity.
    pub identity: String,
    /// Physical symbol named by this page's event.
    pub symbol: String,
    /// Native function name.
    pub function: String,
    /// Retained function's product key.
    pub key: String,
    /// Event extent, valid only against the exact page from which this directory was read.
    pub event: Range<usize>,
}

/// Read a Plan page's directory without decoding or copying any of its stored events.
///
/// The caller binds the page bytes to their independently selected content before using any range.
pub fn read_plan_module_directory(view: &MappedView) -> Result<(String, Vec<PlanModuleMember>), String> {
    let (selector, schema) = module_format(view.0.as_bytes());
    let mut page = admit_root_view(view, selector, schema, "Plan module")?;
    module_directory(&mut page, view)
}

/// Read positioned member and reuse fields from one admitted page. Repositioning only needs the member directory.
pub fn read_plan_module_selection(
    view: &MappedView,
    module: &str,
    positioned: bool,
) -> Result<(Vec<PlanModuleMember>, Option<crate::PlanModuleReuse>), String> {
    let (selector, schema) = module_format(view.0.as_bytes());
    let mut page = admit_root_view(view, selector, schema, "Plan module")?;
    let (owner, members) = module_directory(&mut page, view)?;
    if owner != module {
        return Err("Plan module directory differs from the selected owner".into());
    }
    let reuse = if positioned {
        module_reuse(&mut page, selector)?
    } else {
        None
    };
    Ok((members, reuse))
}

/// Project the directory and event extents without materializing any event or reuse value.
fn module_directory(
    page: &mut MappedAdmittedRow<'_>,
    view: &MappedView,
) -> Result<(String, Vec<PlanModuleMember>), String> {
    let module = text(&page.row.read_field(b"module")?)?;
    let names = page.row.read_field(b"funcs_")?;
    let fields = items(&names)?;
    let count = fields.len() / FUNCTION_FIELDS;
    if module.is_empty() || count == 0 || count > MAX_PLAN_MODULE_FUNCTIONS || fields.len() != count * FUNCTION_FIELDS {
        return Err("malformed plan-module record".into());
    }
    let events = page.binary_list_views(b"events", record_length(count))?;
    let backing = view.0.as_bytes();
    let base = backing.as_ptr().addr();
    let mut members = Vec::with_capacity(count);
    let mut order = MemberOrder::default();
    for (fields, event) in fields.chunks_exact(FUNCTION_FIELDS).zip(events) {
        let [identity, symbol, function, key] = fields else {
            return Err("malformed Plan module member".into());
        };
        let (identity, symbol, function, key) = (
            borrowed_text(identity)?,
            borrowed_text(symbol)?,
            borrowed_text(function)?,
            borrowed_text(key)?,
        );
        order.admit(identity, symbol, function, key)?;
        let bytes = event.0.as_bytes();
        let start = bytes
            .as_ptr()
            .addr()
            .checked_sub(base)
            .ok_or("Plan event precedes its page")?;
        let end = start.checked_add(bytes.len()).ok_or("Plan event range overflowed")?;
        if bytes.is_empty() || end > backing.len() {
            return Err("Plan event has no bounded content".into());
        }
        members.push(PlanModuleMember {
            identity: identity.to_owned(),
            symbol: symbol.to_owned(),
            function: function.to_owned(),
            key: key.to_owned(),
            event: start..end,
        });
    }
    Ok((module, members))
}

/// Open the exact compiler-authored reuse evidence from the already authenticated page.
pub fn read_plan_module_reuse(view: &MappedView) -> Result<Option<crate::PlanModuleReuse>, String> {
    let (selector, schema) = module_format(view.0.as_bytes());
    let mut page = admit_root_view(view, selector, schema, "Plan module")?;
    module_reuse(&mut page, selector)
}

/// Project the reuse attachment under the admitted reader's exact schema.
fn module_reuse(page: &mut MappedAdmittedRow<'_>, selector: &[u8]) -> Result<Option<crate::PlanModuleReuse>, String> {
    if selector == PLAN_MODULE_SELECTOR {
        return Ok(None);
    }
    let payload = page.binary_view(b"reuse_")?;
    let bytes = payload.0.as_bytes();
    if selector == TYPED_MODULE_SELECTOR {
        return crate::PlanModuleReuse::decode_typed(bytes).map(Some);
    }
    let reuse = crate::PlanModuleReuse::decode_legacy(bytes)?;
    if (selector == CARRIER_MODULE_SELECTOR) == reuse.carriers.is_empty() {
        return Err("positioned Plan module has the wrong carrier schema".into());
    }
    Ok(Some(reuse))
}

/// Choose the Crumb shape from the independently declared reference selector.
fn module_format(bytes: &[u8]) -> (&'static [u8], &'static Schema) {
    if references_format(bytes, TYPED_MODULE_SELECTOR) {
        (TYPED_MODULE_SELECTOR, &TYPED_POSITIONED_MODULE_SCHEMA)
    } else if references_format(bytes, SEALED_MODULE_SELECTOR) {
        (SEALED_MODULE_SELECTOR, &SEALED_MODULE_SCHEMA)
    } else if references_format(bytes, CARRIER_MODULE_SELECTOR) {
        (CARRIER_MODULE_SELECTOR, &CARRIER_MODULE_SCHEMA)
    } else {
        (PLAN_MODULE_SELECTOR, &PLAN_MODULE_SCHEMA)
    }
}

// Oven prints these records in the reference models' `Name(field=value, ...)` text.
crate::structural_debug!(
    PlanModuleFunction,
    "PlanModuleFunction",
    identity,
    symbol,
    function,
    key,
    event
);
crate::structural_debug!(PlanModuleValue, "PlanModuleValue", module, functions);

/// Validate the same member roster in both readers and the writer.
#[derive(Default)]
struct MemberOrder<'a> {
    previous: String,
    names: HashSet<&'a str>,
}

impl<'a> MemberOrder<'a> {
    /// Require ascending checked identity and native name, with one member per native name and a canonical product key.
    fn admit(&mut self, identity: &str, symbol: &str, function: &'a str, key: &str) -> Result<(), String> {
        let order = format!("{identity}\n{function}");
        if [identity, symbol, function].iter().any(|field| field.is_empty()) || order <= self.previous {
            return Err("malformed plan-module record".into());
        }
        if !canonical_digest(key) || !self.names.insert(function) {
            return Err("Plan module page repeats a function or has a malformed member key".into());
        }
        self.previous = order;
        Ok(())
    }
}

/// Encode one module's plan functions as one Crumb row, in strictly ascending order of owner and function.
pub fn encode_plan_module(value: &PlanModuleValue) -> Result<Vec<u8>, String> {
    encode_plan_module_with_reuse(value, &[])
}

/// Publish the folded page with complete reuse evidence when it covers the same native functions.
///
/// The fold owns membership because it can publish only functions with current scalar read witnesses. A well-formed
/// summary for another roster cannot describe the folded page's effects. Malformed summaries still refuse publication.
pub fn encode_plan_module_with_reuse(value: &PlanModuleValue, reuse: &[u8]) -> Result<Vec<u8>, String> {
    if value.module.is_empty() || value.functions.is_empty() || value.functions.len() > MAX_PLAN_MODULE_FUNCTIONS {
        return Err("malformed plan-module record".into());
    }
    let mut flattened = Vec::with_capacity(value.functions.len() * FUNCTION_FIELDS);
    let mut events = Vec::with_capacity(value.functions.len());
    let mut order = MemberOrder::default();
    for function in &value.functions {
        if function.event.is_empty() {
            return Err("malformed plan-module record".into());
        }
        order.admit(&function.identity, &function.symbol, &function.function, &function.key)?;
        flattened.extend([
            Wire::Text(function.identity.clone()),
            Wire::Text(function.symbol.clone()),
            Wire::Text(function.function.clone()),
            Wire::Text(function.key.clone()),
        ]);
        events.push(Wire::Binary(function.event.clone()));
    }
    let mut fields = vec![
        required(b"events", Wire::List(events)),
        required(b"funcs_", Wire::List(flattened)),
        required(b"module", Wire::Text(value.module.clone())),
    ];
    let mut format = (PLAN_MODULE_SELECTOR, &PLAN_MODULE_SCHEMA);
    if !reuse.is_empty() {
        let summary = crate::PlanModuleReuse::decode(reuse)?;
        let mut members: HashSet<_> = summary.members.iter().map(|member| member.function.as_str()).collect();
        if members.len() == value.functions.len()
            && value
                .functions
                .iter()
                .all(|member| members.remove(member.function.as_str()))
        {
            let attachment = if reuse.starts_with(b"CRMB") {
                reuse.to_vec()
            } else {
                summary.encode()?
            };
            fields.push(required(b"reuse_", Wire::Binary(attachment)));
            format = (TYPED_MODULE_SELECTOR, &TYPED_POSITIONED_MODULE_SCHEMA);
        }
    }
    encode_graph_row(format.0, format.1, fields)
}

/// Decode one complete module row and refuse unordered, empty or trailing function fields.
pub fn decode_plan_module(encoded: &[u8]) -> Result<PlanModuleValue, String> {
    let (selector, schema) = module_format(encoded);
    let (mut row, _) = crate::wire::admit_root(encoded, selector, schema, "Plan module")?;
    let event_field = row.read_field(b"events")?;
    let events = items(&event_field)?;
    let member_field = row.read_field(b"funcs_")?;
    let fields = items(&member_field)?;
    let module = text(&row.read_field(b"module")?)?;
    if module.is_empty()
        || events.is_empty()
        || events.len() > MAX_PLAN_MODULE_FUNCTIONS
        || fields.len() != events.len() * FUNCTION_FIELDS
    {
        return Err("malformed plan-module record".into());
    }
    let mut functions = Vec::with_capacity(events.len());
    let mut order = MemberOrder::default();
    for (fields, event) in fields.chunks_exact(FUNCTION_FIELDS).zip(events) {
        let ([identity, symbol, function, key], Wire::Binary(event)) = (fields, event) else {
            return Err("malformed plan-module record".into());
        };
        let (identity, symbol, function, key) = (
            borrowed_text(identity)?,
            borrowed_text(symbol)?,
            borrowed_text(function)?,
            borrowed_text(key)?,
        );
        order.admit(identity, symbol, function, key)?;
        if event.is_empty() {
            return Err("malformed plan-module record".into());
        }
        functions.push(PlanModuleFunction {
            identity: identity.to_owned(),
            symbol: symbol.to_owned(),
            function: function.to_owned(),
            key: key.to_owned(),
            event: event.clone(),
        });
    }
    Ok(PlanModuleValue { module, functions })
}

const PLAN_MODULE_SELECTION_SELECTOR: &[u8] = b"plnwit\x00";
const PLAN_MODULE_ROSTER_SELECTOR: &[u8] = b"plnros\x00";
const PLAN_MODULE_ROSTER_PAGE: &[u8] = b"plnpgs\x00";
const SELECTED_MODULES: &str = "list<tuple<string,string,string,i64,boolean,i64,string>>";
const SELECTION_SCOPE: &str = "tuple<string,string,string,i64,string,string,string,string>";
static PLAN_MODULE_SELECTION: Shape = Shape {
    selector: PLAN_MODULE_SELECTION_SELECTOR,
    path: "incan.plan-module-selection/1",
    body: ShapeBody::Record(&[
        ShapeField {
            identity: b"module",
            name: "modules",
            storage: SELECTED_MODULES,
        },
        ShapeField {
            identity: b"scope_",
            name: "scope",
            storage: SELECTION_SCOPE,
        },
    ]),
};
static PLAN_MODULE_SELECTION_SCHEMA: Schema = Schema::new(&[&PLAN_MODULE_SELECTION]);
static PLAN_MODULE_ROSTER: Shape = Shape {
    selector: PLAN_MODULE_ROSTER_SELECTOR,
    path: "incan.plan-module-selection/2",
    body: ShapeBody::Record(&[
        field(b"count_", "page_count", "i64"),
        field(b"digest", "pages_digest", "string"),
        field(b"scope_", "scope", SELECTION_SCOPE),
    ]),
};
static PLAN_MODULE_PAGE_SHAPE: Shape = Shape {
    selector: PLAN_MODULE_ROSTER_PAGE,
    path: "incan.plan-module-selection.page/1",
    body: ShapeBody::Record(&[
        field(b"module", "modules", SELECTED_MODULES),
        field(b"number", "page_number", "i64"),
    ]),
};
static PLAN_MODULE_ROSTER_SCHEMA: Schema = Schema::new(&[&PLAN_MODULE_ROSTER]);
static PLAN_MODULE_PAGE_SCHEMA: Schema = Schema::new(&[&PLAN_MODULE_PAGE_SHAPE]);

/// The exact graph and producer against which Oven selected the request's module pages.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlanSelectionScope {
    pub store_root: String,
    pub placement: String,
    pub manifest: String,
    pub generation: i64,
    pub view: String,
    pub index: String,
    pub origin: String,
    pub profile: String,
}

/// The selected output key, content, function count, placement and namespace order of one module.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlanSelectedModule {
    pub module: String,
    pub output: String,
    pub digest: String,
    pub count: i64,
    pub positioned: bool,
    pub rank: i64,
    pub certificate: String,
}

/// One activation's module selection, independent of the files through which the compiler reads the page bodies.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlanModuleSelectionRecord {
    pub scope: PlanSelectionScope,
    pub modules: Vec<PlanSelectedModule>,
}

/// Project the native definition inputs from one authenticated, positioned module page.
pub fn read_positioned_plan_members(
    view: &MappedView,
    selected: &PlanSelectedModule,
) -> Result<Vec<AdmittedDefinition>, String> {
    validate_selected_modules(std::slice::from_ref(selected))?;
    if !selected.positioned || view_len(view) > MAX_RECORD_BYTES {
        return Err("selected Plan module lacks a bounded positioned page".into());
    }
    if format!("{:x}", Sha256::digest(view.0.as_bytes())) != selected.digest {
        return Err("positioned Plan bytes do not match the selected page digest".into());
    }
    let (module, members) = read_plan_module_directory(view)?;
    if module != selected.module {
        return Err("positioned Plan page differs from its selected module name".into());
    }
    if record_length(members.len()) != selected.count {
        return Err("positioned Plan declarations differ from the selected count".into());
    }
    let mut definitions = Vec::with_capacity(members.len());
    for member in &members {
        let mut event = view.clone();
        event.0 = view
            .0
            .slice(record_length(member.event.start), record_length(member.event.len()))
            .ok_or("positioned Plan event extends outside its admitted page")?;
        definitions.push(projected_definition(
            &event,
            &module,
            &member.function,
            &member.symbol,
            &member.key,
        )?);
    }
    Ok(definitions)
}

/// Accept only the canonical lowercase spelling of a raw SHA-256 digest.
fn canonical_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Require a concrete graph generation, placement and producer.
fn validate_selection_scope(scope: &PlanSelectionScope) -> Result<(), String> {
    if scope.generation <= 0
        || scope.placement.is_empty()
        || (scope.store_root.is_empty() && !scope.placement.starts_with("memory:"))
        || !canonical_digest(&scope.manifest)
        || scope.view.is_empty()
        || scope.index.is_empty()
        || scope.origin.is_empty()
        || scope.profile.is_empty()
    {
        return Err("malformed plan-module selection scope".into());
    }
    Ok(())
}

/// Check each selected module's identity, bounds and canonical name order.
fn validate_selected_modules(modules: &[PlanSelectedModule]) -> Result<(), String> {
    let mut previous = "";
    for module in modules {
        if module.module.as_str() <= previous
            || module.output.is_empty()
            || !canonical_digest(&module.digest)
            || !(1..=record_length(MAX_PLAN_MODULE_FUNCTIONS)).contains(&module.count)
            || module.rank < 0
        {
            return Err("malformed or unordered selected plan module".into());
        }
        previous = &module.module;
    }
    if previous.is_empty() {
        return Err("plan-module selection has no modules".into());
    }
    Ok(())
}

/// Decode the one canonical selector record without rebinding it to a different graph, placement or module order.
pub fn decode_plan_module_selection(encoded: &[u8]) -> Result<PlanModuleSelectionRecord, String> {
    let fields = decode_graph_row(
        encoded,
        PLAN_MODULE_SELECTION_SELECTOR,
        &PLAN_MODULE_SELECTION_SCHEMA,
        2,
    )?;
    let scope = read_selection_scope(&fields[1].value)?;
    let modules = read_selected_modules(&fields[0].value)?;
    validate_selected_modules(&modules)?;
    Ok(PlanModuleSelectionRecord { scope, modules })
}

/// Read a version-two roster from bounded pages and authenticate the complete ordered inventory against the header.
/// The legacy version-one roster remains a valid complete selection during toolchain bootstrap.
pub fn decode_staged_plan_module_selection(
    encoded: &[u8],
    mut page_at: impl FnMut(usize) -> Result<Vec<u8>, String>,
) -> Result<PlanModuleSelectionRecord, String> {
    if references_format(encoded, PLAN_MODULE_SELECTION_SELECTOR) {
        return decode_plan_module_selection(encoded);
    }
    let fields = decode_graph_row(encoded, PLAN_MODULE_ROSTER_SELECTOR, &PLAN_MODULE_ROSTER_SCHEMA, 3)?;
    let count = usize::try_from(number(&fields[0].value)?).map_err(|error| error.to_string())?;
    let expected = text(&fields[1].value)?;
    if count == 0 || !canonical_digest(&expected) {
        return Err("invalid plan-module selection roster".into());
    }
    let scope = read_selection_scope(&fields[2].value)?;
    let mut hasher = Sha256::new();
    let mut modules = Vec::new();
    for ordinal in 0..count {
        let encoded = page_at(ordinal)?;
        hasher.update(&encoded);
        let page = decode_graph_row(&encoded, PLAN_MODULE_ROSTER_PAGE, &PLAN_MODULE_PAGE_SCHEMA, 2)?;
        if number(&page[1].value)? != record_length(ordinal) {
            return Err("plan-module selection page is out of order".into());
        }
        let selected = read_selected_modules(&page[0].value)?;
        if selected.is_empty() || selected.len() > 128 {
            return Err("invalid plan-module selection page width".into());
        }
        modules.extend(selected);
    }
    if format!("{:x}", hasher.finalize()) != expected {
        return Err("plan-module selection pages differ from the accepted digest".into());
    }
    validate_selected_modules(&modules)?;
    Ok(PlanModuleSelectionRecord { scope, modules })
}

/// Read and validate the scope shared by the selections in both encodings.
fn read_selection_scope(value: &Wire) -> Result<PlanSelectionScope, String> {
    let scope = tuple_items(value, 8)?;
    let scope = PlanSelectionScope {
        store_root: text(&scope[0])?,
        placement: text(&scope[1])?,
        manifest: text(&scope[2])?,
        generation: number(&scope[3])?,
        view: text(&scope[4])?,
        index: text(&scope[5])?,
        origin: text(&scope[6])?,
        profile: text(&scope[7])?,
    };
    validate_selection_scope(&scope)?;
    Ok(scope)
}

/// Decode the module witness tuples in the ordering supplied by a single admitted row.
fn read_selected_modules(value: &Wire) -> Result<Vec<PlanSelectedModule>, String> {
    items(value)?
        .iter()
        .map(|module| {
            let module = tuple_items(module, 7)?;
            Ok(PlanSelectedModule {
                module: text(&module[0])?,
                output: text(&module[1])?,
                digest: text(&module[2])?,
                count: number(&module[3])?,
                positioned: boolean_value(&module[4])?,
                rank: number(&module[5])?,
                certificate: text(&module[6])?,
            })
        })
        .collect()
}

/// The Crumb reference selector declared by a complete positioned module note.
pub const WHOLE_ADMISSION_SELECTOR: &[u8] = b"admwhl\x00";
pub(crate) static WHOLE_ADMISSION: Shape = Shape {
    selector: WHOLE_ADMISSION_SELECTOR,
    path: "incan.module-admission-whole/1",
    body: ShapeBody::Record(&[
        field(b"count_", "count", "i64"),
        field(b"digest", "digest", "string"),
        field(b"module", "module", "string"),
        field(b"output", "output", "string"),
        field(b"select", "selection", "string"),
    ]),
};
static WHOLE_ADMISSION_SCHEMA: Schema = Schema::new(&[&WHOLE_ADMISSION]);

/// A lowering outcome that names the entire current positioned module selected by this compile request.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WholeModuleAdmission {
    pub module: String,
    pub output: String,
    pub digest: String,
    pub count: i64,
    pub selection: String,
}

impl WholeModuleAdmission {
    /// Check the wire fields before joining this outcome to its independent selection and staged page.
    fn validate(&self) -> Result<(), String> {
        if self.module.is_empty()
            || self.output.is_empty()
            || !canonical_digest(&self.digest)
            || !canonical_digest(&self.selection)
            || !(1..=record_length(MAX_PLAN_MODULE_FUNCTIONS)).contains(&self.count)
        {
            return Err("malformed whole-module Plan admission".into());
        }
        Ok(())
    }
}

/// Encode one versioned complete admission, without repeating function identities or placement.
pub fn encode_whole_module_admission(note: &WholeModuleAdmission) -> Result<Vec<u8>, String> {
    note.validate()?;
    encode_graph_row(
        WHOLE_ADMISSION_SELECTOR,
        &WHOLE_ADMISSION_SCHEMA,
        vec![
            required(b"count_", Wire::Signed(i128::from(note.count))),
            required(b"digest", Wire::Text(note.digest.clone())),
            required(b"module", Wire::Text(note.module.clone())),
            required(b"output", Wire::Text(note.output.clone())),
            required(b"select", Wire::Text(note.selection.clone())),
        ],
    )
}

/// Decode the exact whole-admission row. A caller must still bind its selection and positioned module page.
pub fn decode_whole_module_admission(encoded: &[u8]) -> Result<WholeModuleAdmission, String> {
    let fields = decode_graph_row(encoded, WHOLE_ADMISSION_SELECTOR, &WHOLE_ADMISSION_SCHEMA, 5)?;
    whole_admission_fields(&fields)
}

/// Interpret the shared whole-admission fields once the exact versioned root has been admitted.
pub(crate) fn whole_admission_fields(fields: &[WireField]) -> Result<WholeModuleAdmission, String> {
    let [count, digest, module, output, selection] = fields else {
        return Err("whole-module Plan admission has the wrong field count".into());
    };
    let note = WholeModuleAdmission {
        count: number(&count.value)?,
        digest: text(&digest.value)?,
        module: text(&module.value)?,
        output: text(&output.value)?,
        selection: text(&selection.value)?,
    };
    note.validate()?;
    Ok(note)
}

/// The exact set of compact admission notes published by a request, carried through native handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactAdmissionPin {
    pub count: u64,
    pub digest: [u8; 32],
}

/// Pin the exact emitted set, including an empty set, in strictly ascending UTF-8 module order.
pub fn compact_admission_pin<'a>(
    notes: impl IntoIterator<Item = (&'a str, [u8; 32])>,
) -> Result<CompactAdmissionPin, String> {
    let mut hash = Sha256::new();
    hash.update(b"incan.plan-compact-admissions/1\x00");
    let mut count = 0u64;
    let mut previous = "";
    for (module, note_digest) in notes {
        if module <= previous {
            return Err("compact admissions repeat a module or differ from canonical name order".into());
        }
        let length =
            u64::try_from(module.len()).map_err(|_| "a compact admission module name exceeds 64 bits".to_owned())?;
        hash.update(length.to_be_bytes());
        hash.update(module.as_bytes());
        hash.update(note_digest);
        count += 1;
        previous = module;
    }
    hash.update(count.to_be_bytes());
    Ok(CompactAdmissionPin {
        count,
        digest: hash.finalize().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        AdmittedDefinition, CompactAdmissionPin, Digest, MAX_PLAN_MODULE_FUNCTIONS, PLAN_MODULE_SCHEMA,
        PlanModuleFunction, PlanModuleValue, PlanSelectedModule, Sha256, WholeModuleAdmission, compact_admission_pin,
        decode_plan_module, decode_whole_module_admission, encode_plan_module, encode_plan_module_with_reuse,
        encode_whole_module_admission, projected_definition, read_plan_module_directory, read_plan_module_reuse,
        read_positioned_plan_members, record_length,
    };
    use crate::records::lowering_events::{
        AdmittedFunction, AdmittedModule, LoweringEvent, decode_lowering_event, decode_module_note,
        encode_lowering_event, encode_module_note,
    };
    use crate::wire::{take_materialized_binary_bytes, take_owned_text_copies};
    use crate::{
        Function, Local, PlanFunctionRecord, PlanType, RvalueKind, TerminatorKind, WirePositions, assign, block,
        decode_plan_function_record, encode_plan_function_record, encode_product, integer, open_lowering_event,
        open_plan_function_record, place, place_mapped_product_record, place_product_record, plan_function_digest,
        source_span,
    };
    use internal_models_bindings::{
        binary_list_field_views, binary_message, complete_view, create_budget, crumb_message, mapped_bytes,
        view_request,
    };

    /// Authenticate both sides of a page boundary before any selected module may reach native admission.
    #[test]
    fn a_staged_selection_checks_the_order_and_digest_of_its_pages() -> Result<(), String> {
        use super::{
            PLAN_MODULE_PAGE_SCHEMA, PLAN_MODULE_ROSTER_PAGE, PLAN_MODULE_ROSTER_SCHEMA, PLAN_MODULE_ROSTER_SELECTOR,
            Wire, decode_staged_plan_module_selection, encode_graph_row, required,
        };
        let token = "ab".repeat(32);
        let page = |ordinal, modules: std::ops::Range<usize>| {
            let rows = modules
                .map(|index| {
                    Wire::Tuple(vec![
                        Wire::Text(format!("module-{index:03}")),
                        Wire::Text(format!("record-{index}")),
                        Wire::Text(token.clone()),
                        Wire::Signed(1),
                        Wire::Boolean(true),
                        Wire::Signed(0),
                        Wire::Text("certificate".into()),
                    ])
                })
                .collect();
            encode_graph_row(
                PLAN_MODULE_ROSTER_PAGE,
                &PLAN_MODULE_PAGE_SCHEMA,
                vec![
                    required(b"module", Wire::List(rows)),
                    required(b"number", Wire::Signed(ordinal)),
                ],
            )
        };
        let pages = [page(0, 0..128)?, page(1, 128..129)?];
        let header = encode_graph_row(
            PLAN_MODULE_ROSTER_SELECTOR,
            &PLAN_MODULE_ROSTER_SCHEMA,
            vec![
                required(b"count_", Wire::Signed(2)),
                required(b"digest", Wire::Text(format!("{:x}", Sha256::digest(pages.concat())))),
                required(
                    b"scope_",
                    Wire::Tuple(vec![
                        Wire::Text("/store".into()),
                        Wire::Text("disk".into()),
                        Wire::Text(token.clone()),
                        Wire::Signed(1),
                        Wire::Text("view".into()),
                        Wire::Text("index".into()),
                        Wire::Text("origin".into()),
                        Wire::Text("profile".into()),
                    ]),
                ),
            ],
        )?;
        assert_eq!(
            decode_staged_plan_module_selection(&header, |ordinal| Ok(pages[ordinal].clone()))?
                .modules
                .len(),
            129
        );
        assert!(decode_staged_plan_module_selection(&header, |ordinal| Ok(pages[1 - ordinal].clone())).is_err());
        let altered = page(1, 129..130)?;
        assert!(
            decode_staged_plan_module_selection(&header, |ordinal| Ok(if ordinal == 1 {
                altered.clone()
            } else {
                pages[ordinal].clone()
            }))
            .is_err()
        );
        let damaged = &header[..header.len() - 1];
        assert!(super::references_format(damaged, PLAN_MODULE_ROSTER_SELECTOR));
        let current = super::decode_graph_row(damaged, PLAN_MODULE_ROSTER_SELECTOR, &PLAN_MODULE_ROSTER_SCHEMA, 3)
            .err()
            .ok_or("damaged roster must refuse")?;
        assert!(matches!(
            decode_staged_plan_module_selection(damaged, |_| Err("unexpected page".into())),
            Err(error) if error == current
        ));
        Ok(())
    }

    /// Build a real positioned event whose owned decode would materialize its complete native function product.
    fn projected_event() -> Result<PlanModuleFunction, String> {
        let span = source_span("probe.incn", 11, 5);
        let body = block(
            vec![assign(place(0, &span), RvalueKind::Use(integer(10, &span)), &span)],
            TerminatorKind::Return,
            &span,
        );
        let function = Function::new(
            "probe_run".into(),
            Vec::new(),
            PlanType::Int,
            vec![Local {
                ty: PlanType::Int,
                span: span.clone(),
            }],
            vec![body],
            span,
        );
        let encoded = encode_product(&function, &[], &[], &[])?;
        let product = encode_plan_function_record(&PlanFunctionRecord {
            inputs: vec!["probe".into()],
            digest: plan_function_digest(&encoded, &[])?,
            function: encoded,
            requests: Vec::new(),
        })?;
        let key = "2a".repeat(32);
        let symbol = "pub::probe::run";
        let event = encode_lowering_event(&LoweringEvent {
            function: "probe_run".into(),
            module: "probe".into(),
            identity: symbol.into(),
            product,
            key: key.clone(),
            reused: true,
            ..LoweringEvent::default()
        })?;
        Ok(PlanModuleFunction {
            identity: "function:probe::run|signature".into(),
            symbol: symbol.into(),
            function: "probe_run".into(),
            key,
            event,
        })
    }

    /// One admitted module field keeps its actual event bytes at the existing anchor, with work and range refusals.
    #[test]
    fn admitted_plan_events_keep_their_immutable_backing() -> Result<(), String> {
        let function = projected_event()?;
        let event = function.event.clone();
        let value = PlanModuleValue {
            module: "probe".into(),
            functions: vec![function],
        };
        check_module_reuse_compatibility(&value)?;
        let encoded = encode_plan_module(&value)?;
        let _ = take_materialized_binary_bytes();
        let decoded = decode_plan_module(&encoded)?;
        assert_eq!(decoded.functions[0].event, event);
        let old_event = decode_lowering_event(&decoded.functions[0].event)?;
        let old_product = decode_plan_function_record(&old_event.product)?;
        let body_bytes = old_product.function.len();
        assert!(body_bytes > 0);
        assert_eq!(take_materialized_binary_bytes(), event.len());

        let owner = mapped_bytes(&encoded)?;
        let backing = complete_view(&owner).ok_or("fixture has no bounded module view")?;
        let mut request = view_request(&backing, false, true);
        for description in PLAN_MODULE_SCHEMA.descriptions() {
            request.supply(description.clone());
        }
        request.allow(1_048_576, 1_048_576, 128);
        let admitted = request.admit();
        assert!(admitted.admitted(), "{}", admitted.category);
        let budget = |bytes| create_budget(bytes, 1_048_576, 128).map_err(|error| crumb_message(&error));
        let field = b"events".to_vec();
        let views = binary_list_field_views(&admitted, &backing, &field, 1, &mut budget(1_048_576)?)
            .map_err(|error| binary_message(&error));
        assert!(views.is_ok(), "the admitted module's exact event was not projected");
        let [view]: [_; 1] = views?.try_into().map_err(|_| "module projection changed event count")?;
        let source = backing.0.as_bytes();
        let kept = view.0.as_bytes();
        let offset = kept
            .as_ptr()
            .addr()
            .checked_sub(source.as_ptr().addr())
            .ok_or("shared view left parent")?;
        assert_eq!(source.get(offset..offset + kept.len()), Some(kept));
        assert_eq!(kept, event);
        assert_eq!(take_materialized_binary_bytes(), 0);

        let (mut indexed_event, product) = open_lowering_event(&view)?;
        assert!(indexed_event.product.is_empty());
        assert_eq!(product.0.as_bytes(), old_event.product);
        let (mut indexed_product, function) = open_plan_function_record(&product)?;
        assert!(indexed_product.function.is_empty());
        assert_eq!(function.0.as_bytes(), old_product.function);
        let body_start = function.0.as_bytes().as_ptr().addr() - source.as_ptr().addr();
        assert_eq!(
            source.get(body_start..body_start + body_bytes),
            Some(function.0.as_bytes())
        );
        assert_eq!(take_materialized_binary_bytes(), 0);
        indexed_event.product = product.0.as_bytes().to_vec();
        indexed_product.function = function.0.as_bytes().to_vec();
        assert_eq!(indexed_event, old_event);
        assert_eq!(indexed_product, old_product);
        let placement = WirePositions::preserve();
        let linked = std::collections::BTreeSet::new();
        let mapped = place_mapped_product_record(&function, &placement)?;
        let owned = place_product_record(&old_product.function, &placement)?;
        assert_eq!(mapped.restore(&[], &linked)?, owned.restore(&[], &linked)?);

        for (count, bytes, reason) in [(2, 1_048_576, "arity_mismatch"), (1, 1, "limit_exceeded")] {
            let refused = binary_list_field_views(&admitted, &backing, &field, count, &mut budget(bytes)?)
                .map_err(|error| binary_message(&error));
            assert!(matches!(refused, Err(message) if message.contains(reason)));
        }
        let clipped_owner = mapped_bytes(&source[..4].to_vec())?;
        let clipped = complete_view(&clipped_owner).ok_or("fixture clip refused")?;
        let refused = binary_list_field_views(&admitted, &clipped, &field, 1, &mut budget(1_048_576)?);
        assert!(matches!(refused, Err(error) if binary_message(&error).contains("invalid_offsets")));
        Ok(())
    }

    /// Verify current, legacy and edited reuse attachments against the same published module.
    fn check_module_reuse_compatibility(value: &PlanModuleValue) -> Result<(), String> {
        let sealed = crate::PlanModuleReuse {
            carriers: vec![crate::EnumDeclaration::new(
                "probe_carrier".into(),
                false,
                Vec::new(),
                Vec::new(),
                source_span("probe.incn", 11, 5),
            )],
            context: format!("sha256:{}", "ab".repeat(32)),
            members: vec![crate::PlanModuleReuseMember {
                function: "probe_run".into(),
                line: 1,
                helpers: Vec::new(),
                references: vec![crate::PlanModuleReference::from(&crate::EventReference {
                    kind: "enum".into(),
                    index: 0,
                    name: "probe_carrier".into(),
                })],
            }],
            externals: vec![crate::ExternalFunction {
                loan_contract: Default::default(),
                path: "std::probe".into(),
                type_arguments: Vec::new(),
                parameters: vec![crate::PlanType::Int],
                return_type: crate::PlanType::Bool,
                span: source_span("probe.incn", 12, 3),
            }],
            requests: Vec::new(),
        };
        let exchange = sealed.encode()?;
        assert!(exchange.starts_with(b"CRMB"));
        let bytes = encode_plan_module_with_reuse(value, &exchange)?;
        let backing = complete_view(&mapped_bytes(&bytes)?).ok_or("sealed module has no backing")?;
        assert_eq!(&decode_plan_module(&bytes)?, value);
        assert_eq!(read_plan_module_directory(&backing)?.1[0].function, "probe_run");
        let restored = read_plan_module_reuse(&backing)?.ok_or("sealed module lost reuse")?;
        assert_eq!(restored.context, sealed.context);
        assert_eq!(restored.carriers, sealed.carriers);
        assert!(restored.externals == sealed.externals);
        let legacy = serde_json::to_vec(&sealed).map_err(|why| why.to_string())?;
        let legacy_fields = vec![
            super::required(
                b"events",
                super::Wire::List(vec![super::Wire::Binary(value.functions[0].event.clone())]),
            ),
            super::required(
                b"funcs_",
                super::Wire::List(
                    [
                        value.functions[0].identity.clone(),
                        value.functions[0].symbol.clone(),
                        value.functions[0].function.clone(),
                        value.functions[0].key.clone(),
                    ]
                    .into_iter()
                    .map(super::Wire::Text)
                    .collect(),
                ),
            ),
            super::required(b"module", super::Wire::Text(value.module.clone())),
            super::required(b"reuse_", super::Wire::Binary(legacy)),
        ];
        let legacy = super::encode_graph_row(
            super::CARRIER_MODULE_SELECTOR,
            &super::CARRIER_MODULE_SCHEMA,
            legacy_fields,
        )?;
        let legacy_view = complete_view(&mapped_bytes(&legacy)?).ok_or("legacy module has no backing")?;
        let legacy = read_plan_module_reuse(&legacy_view)?.ok_or("legacy module lost reuse")?;
        assert_eq!(legacy.encode()?, exchange);
        let edited = PlanModuleValue {
            module: "probe".into(),
            functions: vec![PlanModuleFunction {
                function: "another".into(),
                ..value.functions[0].clone()
            }],
        };
        // An edited fold can publish its valid members without carrying an earlier roster's effects.
        let replaced = encode_plan_module_with_reuse(&edited, &sealed.encode()?)?;
        assert_eq!(replaced, encode_plan_module(&edited)?);
        assert_eq!(decode_plan_module(&replaced)?, edited);
        assert!(encode_plan_module_with_reuse(&edited, b"invalid").is_err());
        Ok(())
    }

    /// A selected page with bad declaration text refuses before a mismatched member count.
    fn refuse_invalid_declaration_text(encoded: &[u8], selected: &PlanSelectedModule) -> Result<(), String> {
        // The declaration owner appears only in the outer page; the event uses the separate public symbol.
        let identity = b"function:probe::run|signature";
        let mut damaged = encoded.to_vec();
        let offset = damaged
            .windows(identity.len())
            .position(|window| window == identity)
            .ok_or("fixture declaration text missing")?;
        damaged[offset] = 0xff;
        let selected = PlanSelectedModule {
            digest: format!("{:x}", Sha256::digest(&damaged)),
            count: 2,
            ..selected.clone()
        };
        let owner = mapped_bytes(&damaged)?;
        let view = complete_view(&owner).ok_or("invalid text fixture backing missing")?;
        let refused = read_positioned_plan_members(&view, &selected);
        assert!(matches!(refused, Err(reason) if reason.contains("invalid_utf8")));
        Ok(())
    }

    /// Historical pages can encode two checked declarations for one native name. Every reader must refuse them.
    #[test]
    fn module_directory_refuses_repeated_native_function() -> Result<(), String> {
        use super::{PLAN_MODULE_SELECTOR, Wire, encode_graph_row, required};

        let key = "a".repeat(64);
        let names = ["first", "symbol1", "run", &key, "second", "symbol2", "run", &key]
            .into_iter()
            .map(|field| Wire::Text(field.into()))
            .collect();
        let encoded = encode_graph_row(
            PLAN_MODULE_SELECTOR,
            &PLAN_MODULE_SCHEMA,
            vec![
                required(
                    b"events",
                    Wire::List(vec![Wire::Binary(vec![1]), Wire::Binary(vec![2])]),
                ),
                required(b"funcs_", Wire::List(names)),
                required(b"module", Wire::Text("probe".into())),
            ],
        )?;
        let owner = mapped_bytes(&encoded)?;
        let view = complete_view(&owner).ok_or("no mapped fixture page")?;
        assert!(super::read_plan_module_selection(&view, "probe", false).is_err());
        assert!(read_plan_module_directory(&view).is_err());
        assert!(decode_plan_module(&encoded).is_err());
        Ok(())
    }

    /// Member projection returns its exact native fingerprints without making owned declaration copies.
    #[test]
    fn selected_positioned_members_need_the_exact_admitted_backing() -> Result<(), String> {
        let function = projected_event()?;
        let prior = decode_lowering_event(&function.event)?;
        let old = decode_plan_function_record(&prior.product)?;
        let expected = AdmittedDefinition {
            function: function.function.clone(),
            identity: function.symbol.clone(),
            key: function.key.clone(),
            digest: old.digest,
        };
        assert_ne!(function.identity, expected.identity);
        let event_owner = mapped_bytes(&function.event)?;
        let event = complete_view(&event_owner).ok_or("fixture event backing missing")?;
        let _ = take_owned_text_copies();
        assert_eq!(
            projected_definition(&event, "probe", &function.function, &function.symbol, &function.key)?,
            expected
        );
        let event_text_copies = take_owned_text_copies();
        // Include the outer module name when isolating declaration copies.
        let other_text_copies = event_text_copies + 1;
        let mut page = PlanModuleValue {
            module: "probe".into(),
            functions: vec![function],
        };
        let encoded = encode_plan_module(&page)?;
        let selected = PlanSelectedModule {
            module: page.module.clone(),
            output: "probe-positioned-module".into(),
            digest: format!("{:x}", Sha256::digest(&encoded)),
            count: 1,
            positioned: true,
            rank: 1,
            certificate: "compiled-check".into(),
        };
        let owner = mapped_bytes(&encoded)?;
        let view = complete_view(&owner).ok_or("no mapped fixture page")?;
        let _ = take_materialized_binary_bytes();
        let _ = take_owned_text_copies();
        let projected = read_positioned_plan_members(&view, &selected);
        assert!(
            projected.is_ok(),
            "the exact positioned selection did not resolve its native member"
        );
        assert_eq!(projected?, [expected]);
        assert_eq!(take_materialized_binary_bytes(), 0);
        let declaration_copies = take_owned_text_copies()
            .checked_sub(other_text_copies)
            .ok_or("projection omitted the module or event text reads")?;

        let wrong_arity = PlanSelectedModule {
            count: 2,
            ..selected.clone()
        };
        assert!(matches!(read_positioned_plan_members(&view, &wrong_arity),
                     Err(reason) if reason.contains("selected count")));
        refuse_invalid_declaration_text(&encoded, &selected)?;
        let repositioned = PlanSelectedModule {
            positioned: false,
            ..selected.clone()
        };
        assert!(read_positioned_plan_members(&view, &repositioned).is_err());

        let mut damaged = encoded.clone();
        let last = damaged.last_mut().ok_or("fixture page unexpectedly empty")?;
        *last ^= 1;
        assert_eq!(damaged.len(), encoded.len());
        page.module = "foreign".into();
        let foreign = encode_plan_module(&page)?;
        assert_eq!(decode_plan_module(&foreign)?.module, page.module);
        for offered in [damaged, foreign.clone()] {
            let owner = mapped_bytes(&offered)?;
            let offered = complete_view(&owner).ok_or("fixture backing missing")?;
            assert!(
                matches!(read_positioned_plan_members(&offered, &selected),
                         Err(reason) if reason.contains("selected page digest")),
                "same-size damaged or coherent foreign bytes were admitted under the old SHA"
            );
        }
        let foreign_selected = PlanSelectedModule {
            digest: format!("{:x}", Sha256::digest(&foreign)),
            ..selected
        };
        let foreign_owner = mapped_bytes(&foreign)?;
        let foreign_view = complete_view(&foreign_owner).ok_or("foreign fixture backing missing")?;
        assert!(matches!(read_positioned_plan_members(&foreign_view, &foreign_selected),
                     Err(reason) if reason.contains("selected module name")));
        assert_eq!(
            declaration_copies, 0,
            "positioned Plan projection copied declaration text"
        );
        assert_eq!(
            event_text_copies, 0,
            "positioned Plan projection copied event header text"
        );
        Ok(())
    }

    /// One positioned module note is smaller in shape and remains distinguishable from existing scalar notes.
    #[test]
    fn a_whole_module_note_binds_the_exact_versioned_fields() -> Result<(), String> {
        let note = WholeModuleAdmission {
            module: "probe".into(),
            output: "plan-module\tprobe".into(),
            digest: "2a".repeat(32),
            count: 1,
            selection: "e3".repeat(32),
        };
        let encoded = encode_whole_module_admission(&note);
        assert!(encoded.is_ok(), "whole module writer refused a current positioned note");
        let encoded = encoded?;
        let observed = decode_whole_module_admission(&encoded)?;
        assert_eq!(observed, note);
        assert_eq!(encode_whole_module_admission(&observed)?, encoded);
        assert!(decode_module_note(&encoded).is_err());
        for invalid in [
            WholeModuleAdmission {
                selection: note.selection.to_uppercase(),
                ..note.clone()
            },
            WholeModuleAdmission {
                digest: "a".repeat(63),
                ..note.clone()
            },
            WholeModuleAdmission {
                count: 0,
                ..note.clone()
            },
            WholeModuleAdmission {
                count: record_length(MAX_PLAN_MODULE_FUNCTIONS) + 1,
                ..note.clone()
            },
            WholeModuleAdmission {
                output: String::new(),
                ..note.clone()
            },
            WholeModuleAdmission {
                module: String::new(),
                ..note.clone()
            },
        ] {
            assert!(encode_whole_module_admission(&invalid).is_err());
        }
        let scalar = AdmittedModule {
            module: note.module.clone(),
            complete: true,
            functions: vec![AdmittedFunction {
                function: "probe_run".into(),
                identity: "pub::probe::run".into(),
                references: Vec::new(),
                placement: None,
            }],
            inspected: false,
        };
        let encoded = encode_module_note(&scalar)?;
        assert_eq!(decode_module_note(&encoded)?, scalar);
        assert!(decode_whole_module_admission(&encoded).is_err());
        Ok(())
    }

    /// The compact-set fingerprint uses UTF-8 byte lengths, exact note hashes, canonical order and final count.
    #[test]
    fn the_set_pin_keeps_compact_notes_in_exact_name_order() -> Result<(), String> {
        let first = ("a", std::array::from_fn(|index| index.to_le_bytes()[0]));
        let second = ("ä", std::array::from_fn(|index| (index + 32).to_le_bytes()[0]));
        let expected = CompactAdmissionPin {
            count: 2,
            digest: [
                61, 227, 213, 16, 15, 55, 21, 121, 227, 50, 42, 160, 251, 137, 238, 166, 252, 236, 78, 251, 135, 195,
                240, 150, 208, 77, 0, 116, 230, 153, 128, 86,
            ],
        };
        assert_eq!(compact_admission_pin([first, second])?, expected);
        assert_ne!(compact_admission_pin([first])?, expected);
        let empty = CompactAdmissionPin {
            count: 0,
            digest: [
                149, 238, 125, 89, 242, 99, 68, 174, 175, 86, 3, 135, 30, 209, 61, 32, 251, 208, 86, 56, 223, 193, 156,
                128, 75, 36, 208, 42, 186, 249, 13, 152,
            ],
        };
        assert_eq!(
            compact_admission_pin([])?,
            empty,
            "selected empty compact publication has no independently settled fingerprint"
        );
        assert!(compact_admission_pin([first, first]).is_err());
        assert!(compact_admission_pin([second, first]).is_err());
        assert!(compact_admission_pin([("", first.1)]).is_err());
        Ok(())
    }
}
