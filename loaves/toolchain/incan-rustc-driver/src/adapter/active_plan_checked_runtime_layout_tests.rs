//! Native runtime layout declarations shared with the checked frame provider.

use incan_lowering::{
    CheckedDeclarationAttempt, NamespaceBodyDemand, OrdinaryDeclarationTables, OrdinaryFrameSignature,
    PreparedOrdinaryFrames, RecordedLayouts, RuntimeInputs, SourceInputs,
};
use incan_mir_plan_native::{Plan, PlanType, TupleElement, fold_native_product};
use incan_semantics_core::body_ir::{BodyIrModule, LoafCallable, RuntimeCallableBinding};

use super::{
    CheckedBodyProvider, CheckedNativeInputs, CheckedUnitSpool, NativeBodySource, check_fixture_for,
    eager_fixture_plan_for,
};
use crate::native_declarations::{CallableDeclarations, DeclarationIndexes, DeclarationInputs};

#[path = "active_plan_checked_collection_source.rs"]
mod collection_source;

use collection_source::COLLECTION_SOURCE;

/// Select runtime carrier layouts and a compiled facade's forwarding ABI before opening checked bodies.
#[test]
fn governed_zip_layouts_are_declared_before_checked_frame_demand() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "pub model Pairs[Left, Right]:\n    left: Left\n    right: Right\n\n",
        "pub def paired(value: Pairs[int, str]) -> Pairs[int, str]:\n    return value\n",
    );
    let mut module = check_fixture_for(source, Some("incan_native_runtime"))?;
    let result = module
        .bodies
        .iter()
        .find(|body| body.name == "paired")
        .and_then(|body| body.canonical.clone())
        .ok_or("missing checked zip result declaration")?;
    module.runtime_callable_bindings.push(RuntimeCallableBinding {
        path: "incan_native_runtime::zip_lists".into(),
        canonical: result,
    });
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("lease.incn");
    let inputs = SourceInputs {
        sources: vec![source.to_owned()],
        files: vec![file.to_str().ok_or("invalid zip fixture path")?.to_owned()],
        ..Default::default()
    };
    let (checked, tables) = PreparedOrdinaryFrames::prepare(std::slice::from_ref(&module), inputs, 0, "library")?;
    let [zip] = tables.zip_carriers.as_slice() else {
        return Err("the checked native declaration omitted the exact zip carrier".into());
    };
    assert_eq!(zip.left, TupleElement::Int);
    assert_eq!(zip.right, TupleElement::String);
    assert!(matches!(zip.target, PlanType::Model(..)));
    assert!(checked.owners().any(|name| name.contains("paired")));
    let placed = eager_fixture_plan_for(directory.path(), source, "library", &[], module)?;
    assert_eq!(tables.zip_carriers, placed.zip_carriers);
    compare_compiled_runtime_frame(directory.path())?;
    compare_checked_collection_access(directory.path())?;
    compare_checked_race_recipes(&directory.path().join("race"))?;
    compare_runtime_declaration_continuation(directory.path())
}

/// Compile and claim an actual reached race without requiring scalar publication of its coroutine.
fn compare_checked_race_recipes(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "async def first_ready() -> int:\n    return 1\n\n",
        "async def second_ready() -> int:\n    return 2\n\n",
        "pub async def race_answer(choose: bool) -> int:\n",
        "    if choose:\n",
        "        winner = race for value:\n",
        "            await first_ready() => len(f\"first {value}\")\n",
        "            await second_ready() => value\n",
        "        return winner\n",
        "    return 3\n",
    );
    std::fs::create_dir(directory)?;
    let module = check_fixture_for(source, Some("proof"))?;
    let eager = eager_fixture_plan_for(directory, source, "library", &[], module.clone())?;
    let (checked, tables, layouts) = retain_checked_frames(directory, source, module)?;
    verify_collection_recipe_claims(
        checked,
        tables,
        layouts,
        eager.span,
        &[
            RecipeOmission::Race,
            RecipeOmission::RaceArmFormat,
            RecipeOmission::RaceArmScalar,
        ],
    )
}

/// Verify that checked collection declarations match lowering after the executable moves into its lease.
fn compare_checked_collection_access(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let module = check_fixture_for(COLLECTION_SOURCE, Some("proof"))?;
    verify_collection_nominal_demands(&module)?;
    let placed = eager_fixture_plan_for(directory, COLLECTION_SOURCE, "library", &[], module.clone())?;
    let (checked, tables, layouts) = retain_checked_frames(directory, COLLECTION_SOURCE, module)?;
    verify_collection_runtime_calls(&placed, &checked, &tables)?;
    verify_projected_collection_reads(&placed, &tables)?;
    verify_static_observation_effects(&placed, &checked)?;
    verify_collection_callback_adapters(&placed, &checked)?;
    verify_collection_recipe_claims(
        checked,
        tables,
        layouts,
        placed.span,
        &[
            RecipeOmission::FormatText,
            RecipeOmission::PrintScalar,
            RecipeOmission::PrintText,
            RecipeOmission::AssertMessage,
            RecipeOmission::StringScalar,
            RecipeOmission::DebugScalar,
            RecipeOmission::DebugList,
            RecipeOmission::DeferredDefault,
            RecipeOmission::HashLength,
            RecipeOmission::HashInsert,
            RecipeOmission::VectorMembership,
            RecipeOmission::VectorIndex,
            RecipeOmission::SliceIndex,
            RecipeOmission::HashMembership,
            RecipeOmission::ClosureBinding,
            RecipeOmission::ClosureScalar,
            RecipeOmission::GuardedNone,
            RecipeOmission::ValueCall,
            RecipeOmission::RustCall,
            RecipeOmission::SourceCall,
            RecipeOmission::GenericSourceCall,
            RecipeOmission::SourceDefaultCall,
            RecipeOmission::GenericCallback,
        ],
    )
}

/// Project the exact callback slot after publication has erased its authored binding identity.
#[test]
fn published_callable_parameters_keep_their_recipe_after_body_admission() -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeSet;

    use incan_semantics_core::executable_representation::{SurfaceReader, build_surface};
    use internal_models_native::namespace_operation_sites::{OperationFactKind, OperationInput};

    let source = concat!(
        "pub def verify_existing[Layout](label: str, layout: Borrowed[Layout], ",
        "verify: Callable[(str, Borrowed[Layout]) -> Result[None, str]]) -> Result[None, str]:\n",
        "    verify(label, layout)?\n",
        "    return Ok(None)\n",
    );
    let mut module = check_fixture_for(source, Some("proof"))?;
    let checked = module.bodies.first().ok_or("callback fixture has no declaration")?;
    let owner = checked.canonical.clone().ok_or("callback fixture has no identity")?;
    let public = BTreeSet::from([owner.clone()]);
    let surface = build_surface(
        std::slice::from_ref(&module),
        "proof",
        "0.1.0",
        &public,
        &BTreeSet::new(),
    )?;
    let published = SurfaceReader::open(&surface)?.declaration(&owner)?;
    let callback = published.params.get(2).ok_or("published callback slot is missing")?;
    assert!(published.locals[callback.local.index()].identity.is_none());
    let slot = callback.local.index();
    module.bodies = vec![published];
    let frames = incan_lowering::namespace_nominal_frames(&module);
    let frame = frames
        .iter()
        .find(|frame| frame.canonical == owner)
        .ok_or("published callback has no checked frame")?;
    let sites = frame
        .demands
        .operation_sites
        .as_ref()
        .ok_or("published frame has no operation directory")?;
    let call = sites
        .operations
        .iter()
        .filter(|operation| operation.address.input == OperationInput::Callee)
        .find_map(|operation| {
            operation
                .facts
                .iter()
                .find(|fact| fact.kind == OperationFactKind::NativeCall)
        })
        .and_then(|fact| frame.demands.native_calls.get(fact.position))
        .ok_or("published callback call lost its checked Callee recipe")?;
    assert_eq!(call.receiver, Some(slot));
    assert_eq!(
        call.operands
            .iter()
            .map(|operand| operand.parameter)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    Ok(())
}

/// Prepare the checked declaration and spool authorities through the same fixture entry point for both placements.
fn retain_checked_frames(
    directory: &std::path::Path,
    source: &str,
    mut module: BodyIrModule,
) -> Result<
    (
        PreparedOrdinaryFrames,
        OrdinaryDeclarationTables,
        std::sync::Arc<RecordedLayouts>,
    ),
    Box<dyn std::error::Error>,
> {
    use std::sync::Arc;
    let file = directory.join("lease.incn");
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("missing checked collection caller's spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let layouts = Arc::new(layouts);
    let inputs = SourceInputs {
        sources: vec![source.into()],
        files: vec![file.to_str().ok_or("invalid collection fixture path")?.to_owned()],
        recorded_layouts: Arc::clone(&layouts),
        ..Default::default()
    };
    let (checked, tables) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    Ok((checked, tables, layouts))
}

/// A required missing-row check for the reached code in this fixture.
enum RecipeOmission {
    Race,
    RaceArmFormat,
    RaceArmScalar,
    FormatText,
    PrintScalar,
    PrintText,
    AssertMessage,
    StringScalar,
    DebugScalar,
    DebugList,
    DeferredDefault,
    HashLength,
    HashInsert,
    VectorMembership,
    VectorIndex,
    SliceIndex,
    HashMembership,
    ClosureBinding,
    ClosureScalar,
    GuardedNone,
    ValueCall,
    RustCall,
    SourceCall,
    GenericSourceCall,
    SourceDefaultCall,
    GenericCallback,
}

impl RecipeOmission {
    /// Name the exact fixture owner of the mutation.
    fn owner_suffix(&self) -> &'static str {
        match self {
            Self::Race => "race_answer",
            Self::RaceArmFormat | Self::RaceArmScalar => "_r0",
            Self::FormatText => "format_diagnostic_fields",
            Self::PrintScalar => "print_selected_scalar",
            Self::PrintText => "print_selected_text",
            Self::AssertMessage => "require_condition",
            Self::StringScalar => "stringify_selected_scalar",
            Self::DebugScalar => "debug_selected_scalar",
            Self::DebugList => "debug_selected_list",
            Self::DeferredDefault => "format_with_deferred_default",
            Self::HashLength => "hash_length",
            Self::HashInsert => "hash_update",
            Self::VectorMembership => "local_vector_membership",
            Self::VectorIndex => "copied_vector_index",
            Self::SliceIndex => "borrowed_slice_index",
            Self::HashMembership => "local_hash_membership",
            Self::ClosureBinding => "formatted_evaluator",
            Self::ClosureScalar => "",
            Self::GuardedNone => "guarded_none_check",
            Self::ValueCall => "invoke_bound_callable",
            Self::RustCall => "call_declared_rust",
            Self::SourceCall => "sum_nested",
            Self::GenericSourceCall => "call_declared_generic",
            Self::SourceDefaultCall => "format_with_omitted_input",
            Self::GenericCallback => "invoke_layout_check",
        }
    }

    /// Identify the operation that has to exist before the test can remove it.
    fn selects(&self, route: &incan_mir_plan_native::operation_recipe::OperationRoute) -> bool {
        use incan_mir_plan_native::operation_recipe::{
            CallOperation, ComparisonInstruction, FormatOperation, GuardedComparisonBody, HashAction, OperationRoute,
        };
        if matches!(self, Self::GuardedNone) {
            return matches!(route, OperationRoute::Compare(comparison)
                if matches!(&comparison.instruction, ComparisonInstruction::Guarded(guarded)
                    if matches!(guarded.body, GuardedComparisonBody::NoneTag)));
        }
        if matches!(self, Self::HashInsert) {
            return matches!(route, OperationRoute::Collection(collection) if collection.hash_action == Some(HashAction::Insert));
        }
        matches!(
            (self, route),
            (Self::Race, OperationRoute::Race(_))
                | (Self::RaceArmScalar, OperationRoute::Format(FormatOperation::Native(_)))
                | (
                    Self::PrintScalar
                        | Self::PrintText
                        | Self::AssertMessage
                        | Self::StringScalar
                        | Self::DebugScalar
                        | Self::DebugList,
                    OperationRoute::Format(FormatOperation::Native(_))
                )
                | (Self::HashLength, OperationRoute::Collection(_))
                | (Self::VectorIndex | Self::SliceIndex, OperationRoute::Collection(_))
                | (
                    Self::VectorMembership | Self::HashMembership,
                    OperationRoute::Membership(_)
                )
                | (Self::ValueCall, OperationRoute::Call(CallOperation::Dynamic { .. }))
                | (
                    Self::GenericCallback,
                    OperationRoute::Call(CallOperation::Dynamic { .. })
                )
                | (
                    Self::RustCall | Self::SourceCall | Self::GenericSourceCall | Self::SourceDefaultCall,
                    OperationRoute::Call(CallOperation::Declared(_))
                )
                | (Self::ClosureBinding, OperationRoute::Closure(_))
                | (Self::ClosureScalar, OperationRoute::Format(FormatOperation::Native(_)))
                | (
                    Self::FormatText | Self::DeferredDefault | Self::RaceArmFormat,
                    OperationRoute::Format(FormatOperation::Text)
                )
        )
    }

    /// Resolve the fixture's lifted owner by its published helper identity.
    fn matches_owner(&self, name: &str) -> bool {
        match self {
            Self::ClosureScalar => name.starts_with("__incan_closure_") && name.contains("formatted_evaluator_s"),
            Self::GenericCallback => name.contains("invoke_layout_check_named_"),
            _ => name.ends_with(self.owner_suffix()),
        }
    }
}

/// Demand every fixture frame from both placements against the roster built before any executable opened.
fn verify_collection_recipe_claims(
    frames: PreparedOrdinaryFrames,
    tables: OrdinaryDeclarationTables,
    layouts: std::sync::Arc<RecordedLayouts>,
    span: incan_mir_plan_native::SourceSpan,
    omissions: &[RecipeOmission],
) -> Result<(), Box<dyn std::error::Error>> {
    let source_enums = tables.source_enums;
    let mut recipe_bytes = Vec::new();
    let external_positions = DeclarationIndexes::for_names(std::iter::empty(), &tables.externals);
    frames.write_native_receipt(&mut recipe_bytes, &tables.externals, |path| {
        external_positions.externals(path)
    })?;
    let extent = incan_lowering::NativeRecipeExtent::read(recipe_bytes.as_slice())?;
    let transferred =
        PreparedOrdinaryFrames::read_native_receipt(extent, std::sync::Arc::clone(&layouts), None, &tables.externals)?;
    let transferred = CheckedBodyProvider::new(transferred, source_enums);
    let native = CheckedNativeInputs::prepare(frames, tables, span)?
        .ok_or("checked collection library has no native declarations")?;
    let indexes = DeclarationIndexes::for_names(
        native.callables.iter().map(|header| header.name.as_str()),
        &native.declarations.externals,
    );
    let inputs = DeclarationInputs::from_parts(
        &native.declarations,
        CallableDeclarations::Headers(&native.callables),
        &indexes,
    );
    for omission in omissions {
        let owner = native
            .callables
            .iter()
            .position(|header| omission.matches_owner(&header.name))
            .ok_or("fixture has no callable for its required recipe mutation")?;
        let (bytes, address) = without_recipe(&recipe_bytes, &native.declarations.externals, owner, |route| {
            omission.selects(route)
        })?
        .ok_or_else(|| format!("{} has no required fixture recipe", native.callables[owner].name))?;
        let extent = incan_lowering::NativeRecipeExtent::read(bytes.as_slice())?;
        let frames = PreparedOrdinaryFrames::read_native_receipt(
            extent,
            std::sync::Arc::clone(&layouts),
            None,
            &native.declarations.externals,
        )?;
        let refused = CheckedBodyProvider::new(frames, source_enums);
        let name = &native.callables[owner].name;
        let Err(error) = refused.claim(owner, &inputs) else {
            return Err(format!("{name} emitted without its recipe at {address}").into());
        };
        assert!(error.to_string().contains(&address), "{name} at {address}: {error}");
    }
    for (position, header) in native.callables.iter().enumerate() {
        let resident = native.bodies.claim(position, &inputs)?;
        let transferred = transferred.claim(position, &inputs)?;
        assert!(**resident == **transferred, "native body differs for {}", header.name);
    }
    Ok(())
}

/// Reissue a valid envelope without the selected operation, retaining the original effect inventory.
fn without_recipe(
    encoded: &[u8],
    externals: &[incan_mir_plan_native::ExternalFunction],
    owner: usize,
    select: impl Fn(&incan_mir_plan_native::operation_recipe::OperationRoute) -> bool,
) -> Result<Option<(Vec<u8>, String)>, String> {
    use incan_mir_plan_native::nominal::preserving_remap;
    use incan_mir_plan_native::operation_recipe::{
        BorrowedOperationFrame, decode_operation_recipe_root, encode_operation_recipe_root,
    };
    let (header, mut roots) = encoded.split_at_checked(8).ok_or("short recipe section header")?;
    let mut changed = header.to_vec();
    loop {
        let (size, remaining) = roots.split_at_checked(4).ok_or("short recipe root size")?;
        let length = usize::try_from(u32::from_be_bytes(size.try_into().map_err(|_| "invalid root size")?))
            .map_err(|_| "root length exceeds host address")?;
        if length == 0 {
            return Ok(None);
        }
        let (root, rest) = remaining.split_at_checked(length).ok_or("short recipe root")?;
        let mut frames = decode_operation_recipe_root(root.to_vec(), &mut preserving_remap(), externals)?;
        for frame in frames.iter_mut().filter(|frame| frame.selector.pending == owner) {
            let Some(position) = frame.table.operations.iter().position(|op| select(&op.route)) else {
                continue;
            };
            let operation = frame.table.operations.remove(position);
            let mut parent = Some(operation.address.site);
            let mut path = Vec::new();
            while let Some(site) = parent {
                let site = &frame.table.sites[site.0];
                path.push(site.component);
                parent = site.parent;
            }
            path.reverse();
            let input = operation.address.input;
            let views: Vec<_> = frames
                .iter()
                .map(|frame| BorrowedOperationFrame {
                    selector: frame.selector,
                    table: &frame.table,
                })
                .collect();
            let bytes = encode_operation_recipe_root(&views, &mut preserving_remap(), externals)?;
            let length = u32::try_from(bytes.len()).map_err(|_| "test recipe root size exceeds transport limit")?;
            changed.extend(length.to_be_bytes());
            changed.extend(&bytes);
            changed.extend(rest);
            return Ok(Some((changed, format!("at {path:?} input {input:?}"))));
        }
        changed.extend(size);
        changed.extend(root);
        roots = rest;
    }
}

/// Verify the producer and consumer agree on the authored nominal demand records.
fn verify_collection_nominal_demands(module: &BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let projected = incan_lowering::namespace_nominal_frames(module);
    let callback = projected
        .iter()
        .find(|frame| frame.canonical.declaration_name == "invoke_layout_check")
        .ok_or("missing generic callable template's declaration projection")?;
    assert!(
        callback.demands.operation_sites.as_ref().is_some_and(|sites| {
            sites.operations.iter().any(|operation| {
                operation.address.input == internal_models_native::namespace_operation_sites::OperationInput::Callee
            })
        }),
        "generic callback lost the checked call position before specialization"
    );
    let value_caller = module
        .bodies
        .iter()
        .find(|frame| frame.name == "invoke_bound_callable")
        .ok_or("missing checked value call fixture")?;
    let value_facts = projected
        .iter()
        .find(|frame| frame.owner == value_caller.direct_call_id.path())
        .ok_or("missing checked value call demands")?;
    assert!(
        value_facts
            .demands
            .operation_sites
            .as_ref()
            .is_some_and(|sites| sites.operations.iter().any(
                |op| op.address.input == internal_models_native::namespace_operation_sites::OperationInput::Callee
            )),
        "value call fixture did not publish its call position: {:?}\n{}",
        value_caller.callable_representation,
        value_caller.render_snapshot()
    );
    let defaulted = projected
        .iter()
        .find(|frame| frame.canonical.declaration_name == "forward_defaulted_pointer")
        .ok_or("missing checked defaulted callback owner")?;
    let [argument] = defaulted.demands.callable_arguments.as_slice() else {
        return Err("defaulted call must retain exactly its written callable input".into());
    };
    assert_eq!(argument.slot, 0);
    assert_eq!(argument.target.declaration_name, "apply_defaulted");
    let demands = incan_lowering::namespace_nominal_frames(module);
    let checkpoint_view = module
        .bodies
        .iter()
        .find(|body| body.name == "checkpoint_view")
        .ok_or("missing borrowed text checkpoint fixture")?;
    let checkpoint_demand = demands
        .iter()
        .find(|frame| frame.owner == checkpoint_view.direct_call_id.path())
        .ok_or("missing borrowed text checkpoint demands")?;
    assert!(
        checkpoint_demand
            .demands
            .runtime_calls
            .iter()
            .any(|call| { call.path == "incan_native_runtime::slice_text_cached" && call.local.is_some() }),
        "checked frame omitted the borrowed text slice's cache: {}",
        checkpoint_view.render_snapshot()
    );
    let length = demands
        .iter()
        .find(|frame| frame.canonical.declaration_name == "literal_text_length")
        .ok_or("missing literal text length demands")?;
    assert!(
        length
            .demands
            .runtime_calls
            .iter()
            .any(|call| call.path == "incan_native_runtime::length_text")
    );
    let join = demands
        .iter()
        .find(|frame| frame.canonical.declaration_name == "join_tail")
        .ok_or("missing sliced text join demands")?;
    assert!(
        join.demands
            .runtime_calls
            .iter()
            .any(|call| call.path == "incan_native_runtime::join_text")
    );
    use incan_frontend::typechecker::executable_frames::nominal_planning::{
        decode_nominal_frames, encode_nominal_frames,
    };
    for demand in &demands {
        let bytes = encode_nominal_frames(std::slice::from_ref(demand))
            .map_err(|why| format!("encode nominal frame {}: {why}\n{:?}", demand.owner, demand.demands))?;
        let decoded =
            decode_nominal_frames(&bytes).map_err(|why| format!("decode nominal frame {}: {why}", demand.owner))?;
        assert_eq!(decoded.as_slice(), std::slice::from_ref(demand));
    }
    use incan_semantics_core::body_ir::FormatStyle;
    use internal_models_native::namespace_nominal_records::{CheckedComparison, StaticCollectionOperation};
    for (name, operation) in [
        (
            "guarded_text_matches",
            StaticCollectionOperation::Format(FormatStyle::Display),
        ),
        (
            "guarded_text_differs",
            StaticCollectionOperation::TextComparison(CheckedComparison::Unequal),
        ),
    ] {
        let source = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing guarded comparison fixture")?;
        let facts = demands
            .iter()
            .find(|frame| frame.owner == source.direct_call_id.path())
            .ok_or("missing guarded comparison demands")?;
        assert!(
            facts
                .demands
                .static_collections
                .iter()
                .any(|read| read.operation == operation),
            "checked frame did not retain {operation:?}: {}",
            source.render_snapshot()
        );
    }
    let encoded = encode_nominal_frames(&demands).map_err(|why| format!("encode nominal frames: {why}"))?;
    assert_eq!(
        decode_nominal_frames(&encoded).map_err(|why| format!("decode nominal frames: {why}"))?,
        demands
    );
    compare_isolated_declaration_facts(demands)?;

    Ok(())
}

/// Compare runtime declarations, including the exact closed generic methods.
fn verify_collection_runtime_calls(
    placed: &Plan,
    checked: &PreparedOrdinaryFrames,
    tables: &OrdinaryDeclarationTables,
) -> Result<(), Box<dyn std::error::Error>> {
    let default_dictionary = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "incan_native_runtime::empty_dict"
                && external.type_arguments == [PlanType::String, PlanType::Bool]
        })
        .ok_or("positioned fixture did not construct the default dictionary")?;
    assert!(tables.externals.contains(default_dictionary));
    let generic_line = COLLECTION_SOURCE
        .lines()
        .position(|line| line.contains("pub def read[T]"))
        .ok_or("fixture has no generic method")?;
    let generic_line = i64::try_from(generic_line)? + 1;
    let generic_method = placed
        .functions
        .iter()
        .find(|function| function.span.line == generic_line && function.return_type == PlanType::U16)
        .ok_or("positioned fixture did not close the generic method")?;
    assert!(checked.owners().any(|owner| owner == generic_method.name));
    let callable_line = COLLECTION_SOURCE
        .lines()
        .position(|line| line.contains("pub def keep[Callback]"))
        .ok_or("fixture has no generic callable input method")?;
    let callable_line = i64::try_from(callable_line)? + 1;
    let callable_method = placed
        .functions
        .iter()
        .find(|function| function.span.line == callable_line && matches!(function.return_type, PlanType::Closure(_)))
        .ok_or("positioned fixture did not close the owned callable method")?;
    assert!(checked.owners().any(|owner| owner == callable_method.name));
    for path in [
        "[]::len",
        "[]::to_vec",
        "incan_native_runtime::get_list",
        "incan_native_runtime::append_list",
        "incan_native_runtime::slice_list_view",
        "incan_native_runtime::concat_list",
        "incan_std_primitives::collections::list_get",
        "incan_native_runtime::empty_dict",
        "incan_native_runtime::clone_text",
        "incan_native_runtime::insert_dict",
        "incan_native_runtime::split_text",
        "incan_native_runtime::split_default_text",
        "incan_native_runtime::text_items",
        "core::clone::Clone::clone",
        "incan_native_runtime::unequal_model",
        "incan_native_runtime::unequal_dict",
        "incan_native_runtime::unequal_list",
        "incan_std_primitives::num::saturating_resize",
        "incan_std_primitives::num::try_resize",
        "incan_native_runtime::minimum_int",
        "incan_native_runtime::maximum_int",
        "incan_native_runtime::repeat_list",
        "incan_native_runtime::register_callable_name",
        "incan_native_runtime::sorted_list",
        "incan_native_runtime::sum_int",
        "incan_native_runtime::frozen_list_text_items",
        "incan_native_runtime::index_text_cached",
        "incan_native_runtime::slice_text_cached",
        "incan_native_runtime::length_text_cached",
        "incan_native_runtime::split_whitespace_text",
        "incan_native_runtime::slice_text",
        "incan_std_primitives::strings::str_index",
        "incan_std_primitives::collections::dict_get_with_key_text",
        "incan_native_runtime::borrow_mut_dict_with_key_text",
        "incan_native_runtime::borrow_list_mut",
        "incan_native_runtime::validate_encoder_label",
        "incan_stdlib_primitives::encode_utf8",
        "incan_stdlib_primitives::encode_frozen_utf8",
        "incan_native_runtime::decode_replacement_policy",
        "incan_native_runtime::invalid_decoder_options",
        "incan_stdlib_primitives::copy_frozen_bytes",
        "incan_stdlib_primitives::decode_utf8",
        "incan_native_runtime::invalid_utf8_error",
        "incan_native_runtime::format_validation_error",
        "incan_native_runtime::checked_newtype_field_result",
        "incan_native_runtime::parse_int",
        "incan_native_runtime::parse_float",
        "incan_native_runtime::absolute_int",
        "incan_native_runtime::truth_int",
        "incan_native_runtime::truth_float",
        "incan_native_runtime::truth_bool",
        "incan_native_runtime::truth_text",
        "incan_std_primitives::num::py_floor_div_i64",
        "incan_std_primitives::num::py_mod_i64",
        "incan_native_runtime::py_mod_u16",
        "f64::powf",
        "incan_native_runtime::extend_list",
        "incan_native_runtime::extend_list_set",
        "incan_native_runtime::extend_dict",
        "incan_native_runtime::enumerate_text",
        "incan_native_runtime::enumerate_bytes",
        "incan_native_runtime::enumerate_list",
    ] {
        let expected = placed
            .externals
            .iter()
            .find(|external| external.path == path)
            .ok_or_else(|| format!("fixture did not lower {path}"))?;
        assert!(
            tables.externals.contains(expected),
            "missing checked declaration {expected:?}; selected declarations for the same path: {:?}",
            tables
                .externals
                .iter()
                .filter(|external| external.path == path)
                .collect::<Vec<_>>(),
        );
    }
    Ok(())
}

/// Check external declarations at the authored indexed read, copy, and carrier sites.
fn verify_projected_collection_reads(
    placed: &Plan,
    tables: &OrdinaryDeclarationTables,
) -> Result<(), Box<dyn std::error::Error>> {
    let indexed_method_read = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "incan_std_primitives::collections::dict_get_with_key_text"
                && external.type_arguments.first() == Some(&incan_mir_plan_native::PlanType::Int)
        })
        .ok_or("fixture did not lower the integer-key method argument")?;
    assert!(tables.externals.contains(indexed_method_read));
    for source in ["IndexedEntry(label=items[code].name)", "label = items[code].label"] {
        let line = COLLECTION_SOURCE
            .lines()
            .position(|line| line.contains(source))
            .ok_or("missing checked indexed field fixture")?;
        let line = i64::try_from(line)? + 1;
        let declaration = placed
            .externals
            .iter()
            .find(|external| {
                external.path == "incan_std_primitives::collections::dict_get_with_key_text"
                    && external.span.line == line
            })
            .ok_or_else(|| format!("{source} did not borrow its dictionary element"))?;
        assert!(tables.externals.contains(declaration));
    }
    let projected_collection_clone = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "core::clone::Clone::clone"
                && matches!(
                    external.type_arguments.as_slice(),
                    [incan_mir_plan_native::PlanType::Dict(..)]
                )
        })
        .ok_or("fixture did not clone a projected dictionary")?;
    assert!(tables.externals.contains(projected_collection_clone));
    let indexed_clone_line = COLLECTION_SOURCE
        .lines()
        .position(|line| line.contains("owners[index].entries.clone()"))
        .ok_or("missing selected indexed Clone fixture")?;
    let indexed_clone_line = i64::try_from(indexed_clone_line)? + 1;
    for path in [
        "incan_std_primitives::collections::list_get",
        "incan_native_runtime::clone_dict",
    ] {
        let expected = placed
            .externals
            .iter()
            .find(|external| external.path == path && external.span.line == indexed_clone_line)
            .ok_or_else(|| format!("fixture did not materialize {path} at its indexed Clone"))?;
        assert!(tables.externals.contains(expected));
    }
    let active_payload = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "incan_native_runtime::clone_dict"
                && external.type_arguments
                    == [
                        incan_mir_plan_native::PlanType::Int,
                        incan_mir_plan_native::PlanType::String,
                    ]
        })
        .ok_or("fixture did not copy the matched Result dictionary")?;
    assert!(tables.externals.contains(active_payload));
    for (source, element) in [
        ("return Ok(flags)", incan_mir_plan_native::PlanType::Bool),
        ("return Some(texts)", incan_mir_plan_native::PlanType::String),
        ("return Err(weights)", incan_mir_plan_native::PlanType::Float),
    ] {
        let line = COLLECTION_SOURCE
            .lines()
            .position(|line| line.contains(source))
            .ok_or("missing carrier fixture")?;
        let line = i64::try_from(line)? + 1;
        let declaration = placed
            .externals
            .iter()
            .find(|external| {
                external.path == "[]::to_vec"
                    && external.type_arguments == [element.clone()]
                    && external.span.line == line
            })
            .ok_or_else(|| format!("{source} did not materialize the lent slice"))?;
        assert!(tables.externals.contains(declaration));
    }
    Ok(())
}

/// Check the exact native effects and declarations of the selected static observations.
fn verify_static_observation_effects(
    placed: &Plan,
    checked: &PreparedOrdinaryFrames,
) -> Result<(), Box<dyn std::error::Error>> {
    let signatures = (0..checked.owners().len())
        .map(|position| checked.signature(position))
        .collect::<Result<Vec<_>, _>>()?;
    for observer in placed
        .functions
        .iter()
        .filter(|function| function.name.contains("__incan_static_observation"))
    {
        assert!(
            signatures.iter().any(|signature| signature.name == observer.name),
            "missing checked observer {}",
            observer.name
        );
    }
    let writers = placed
        .functions
        .iter()
        .filter(|function| function.name.contains("__incan_static_write"))
        .collect::<Vec<_>>();
    assert_eq!(
        writers.len(),
        2,
        "fixture did not lower both guarded field replacements"
    );
    for writer in writers {
        assert!(signatures.iter().any(|signature| signature.name == writer.name));
    }
    let field_display = incan_mir_plan_native::CalleeKind::FormatValue(
        incan_mir_plan_native::PlanType::ListRef(incan_mir_plan_native::ListLeaf::Str, 1),
        true,
    );
    assert!(
        placed
            .functions
            .iter()
            .flat_map(|function| function.native_uses())
            .any(|used| {
                matches!(used, incan_mir_plan_native::NativeBodyUse::Call(callee) if callee.kind == field_display)
            })
    );
    assert!(signatures.iter().any(|signature| {
        signature
            .native_effects
            .iter()
            .any(|declared| declared.kind == field_display)
    }));
    let value_display = incan_mir_plan_native::CalleeKind::FormatValue(
        incan_mir_plan_native::PlanType::List(incan_mir_plan_native::ListLeaf::Int, 1),
        true,
    );
    assert!(
        placed
            .functions
            .iter()
            .flat_map(|function| function.native_uses())
            .any(|used| {
                matches!(used, incan_mir_plan_native::NativeBodyUse::Call(callee) if callee.kind == value_display)
            })
    );
    assert!(signatures.iter().any(|signature| {
        signature
            .native_effects
            .iter()
            .any(|declared| declared.kind == value_display)
    }));
    let snapshot_line = COLLECTION_SOURCE
        .lines()
        .position(|line| line.contains("return selected_settings(SETTINGS)"))
        .ok_or("missing selected static snapshot fixture")?;
    let snapshot_line = i64::try_from(snapshot_line)? + 1;
    let snapshot = placed
        .functions
        .iter()
        .flat_map(|function| function.native_uses())
        .find_map(|effect| match effect {
            incan_mir_plan_native::NativeBodyUse::Call(callee)
                if matches!(callee.kind, incan_mir_plan_native::CalleeKind::StaticLoad(_))
                    && callee.span.line == snapshot_line =>
            {
                Some(&callee.kind)
            }
            _ => None,
        })
        .ok_or("fixture did not select a whole static snapshot")?;
    assert!(signatures.iter().any(|signature| {
        signature
            .native_effects
            .iter()
            .any(|declared| &declared.kind == snapshot && declared.span.line == snapshot_line)
    }));
    verify_collection_copy_effects(placed, &signatures)?;
    verify_static_guard_signatures(placed, checked, &signatures)
}

/// Check each selected guard and the exact signature of projected field forwarders.
fn verify_static_guard_signatures(
    placed: &Plan,
    checked: &PreparedOrdinaryFrames,
    signatures: &[OrdinaryFrameSignature<'_>],
) -> Result<(), Box<dyn std::error::Error>> {
    let guards: Vec<_> = placed
        .functions
        .iter()
        .flat_map(|function| function.native_uses())
        .filter_map(|effect| match effect {
            incan_mir_plan_native::NativeBodyUse::Call(callee)
                if matches!(callee.kind, incan_mir_plan_native::CalleeKind::StaticMethod(..)) =>
            {
                Some(&callee.kind)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        guards.len(),
        13,
        "fixture did not lower its direct, projected, exclusive, collection, and observation static guards"
    );
    for guard in guards {
        assert!(
            signatures
                .iter()
                .any(|signature| signature.native_effects.iter().any(|effect| &effect.kind == guard)),
            "checked declaration omitted a computed static guard"
        );
        if let incan_mir_plan_native::CalleeKind::StaticMethod(_, method) = guard {
            assert!(
                checked.owners().any(|owner| owner == method),
                "guard's exact source method was not declared"
            );
            if method.contains("__incan_static_projection") {
                let expected = placed
                    .functions
                    .iter()
                    .find(|function| function.name == *method)
                    .ok_or("positioned lowering omitted the guarded field forwarder")?;
                let signature = signatures
                    .iter()
                    .find(|signature| signature.name == method)
                    .ok_or("checked declaration omitted the guarded field forwarder")?;
                assert_eq!(signature.parameters, &expected.parameters);
                assert_eq!(signature.return_type, &expected.return_type);
            }
        }
    }
    Ok(())
}

/// Check the pending evaluator and adapter declarations of the scoped callbacks.
fn verify_collection_callback_adapters(
    placed: &Plan,
    checked: &PreparedOrdinaryFrames,
) -> Result<(), Box<dyn std::error::Error>> {
    let helpers = placed
        .functions
        .iter()
        .filter(|function| function.name.starts_with("__incan_closure_"))
        .collect::<Vec<_>>();
    assert_eq!(
        helpers.len(),
        15,
        "expected seven checked evaluator and constructor pairs and one capture-free evaluator"
    );
    for helper in helpers {
        assert!(
            checked.owners().any(|owner| owner == helper.name),
            "checked declaration omitted a callback helper"
        );
    }
    let mut scoped_adapters = 0;
    for helper in &placed.functions {
        if (helper.name.starts_with("__incan_pointer_closure_")
            || helper.name.starts_with("__incan_borrowed_callable_"))
            && helper.name.contains("_then_s")
        {
            assert!(checked.owners().any(|owner| owner == helper.name));
            scoped_adapters += 1;
        }
    }
    assert!(
        scoped_adapters >= 3,
        "missing projected pointer or scoped callback adapters"
    );
    Ok(())
}

/// Check that each copy in the positioned fixture has a corresponding source declaration.
fn verify_collection_copy_effects(
    placed: &Plan,
    signatures: &[OrdinaryFrameSignature<'_>],
) -> Result<(), Box<dyn std::error::Error>> {
    for call in [
        "return wrapped.map((packet) => packet.value)",
        "own_generic(value)",
        "choose_snapshot(value)",
        "for owned_snapshot in items",
        "match (traced, enabled)",
        "selected, tag = items[index]",
    ] {
        let line = COLLECTION_SOURCE
            .lines()
            .position(|line| line.contains(call))
            .ok_or_else(|| format!("fixture has no call site for {call}"))?;
        let call_line = i64::try_from(line)? + 1;
        let copied = placed
            .functions
            .iter()
            .flat_map(|function| function.native_uses())
            .find_map(|effect| match effect {
                incan_mir_plan_native::NativeBodyUse::Call(callee)
                    if matches!(callee.kind, incan_mir_plan_native::CalleeKind::CloneModel(..))
                        && callee.span.line == call_line =>
                {
                    Some(&callee.kind)
                }
                _ => None,
            })
            .ok_or_else(|| format!("{call} did not copy the live Snapshot argument"))?;
        assert!(
            signatures.iter().any(|signature| signature
                .native_effects
                .iter()
                .any(|effect| &effect.kind == copied && effect.span.line == call_line)),
            "checked source boundary omitted the copy at {call}"
        );
    }
    Ok(())
}

/// A newly resolved native facade extends the preserved declaration authority before its checked body opens.
fn compare_runtime_declaration_continuation(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    const SOURCE: &str = "pub def report(value: int) -> None:\n    print(value)\n";
    const FORMAT: &str = "incan_native_runtime::format_int";
    const FACADE: &str = "incan_native_runtime::println_text";
    let mut module = check_fixture_for(SOURCE, Some("proof"))?;
    module
        .runtime_binding_scopes
        .push(("incan_native_runtime".into(), vec![FORMAT.into()]));
    let file = directory.join("lease.incn");
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("missing continued runtime caller's checked spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let inputs = SourceInputs {
        sources: vec![SOURCE.into()],
        files: vec![file.to_str().ok_or("invalid continued runtime source path")?.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let before = PreparedOrdinaryFrames::start(std::slice::from_ref(&module), inputs.clone(), 0, "library")?;
    let CheckedDeclarationAttempt::NeedsRuntime(continuation, requests) = before else {
        return Err("checked declaration attempt failed to suspend on its unresolved facade".into());
    };
    assert_eq!(
        requests.iter().map(|request| request.path.as_str()).collect::<Vec<_>>(),
        [FACADE]
    );
    module.runtime_binding_scopes[0].1.push(FACADE.into());
    let modules = [module];
    let resumed = continuation.resume(&RuntimeInputs {
        modules: &modules,
        sources: &inputs.sources,
        files: &inputs.files,
        selected: Some(&[0]),
        entry: 0,
        kind: "library",
        package_versions: &inputs.package_versions,
        dependency_diagnostics: &inputs.dependency_diagnostics,
    })?;
    let CheckedDeclarationAttempt::Ready(resumed) = resumed else {
        return Err("checked declaration attempt repeated the resolved facade request".into());
    };
    let (fresh, fresh_tables) = PreparedOrdinaryFrames::prepare(&modules, inputs, 0, "library")?;
    assert!(resumed.0.owners().eq(fresh.owners()));
    assert_eq!(resumed.0.body_input(0)?, fresh.body_input(0)?);
    assert_eq!(resumed.1.externals, fresh_tables.externals);
    Ok(())
}

/// Match a borrowed runtime adapter and the checked caller it rewrites against the ordinary placed products.
fn compare_compiled_runtime_frame(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    const SOURCE: &str = "pub def report(value: int) -> None:\n    print(value)\n";
    const FACADE: &str = "incan_native_runtime::println_text";
    let runtime_source = "pub def forward(value: Borrowed[str]) -> None:\n    pass\n";
    let producer = check_fixture_for(runtime_source, Some("incan_native_runtime"))?;
    let frame = producer.bodies.into_iter().find(|frame| frame.name == "forward");
    let linked = frame
        .and_then(|frame| LoafCallable::from_owned_frame(Box::new(frame)))
        .ok_or("missing compiled runtime frame declaration")?;
    let target = linked.item.clone();
    let mut module = check_fixture_for(SOURCE, Some("proof"))?;
    module.runtime_callable_bindings.push(RuntimeCallableBinding {
        path: FACADE.into(),
        canonical: linked.canonical.clone(),
    });
    module.loaf_callables.push(linked);
    let placed = eager_fixture_plan_for(directory, SOURCE, "library", &[], module.clone())?;
    let file = directory.join("lease.incn");
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("missing runtime caller's checked spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let inputs = SourceInputs {
        sources: vec![SOURCE.into()],
        files: vec![file.to_str().ok_or("invalid runtime caller source path")?.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let (mut checked, tables) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    assert_eq!(tables.externals, placed.externals);
    assert!(tables.externals.iter().any(|external| external.path == target));
    assert!(tables.externals.iter().all(|external| external.path != FACADE));
    assert!(checked.owners().any(|owner| owner.ends_with("__runtime_frame")));
    assert!(
        checked
            .owners()
            .eq(placed.functions.iter().map(|frame| frame.name.as_str()))
    );
    for (position, expected) in placed.functions.iter().enumerate() {
        assert!(checked.body_input(position)?.is_some());
        let (function, mut externals, instances, helpers) = checked.lower(
            position,
            NamespaceBodyDemand::OrdinaryFrame {
                page_miss: "declared runtime fixture",
            },
        )?;
        assert!(instances.is_empty() && helpers.is_empty());
        let product = fold_native_product(function, &mut externals, tables.source_enums)?;
        assert_eq!(&*product, &**expected);
    }
    Ok(())
}

/// Staging transfers only the selected module, and a failed write preserves its original executable.
#[test]
fn checked_spool_retains_its_source_on_staging_failure() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lowering::RecordedLayouts;

    use super::{CheckedUnitSpool, SOURCE, check_fixture};

    let mut module = check_fixture(SOURCE)?;
    let mut layouts = RecordedLayouts::default();
    let authored: Vec<_> = module
        .executable_roles()
        .map(|(frame, _)| frame.block.stmts.len())
        .collect();
    let directory = tempfile::tempdir()?;
    let absent = directory.path().join("uncreated");
    assert!(CheckedUnitSpool::issue(&absent, &mut layouts, std::slice::from_mut(&mut module)).is_err());
    assert!(
        module
            .executable_roles()
            .map(|(frame, _)| frame.block.stmts.len())
            .eq(authored.iter().copied())
    );
    let mut retained = check_fixture(SOURCE)?;
    let modules = [&mut module, &mut retained];
    let lease = CheckedUnitSpool::issue(directory.path(), &mut layouts, modules.into_iter().take(1))?
        .ok_or("checked archive has no selected module")?;
    let _reader = lease.install(directory.path(), &mut layouts)?;
    assert!(module.executable_roles().all(|(frame, _)| frame.block.stmts.is_empty()));
    assert!(
        retained
            .executable_roles()
            .map(|(frame, _)| frame.block.stmts.len())
            .eq(authored)
    );
    Ok(())
}
/// Round-trip a checked collection loan and a native record constructor with isolated declaration facts.
fn compare_isolated_declaration_facts(
    frames: Vec<internal_models_native::namespace_nominal_records::NominalFrameFacts>,
) -> Result<(), String> {
    use incan_frontend::typechecker::executable_frames::nominal_planning::{
        decode_nominal_frames, encode_nominal_frames,
    };
    use internal_models_native::namespace_nominal_records::{
        CheckedCollectionMethod, CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
        CollectionMethodFacts, ExternalUseOrder, FrameDemandFacts, NativeCallFacts, NativeOperandFacts,
    };
    let mut frame = frames
        .into_iter()
        .find(|frame| frame.local_count != 0)
        .ok_or("checked fixture has no declared local")?;
    // The projected operand adds the storage identity of a checked dereference.
    frame.demands = FrameDemandFacts::default();
    frame.demands.collection_calls.push(CollectionCallFacts {
        kind: CollectionCallKind::Method(CollectionMethodFacts {
            fields: Vec::new(),
            receiver_index: None,
            receiver_path: None,
            method: CheckedCollectionMethod::List(incan_lang::lang::surface::list_methods::ListMethodId::Append),
            inputs: vec![CheckedTextInput::Other],
            projected_inputs: vec![NativeOperandFacts {
                parameter: 0,
                value: CheckedTextInput::Local { slot: 0, clone: true },
                fields: Vec::new(),
                access: CheckedOperandAccess::Direct,
                indexed_field: Vec::new(),
                payload_steps: Vec::new(),
            }],
            result: None,
        }),
        local: 0,
        start: 0,
        text_literal: None,
    });
    frame.demands.external_order.push(ExternalUseOrder::Collection);
    frame.demands.collection_calls.push(CollectionCallFacts {
        kind: CollectionCallKind::ProjectedReturn(NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot: 0, clone: true },
            fields: Vec::new(),
            access: CheckedOperandAccess::Direct,
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        }),
        local: 0,
        start: 0,
        text_literal: None,
    });
    frame.demands.external_order.push(ExternalUseOrder::Collection);
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );

    let target = incan_semantics_core::body_ir::rust_item_identity("fixture::CheckedRecord")
        .ok_or("checked fixture lacks a Rust record identity")?;
    // Keep the frame's checked local roster and select the constructor wire version with its sole demand.
    frame.demands = FrameDemandFacts::default();
    frame.demands.native_calls.push(NativeCallFacts {
        target,
        arguments: Vec::new(),
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(0),
        operands: vec![NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot: 0, clone: true },
            fields: Vec::new(),
            access: Default::default(),
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        }],
        defaults: Vec::new(),
        native_constructor: true,
        start: 0,
    });
    frame.demands.external_order.push(ExternalUseOrder::Native);
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(encoded.starts_with(b"NSNT\x43"));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    frame.demands.native_calls[0].receiver = Some(0);
    let encoded = encode_nominal_frames(&[frame])?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid namespace native record constructor")
    );
    Ok(())
}
