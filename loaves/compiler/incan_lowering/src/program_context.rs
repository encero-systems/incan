//! Immutable program mappings shared by ordinary, instantiated, and lifted function frames.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use incan_mir_plan_native::SharedShape;
use incan_semantics_core::body_ir::{
    BodyIrModule, EnumDeclaration, NominalDeclaration, StaticDeclaration, StaticInitializer, ValueEnumDeclaration,
};
use incan_semantics_core::executable_representation::ExecutableDiagnosticFacts;
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use crate::body_index::{BodyIndex, empty_body_index};
use crate::declared_content::ContentLedger;
use crate::decorator_caches::DecoratorDeclaration;
use crate::module_initializers::ModuleInitializers;
use crate::native_type_identity::{ConstructorIndex, extend_constructor_index};
use crate::nominal_records::{DescribedNominals, RecordedLayouts};
use crate::runtime_calls::RuntimeDeclarations;
use crate::signature_lifetimes::NominalSignatures;

/// One validated source body or SDK item rendering a retained nominal through a shared receiver.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayFunction {
    pub owner: i64,
    pub selection: DisplaySelection,
}

/// The display method selected once for a nominal: its checked source body, or the native entry an SDK item
/// publishes. Declaration preparation and lowering both read this value; neither selects again.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplaySelection {
    /// The checked source body's function symbol.
    Source(String),
    /// The SDK item's native path, entered with the shared-receiver ABI of `model_display_declaration`.
    Native(String),
}

/// The tests a test unit's session collected: their names in the unit's entry file, the only file they are read from.
#[derive(Clone, Debug, Default)]
pub struct CollectedTests {
    entry_file: String,
    names: BTreeSet<String>,
}

impl CollectedTests {
    /// The collected names of the entry file; a program or library unit collects none.
    pub fn new(entry_file: &str, names: &[String]) -> Self {
        Self {
            entry_file: entry_file.to_owned(),
            names: names.iter().cloned().collect(),
        }
    }

    /// Whether the frame of `name` in `file` is a collected test's entry.
    pub(crate) fn contains(&self, file: &str, name: &str) -> bool {
        file == self.entry_file && self.names.contains(name)
    }
}

/// Checked tables, body positions, arithmetic policy and diagnostic policy shared across frames.
#[derive(Clone)]
pub struct ProgramContext {
    pub body_indices: BodyIndex,
    /// Demand-selected constants shared by functions lowering the same closed type in this request.
    pub(crate) stored_shapes: Arc<Mutex<BTreeMap<IncanType, SharedShape>>>,
    /// Runtime facade declarations for the same checked scope as the body index.
    pub(crate) runtime: Arc<RuntimeDeclarations>,
    /// Signature slots computed while nominal method frames still retain their declaration binders.
    pub(crate) nominal_signatures: Arc<NominalSignatures>,
    /// The request's existing authenticated checker names for closed member frame admission.
    pub member_owners: Arc<BTreeMap<CanonicalSymbolId, String>>,
    /// This immutable copy keeps the specialized module's order, so the checked index selects the same facts.
    pub display_functions: Arc<Vec<DisplayFunction>>,
    /// Ordered storage declarations. A computed initializer's executable stays with its checked module.
    pub statics: Arc<Vec<StaticDeclaration>>,
    /// Module initialization authority from the same checked storage generation.
    pub(crate) initializers: Arc<ModuleInitializers>,
    pub comparison_functions: Arc<Vec<Vec<String>>>,
    /// Source enum positions whose native Plan layout retained a checked equality bridge.
    pub enum_equality_bridges: Arc<BTreeSet<i64>>,
    pub union_types: Arc<BTreeSet<IncanType>>,
    /// Layouts are immutable after specialization; frames retain shared owners rather than copying checked tables.
    pub nominals: Arc<Vec<NominalDeclaration>>,
    /// Positions borrow exactly the nominal inventory published beside them.
    pub constructors: Arc<ConstructorIndex>,
    pub enums: Arc<Vec<EnumDeclaration>>,
    pub value_enums: Arc<Vec<ValueEnumDeclaration>>,
    /// Callable binding metadata for storage and dispatch, in the checked module's order.
    pub(crate) decorated_bindings: Arc<Vec<DecoratorDeclaration>>,
    /// Lifted functions share their unit's ordinary integer policy along with its checked declaration tables.
    pub overflow_checks: bool,
    /// The diagnostic policy, observed once per context rather than for every frame.
    pub observe_work: bool,
    /// The rows of these tables a product nominal table has described, shared by the contexts that copy this one.
    pub described: Arc<DescribedNominals>,
    /// The layout witnesses the program's namespaces recorded, which describe their declarations without a digest.
    pub recorded: Arc<RecordedLayouts>,
    /// Authenticated positions and coverage reasons for the dependencies of this request.
    pub dependency_diagnostics: Arc<ExecutableDiagnosticFacts>,
    /// Whether the unit is selected for testing, independently of whether it currently contains any tests. The
    /// producer identity includes unit kind, so main's setup role stays stable when its first test is added.
    pub(crate) test_unit: bool,
    /// The test entries of a test unit, which install the panic hook as a program's entry does.
    pub collected_tests: Arc<CollectedTests>,
    /// What the frame being lowered with this context has taken from other declarations.
    pub(crate) declared: ContentLedger,
}

/// Share the storage roster across frames without copying any computed initializer statements.
pub(crate) fn static_storage_declarations(module: &BodyIrModule) -> Arc<Vec<StaticDeclaration>> {
    Arc::new(
        module
            .static_declarations
            .iter()
            .map(static_storage_declaration)
            .collect(),
    )
}

/// Keep primitive literal and linked storage inputs intact while lending only computed initializer headers.
fn static_storage_declaration(declaration: &StaticDeclaration) -> StaticDeclaration {
    match &declaration.initial {
        StaticInitializer::Computed(body) => StaticDeclaration {
            canonical: declaration.canonical.clone(),
            ty: declaration.ty.clone(),
            initial: StaticInitializer::Computed(Box::new(body.declaration_view())),
        },
        _ => declaration.clone(),
    }
}

impl ProgramContext {
    /// Record the tests a test unit's session collected from its entry file. Layout admission has already fixed the
    /// unit's kind, so an empty roster cannot change main's process setup role.
    pub fn collect_tests(&mut self, entry_file: &str, names: &[String]) {
        self.collected_tests = Arc::new(CollectedTests::new(entry_file, names));
    }
}

/// Module storage but no dispatch mappings for external-only synthetic frames.
pub fn synthetic_program_context(module: &BodyIrModule, constructors: Arc<ConstructorIndex>) -> ProgramContext {
    ProgramContext {
        body_indices: empty_body_index(),
        stored_shapes: Arc::default(),
        runtime: Arc::new(RuntimeDeclarations::new(module)),
        nominal_signatures: Arc::default(),
        member_owners: Arc::default(),
        display_functions: Arc::new(Vec::new()),
        statics: static_storage_declarations(module),
        initializers: Arc::new(ModuleInitializers::checked(&module.static_declarations)),
        comparison_functions: Arc::new(Vec::new()),
        enum_equality_bridges: Arc::default(),
        union_types: Arc::new(BTreeSet::new()),
        nominals: Arc::new(module.nominal_declarations.clone()),
        constructors,
        enums: Arc::new(module.enum_declarations.clone()),
        value_enums: Arc::new(module.value_enum_declarations.clone()),
        decorated_bindings: Arc::new(Vec::new()),
        overflow_checks: true,
        observe_work: std::env::var_os("INCAN_NATIVE_TIMING").is_some(),
        described: Arc::default(),
        recorded: Arc::default(),
        dependency_diagnostics: Arc::default(),
        test_unit: false,
        collected_tests: Arc::default(),
        declared: ContentLedger::default(),
    }
}

/// Publish each appended nominal-table generation before its closed frames borrow the new layouts.
///
/// Instance retention only appends to the module's table, so the shared table and its constructor index grow in
/// place by the new rows. A table an earlier context still shares is copied once, on its first write.
pub fn retain_nominal_tables(program: &mut ProgramContext, module: &BodyIrModule) -> Result<(), String> {
    let retained = program.nominals.len();
    let current = module.nominal_declarations.len();
    if retained == current {
        return Ok(());
    }
    if retained > current || program.constructors.count != retained {
        return Err("invalid Body IR nominal table generation".into());
    }
    Arc::make_mut(&mut program.nominals).extend(module.nominal_declarations[retained..].iter().cloned());
    extend_constructor_index(Arc::make_mut(&mut program.constructors), &module.nominal_declarations);
    Ok(())
}

/// Extend retained storage and layout generations after runtime resolution.
///
/// The caller has already indexed appended bodies and passes only the newly discovered union shapes.
pub fn extend_program_context(
    program: &mut ProgramContext,
    module: &BodyIrModule,
    constructors: Arc<ConstructorIndex>,
    new_unions: &[IncanType],
) -> Result<(), String> {
    if program.statics.len() > module.static_declarations.len()
        || program.nominals.len() > module.nominal_declarations.len()
        || program.enums.len() > module.enum_declarations.len()
        || program.value_enums.len() > module.value_enum_declarations.len()
        || program.decorated_bindings.len() > module.decorated_bindings.len()
    {
        return Err("invalid Body IR program context generation".into());
    }
    let statics = program.statics.len();
    let bindings = program.decorated_bindings.len();
    let added_bindings = module.decorated_bindings[bindings..]
        .iter()
        .map(|binding| DecoratorDeclaration::checked(binding, &program.recorded))
        .collect::<Result<Vec<_>, _>>()?;
    let added_statics = &module.static_declarations[statics..];
    if !added_statics.is_empty() {
        Arc::make_mut(&mut program.initializers).append(statics, added_statics);
        Arc::make_mut(&mut program.statics).extend(added_statics.iter().map(static_storage_declaration));
    }
    let nominals = program.nominals.len();
    Arc::make_mut(&mut program.nominals).extend(module.nominal_declarations[nominals..].iter().cloned());
    let enums = program.enums.len();
    Arc::make_mut(&mut program.enums).extend(module.enum_declarations[enums..].iter().cloned());
    let value_enums = program.value_enums.len();
    Arc::make_mut(&mut program.value_enums).extend(module.value_enum_declarations[value_enums..].iter().cloned());
    Arc::make_mut(&mut program.decorated_bindings).extend(added_bindings);
    for ty in new_unions {
        Arc::make_mut(&mut program.union_types).insert(ty.clone());
    }
    program.constructors = constructors;
    Ok(())
}
