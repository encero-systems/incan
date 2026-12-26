//! Graph body record tests: published method records, per-owner call reads, restored scopes and the physical inputs and
//! frames a selected graph body requires.

use super::{
    Arc, BTreeMap, CheckedOwnerRecordOutput, GraphBodyRecord, TypeChecker, checked_owner_record_outputs, program,
    selected_graph_record,
};

use crate::typechecker::executable_frames::{
    ExecutableOwnerInputs, ExecutableScopeRecords, encode_graph_executable_owner, open_graph_executable_owner,
    open_graph_executable_scope, prepare_graph_executable_owner,
};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::executable_representation::EncodedOwnerRepresentation;

/// Publish and reopen the same typed owner and independently authenticated scope that the graph selects.
fn selected_executable_owner(
    module: &mut BodyIrModule,
    body_index: usize,
    source: &str,
    identity: &str,
    physical_inputs: Option<[u8; 32]>,
    coordinates: &[(u32, u32)],
    call_witness: Option<&[u8]>,
) -> Result<EncodedOwnerRepresentation, Box<dyn std::error::Error>> {
    let meaning = incan_semantics_core::semantic_digest::body_semantic_digest(&mut module.bodies[body_index].clone())?;
    let scopes = ExecutableScopeRecords::pack(source, module, None)?;
    let scope_digest = scopes.digests[scopes.slots[body_index]].as_deref();
    let native_meaning = physical_inputs
        .map(|_| -> Result<_, Box<dyn std::error::Error>> {
            Ok(incan_semantics_core::executable_representation::PreparedNativeMeaning {
                body: incan_semantics_core::semantic_digest::semantic_digest(&module.bodies[body_index])?,
                documentation: incan_semantics_core::semantic_digest::body_docstring(&module.bodies[body_index])
                    .map(str::to_owned),
                scope: incan_semantics_core::semantic_digest::semantic_digest(
                    module.bodies[body_index].named_type_identities.as_ref(),
                )?,
            })
        })
        .transpose()?;
    let encoded = prepare_graph_executable_owner(
        ExecutableOwnerInputs {
            module: &module.module_id,
            source,
            identity,
            physical_inputs,
            meaning: Some(&meaning),
            coordinates,
            call_witness,
            scope_digest,
        },
        &mut module.bodies[body_index],
        None,
    )?
    .encode(native_meaning.as_ref())?;
    let mut opened = open_graph_executable_owner(&encoded.row)?.open(encoded.item.as_deref())?;
    assert_eq!(opened.frame.native_meaning.as_deref(), native_meaning.as_ref());
    if let Some(digest) = opened.scope_digest {
        let bytes = scopes.values.get(&digest).ok_or("missing selected scope")?;
        opened.frame.body.named_type_identities = open_graph_executable_scope(bytes, source, &digest)?;
    }
    Ok(opened.frame)
}

fn lower_graph_test_module(
    parsed: &crate::ast::Program,
    checker: &TypeChecker,
) -> incan_semantics_core::body_ir::BodyIrModule {
    let providers = crate::body_ir::ProviderOperationCatalog::new();
    crate::body_ir::build_body_ir_module(
        parsed,
        &["main".into()],
        checker.type_info(),
        &crate::body_ir::BodyIrContext {
            modules: crate::body_ir::ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    )
}

/// Method records come from the ordinary checked nominal and keep owners with the same member name distinct.
#[test]
fn ordinary_nominal_methods_publish_their_own_checked_records() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "model Left:\n    value: int\n",
        "    def read(self) -> int:\n        return self.value\n\n",
        "model Right:\n    value: int\n",
        "    def read(self) -> int:\n        return self.value + 1\n"
    );
    let parsed = program(source)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker
        .check_test_program(&parsed)
        .map_err(|errors| format!("{errors:?}"))?;
    assert_eq!(checker.check_work().method_bodies, 2);
    let mut lowered = lower_graph_test_module(&parsed, &checker);
    let outputs = super::checked_graph_record_outputs(&parsed, &checker, &["main".into()])?;
    assert_eq!(outputs.len(), 2);
    let mut selected = Vec::new();
    for (declaration, output) in parsed.declarations.iter().zip(outputs) {
        let crate::ast::Declaration::Model(model) = &declaration.node else {
            return Err("missing model".into());
        };
        let stable = format!("member/method:main::read#in(model:main::{})[0]", model.name);
        let CheckedOwnerRecordOutput::Value(owner) = output else {
            return Err(format!("{}: {output:?}", model.name).into());
        };
        assert_eq!(owner.identity, stable);
        for fields in [&owner.declaration, &owner.local, &owner.final_value] {
            assert_eq!(fields.rows[0][1], stable);
        }
        assert!(
            owner
                .dependency_reads
                .iter()
                .any(|read| read.declaration_name == "value"),
            "{}: {:?}",
            model.name,
            owner.dependency_reads
        );
        let body_index = lowered
            .bodies
            .iter()
            .position(|body| body.span == owner.span)
            .ok_or("missing nominal frame")?;
        let witness = checker
            .graph_body_physical_inputs(&parsed, owner.span)
            .ok_or("missing nominal witness")?;
        let frame = selected_executable_owner(
            &mut lowered,
            body_index,
            "src/main.incn",
            &owner.identity,
            Some(witness),
            &[],
            None,
        )?;
        let mut record = selected_graph_record(owner)?;
        record.body_ir = Some(frame);
        selected.push(record);
    }
    for (changed, expected_checks) in [
        (source.to_owned(), 0),
        (source.replace("self.value + 1", "self.value + 2"), 1),
    ] {
        let current = program(&changed)?;
        let mut warm = TypeChecker::new();
        warm.set_current_module_path(Some(vec!["main".into()]));
        warm.set_graph_body_records(super::GraphBodyRecords::new(selected.clone())?);
        warm.check_test_program(&current)
            .map_err(|errors| format!("{errors:?}"))?;
        assert_eq!(warm.check_work().method_bodies, expected_checks);
        let mut fresh = TypeChecker::new();
        fresh.set_current_module_path(Some(vec!["main".into()]));
        fresh
            .check_test_program(&current)
            .map_err(|errors| format!("{errors:?}"))?;
        let restored_frames = current
            .declarations
            .iter()
            .flat_map(|declaration| crate::typechecker::canonical_nodes::nominal_methods(&declaration.node))
            .filter(|method| warm.type_info().selected_callable_body(method.span).is_some())
            .count();
        assert_eq!(restored_frames, 2 - expected_checks);
        assert_eq!(
            lower_graph_test_module(&current, &warm).bodies,
            lower_graph_test_module(&current, &fresh).bodies
        );
        assert_eq!(
            warm.type_info().references.resolved_identities,
            fresh.type_info().references.resolved_identities
        );
    }
    Ok(())
}

/// Owner call reads keep exact reader authority and classify the declaring library as local source.
#[test]
fn per_owner_call_reads_survive_without_a_namespace_and_refuse_another_reader() -> Result<(), Box<dyn std::error::Error>>
{
    let module = vec!["main".to_owned()];
    let parsed = program("def callee() -> int:\n    return 1\n\ndef caller() -> int:\n    return callee()\n")?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(module.clone()));
    checker
        .check_test_program(&parsed)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut lowered = lower_graph_test_module(&parsed, &checker);
    let access = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&lowered))?;
    let reads = access.reads(&mut lowered);
    let [read] = reads.as_slice() else {
        return Err("expected one project call".into());
    };
    assert!(access.matches(read));
    let mut forged = read.clone();
    forged.digest = format!("sha256:{}", "0".repeat(64));
    assert!(!access.matches(&forged));
    let owner = checked_owner_record_outputs(&parsed, &checker, &module)?
        .into_iter()
        .find_map(|output| match output {
            CheckedOwnerRecordOutput::Value(owner) if owner.name == "caller" => Some(owner),
            _ => None,
        })
        .ok_or("missing caller")?;
    let body_index = lowered
        .bodies
        .iter()
        .position(|body| body.name == "caller")
        .ok_or("missing kernel caller")?;
    let source = "src/main.incn".to_owned();
    let mut record = selected_graph_record(owner.clone())?;
    let select = |record: super::GraphBodyRecord| super::GraphBodyRecords::new(vec![record]);
    record.body_ir = Some(selected_executable_owner(
        &mut lowered,
        body_index,
        &source,
        &owner.identity,
        Some([1; 32]),
        &[],
        None,
    )?);
    assert!(
        select(record.clone())?
            .get(&owner.identity)?
            .ok_or("missing old record")?
            .body_ir
            .is_none()
    );
    let encoded_reads = vec![internal_models::SettledCallRead {
        reader: read.reader.clone(),
        target: read.target.clone(),
        digest: read.digest.clone(),
    }];
    let forged = internal_models::encode_owner_call_reads("other", &read.reader, &source, &encoded_reads)?;
    let Err(refusal) = selected_executable_owner(
        &mut lowered,
        body_index,
        &source,
        &owner.identity,
        Some([1; 32]),
        &[],
        Some(&forged),
    ) else {
        return Err("typed owner accepted another owner's call witness".into());
    };
    assert!(
        refusal
            .to_string()
            .contains("executable call witness belongs to another owner")
    );

    let witness = internal_models::encode_owner_call_reads(&owner.identity, &read.reader, &source, &encoded_reads)?;
    record.body_ir = Some(selected_executable_owner(
        &mut lowered,
        body_index,
        &source,
        &owner.identity,
        Some([1; 32]),
        &[],
        Some(&witness),
    )?);
    check_reopened_call_reads(&owner.identity, &source, &read.reader, record, &reads)?;
    check_library_source_dependencies()
}

/// The owner's own package reads source signatures, while a different provider retains its package boundary.
fn check_library_source_dependencies() -> Result<(), Box<dyn std::error::Error>> {
    let (loaves, _directory) = super::provider_index("pub def remote() -> int:\n    return 7\n")?;
    let parsed = program(concat!(
        "from pub::provider import remote\n\ndef callee() -> int:\n    return 1\n\n",
        "def caller() -> int:\n    return callee() + remote()\n",
    ))?;
    let module = vec!["main".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    checker.set_current_module_path(Some(module.clone()));
    checker.set_current_package_identity(Some("own_library".to_owned()));
    checker
        .check_test_program(&parsed)
        .map_err(|errors| format!("{errors:?}"))?;
    let owner = checked_owner_record_outputs(&parsed, &checker, &module)?
        .into_iter()
        .find_map(|output| match output {
            CheckedOwnerRecordOutput::Value(owner) if owner.name == "caller" => Some(owner),
            _ => None,
        })
        .ok_or("missing library caller")?;
    let local = owner
        .dependency_reads
        .iter()
        .find(|read| read.declaration_name == "callee")
        .ok_or("missing source callee read")?;
    assert_eq!(local.package, None);
    assert_eq!(local.module_path, module);
    assert!(
        local
            .declaration_identity
            .starts_with("function:pub::own_library::main::callee|")
    );
    let foreign = owner
        .dependency_reads
        .iter()
        .find(|read| read.declaration_name == "remote")
        .ok_or("missing foreign provider read")?;
    assert_eq!(foreign.package.as_deref(), Some("provider"));
    Ok(())
}

/// Check owner-only call reads across a current retry and an independently reopened caller.
fn check_reopened_call_reads(
    owner: &str,
    source: &str,
    reader: &str,
    record: GraphBodyRecord,
    reads: &[crate::body_ir::SettledCallRead],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut selected = super::GraphBodyRecords::new(vec![record.clone()])?;
    let mut retry = super::GraphBodyRecords::default();
    retry.retain_current(vec![crate::checker_records::CompletedGraphBody {
        record: record.clone(),
        method_reads: Vec::new(),
    }]);
    assert!(
        retry
            .current_method_reads(owner)
            .ok_or("missing current owner")?
            .is_empty()
    );
    assert!(retry.get(owner)?.ok_or("missing current provider")?.body_ir.is_some());
    assert_eq!(retry.selected_call_reads(source)?, reads);
    assert!(selected.get(owner)?.ok_or("missing current frame")?.body_ir.is_some());
    assert_eq!(selected.selected_call_reads(source)?, reads);
    selected.reopen_callers(
        [(source.to_owned(), [reader.to_owned()].into_iter().collect())]
            .into_iter()
            .collect(),
    )?;
    assert!(selected.get(owner)?.ok_or("missing checked pair")?.body_ir.is_none());
    assert!(selected.selected_call_reads(source)?.is_empty());
    Ok(())
}

/// A graph peer restores all body-internal scopes in source order, including empty branches, before a later owner.
#[test]
fn restored_nested_scopes_match_fresh_bindings_in_later_owners() -> Result<(), Box<dyn std::error::Error>> {
    let source = program(concat!(
        "def count(items: list[int]) -> int:\n",
        "    mut total = 0\n",
        "    for item in items:\n",
        "        if item > 0:\n",
        "            kept = item\n",
        "            total += kept\n",
        "        else:\n",
        "            pass\n",
        "    return total\n\n",
        "def next_value(number: int) -> int:\n    return number + 1\n",
    ))?;
    let module = vec!["main".to_owned()];
    let mut cold = TypeChecker::new();
    cold.set_current_module_path(Some(module.clone()));
    cold.check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    let checked = checked_owner_record_outputs(&source, &cold, &module)?;
    let mut warm = TypeChecker::new();
    warm.set_current_module_path(Some(module));
    let Some(CheckedOwnerRecordOutput::Value(owner)) = checked
        .iter()
        .find(|v| matches!(v,CheckedOwnerRecordOutput::Value(o) if o.name=="count"))
    else {
        return Err(format!("scope owner produced no checked rows: {checked:?}").into());
    };
    let selected = selected_graph_record(owner.clone())?;
    let allocation = selected
        .local
        .rows
        .iter()
        .find(|row| row[0] == "scope")
        .ok_or("no lexical scope tree")?;
    assert!(allocation[3].parse::<usize>()? >= 3);
    warm.set_graph_body_records(super::GraphBodyRecords::new(vec![selected.clone()])?);
    warm.check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    assert_eq!(warm.check_work().function_bodies, 1);
    assert_eq!(warm.symbols.next_scope_index(), cold.symbols.next_scope_index());
    assert_eq!(
        warm.type_info().references.resolved_identities,
        cold.type_info().references.resolved_identities
    );
    assert_eq!(
        warm.type_info().references.resolved_write_identities,
        cold.type_info().references.resolved_write_identities
    );

    let mut bad = selected;
    let layout = std::sync::Arc::make_mut(&mut bad.local)
        .rows
        .iter_mut()
        .find(|row| row[0] == "scope")
        .ok_or("missing scope tree")?;
    layout[4] = "99".into();
    let mut refused = TypeChecker::new();
    refused.set_current_module_path(Some(vec!["main".into()]));
    refused.set_graph_body_records(super::GraphBodyRecords::new(vec![bad])?);
    refused
        .check_test_program(&source)
        .map_err(|errors| format!("{errors:?}"))?;
    assert_eq!(refused.check_work().function_bodies, 2);
    assert_eq!(refused.symbols.next_scope_index(), cold.symbols.next_scope_index());
    Ok(())
}

/// A retained native body needs its current positions as well as the reusable position-independent check result.
#[test]
fn selected_graph_body_requires_current_physical_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def twice(value: int) -> int:\n    return  value + value\n";
    let module = vec!["main".to_string()];
    let original = program(source)?;
    let check = |parsed: &crate::ast::Program, records: Vec<super::GraphBodyRecord>| -> Result<TypeChecker, String> {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(module.clone()));
        checker.set_graph_body_records(super::GraphBodyRecords::new(records).map_err(|error| error.to_string())?);
        checker
            .check_test_program(parsed)
            .map_err(|errors| format!("{errors:?}"))?;
        Ok(checker)
    };
    let cold = check(&original, Vec::new())?;
    let checked = checked_owner_record_outputs(&original, &cold, &module)?;
    let [CheckedOwnerRecordOutput::Value(owner)] = checked.as_slice() else {
        return Err("missing checked native owner".into());
    };
    let mut lowered = lower_graph_test_module(&original, &cold);
    let witness = cold
        .graph_body_physical_inputs(&original, owner.span)
        .ok_or("missing positioned producer witness")?;
    for (input, guarded, expected) in [
        (source.to_string(), true, true),
        (source.to_string(), false, false),
        (
            source.replace("return  value + value", "return value  + value"),
            true,
            false,
        ),
        (format!("# moved\n{source}"), true, false),
    ] {
        let frame = selected_executable_owner(
            &mut lowered,
            0,
            "src/main.incn",
            &owner.identity,
            guarded.then_some(witness),
            &[],
            None,
        )?;
        let mut record = selected_graph_record(owner.clone())?;
        record.body_ir = Some(frame);
        let parsed = program(&input)?;
        let warm = check(&parsed, vec![record])?;
        let fresh = check(&parsed, vec![])?;
        let span = parsed.declarations[0].span;
        assert_eq!(warm.check_work().function_bodies, 0);
        assert_eq!(
            warm.type_info().selected_callable_body(span).is_some(),
            expected,
            "{input:?}, guarded={guarded}"
        );
        assert_eq!(
            lower_graph_test_module(&parsed, &warm).bodies,
            lower_graph_test_module(&parsed, &fresh).bodies
        );
    }
    Ok(())
}

/// Rebinding source positions must reproduce fresh bodies and reject invalid physical and parameter evidence.
#[test]
fn selected_scalar_frames_rebind_comments_and_documentation() -> Result<(), Box<dyn std::error::Error>> {
    let src = concat!(
        "def pick[T](items: list[T]) -> T:\n    return items[0]\n\n",
        "def greeting() -> str:\n    return \"hello\"\n\n",
        "def unrelated(value: int) -> int:\n    return value + 1\n\n",
        "def main() -> None:\n    println(greeting())\n    println(pick([1, 2, 3]))\n",
        "    println(pick([\"a\", \"b\", \"c\"]))\n    println(unrelated(41))\n",
    );
    let module = vec!["main".to_owned()];
    let check = |parsed: &crate::ast::Program, records| -> Result<TypeChecker, String> {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(module.clone()));
        checker.set_graph_body_records(super::GraphBodyRecords::new(records).map_err(|error| error.to_string())?);
        checker
            .check_test_program(parsed)
            .map_err(|errors| format!("{errors:?}"))?;
        Ok(checker)
    };
    let parsed = program(src)?;
    let first = check(&parsed, Vec::new())?;
    let mut native = lower_graph_test_module(&parsed, &first);
    let access = crate::body_ir::SettledCallInputs::from_modules(std::slice::from_ref(&native))?;
    let reads = access.reads(&mut native);
    let mut records = Vec::new();
    for output in checked_owner_record_outputs(&parsed, &first, &module)? {
        let CheckedOwnerRecordOutput::Value(owner) = output else {
            return Err("required scalar owner missing".into());
        };
        let body_index = native
            .bodies
            .iter()
            .position(|body| body.name == owner.name)
            .ok_or("missing native body")?;
        let body = &native.bodies[body_index];
        let positioned = TypeChecker::graph_body_has_scalar_placement(body);
        assert_eq!(positioned, owner.name != "pick", "producer gate for {}", owner.name);
        let (proof, coordinates) = first
            .graph_body_inputs(&parsed, owner.span, positioned)
            .ok_or("missing checked placement")?;
        assert_eq!(!coordinates.is_empty(), positioned);
        let reader = body.direct_call_id.path();
        let calls = reads
            .iter()
            .filter(|read| read.reader == reader)
            .map(|read| internal_models::SettledCallRead {
                reader: read.reader.clone(),
                target: read.target.clone(),
                digest: read.digest.clone(),
            })
            .collect::<Vec<_>>();
        let witness = internal_models::encode_owner_call_reads(&owner.identity, reader, "main.incn", &calls)?;
        let frame = selected_executable_owner(
            &mut native,
            body_index,
            "main.incn",
            &owner.identity,
            Some(proof),
            &coordinates,
            Some(&witness),
        )?;
        assert_eq!(frame.coordinates, coordinates);
        let mut record = selected_graph_record(owner)?;
        record.body_ir = Some(frame);
        records.push(record);
    }
    assert_eq!(records.len(), 4);
    for changed in [
        src.replace("def main()", "# a comment before main\ndef main()"),
        src.replace(
            "    return \"hello\"",
            "    \"\"\"New documentation.\"\"\"\n    return \"hello\"",
        ),
    ] {
        let after = program(&changed)?;
        let warm = check(&after, records.clone())?;
        assert_eq!(warm.type_info().selected_native_meanings().count(), records.len());
        let fresh = check(&after, Vec::new())?;
        let fresh_module = lower_graph_test_module(&after, &fresh);
        for decl in &after.declarations {
            let fresh_body = fresh_module
                .bodies
                .iter()
                .find(|body| body.span == decl.span)
                .ok_or("missing fresh native body")?;
            assert_eq!(
                warm.type_info().selected_callable_body(decl.span),
                Some(fresh_body),
                "retained frame for {} in {changed}",
                fresh_body.name
            );
            let expected_meaning =
                incan_semantics_core::semantic_digest::body_semantic_digest(&mut fresh_body.clone())?;
            assert_eq!(
                warm.type_info()
                    .selected_callable_meanings()
                    .find(|(owner, _)| **owner == fresh_body.direct_call_id)
                    .map(|(_, meaning)| meaning),
                Some(expected_meaning.as_str())
            );
            let before = TypeChecker::computed_physical_input_digests();
            let retained = warm
                .graph_body_inputs(&after, decl.span, true)
                .ok_or("missing retained proof")?;
            assert_eq!(
                TypeChecker::computed_physical_input_digests(),
                before,
                "coordinates reuse the admitted digest"
            );
            assert_eq!(warm.completed_graph_body_digest(decl.span), Some(retained.0));
            let independent = fresh
                .graph_body_inputs(&after, decl.span, true)
                .ok_or("missing fresh proof")?;
            assert_eq!(TypeChecker::computed_physical_input_digests() - before, 1);
            assert_eq!(
                retained, independent,
                "stored digest and coordinates must match independent fresh inputs"
            );
        }
        assert_eq!(lower_graph_test_module(&after, &warm).bodies, fresh_module.bodies);
        let carried = warm
            .type_info()
            .selected_callable_meanings()
            .map(|(owner, meaning)| (owner.clone(), meaning.to_owned()))
            .collect::<Vec<_>>();
        let mut retiring = warm.into_type_info();
        retiring.release_body_ir_facts();
        assert_eq!(retiring.selected_callable_meanings().count(), 0);
        assert_eq!(carried.len(), fresh_module.bodies.len());
        for (owner, meaning) in carried {
            let body = fresh_module
                .bodies
                .iter()
                .find(|body| body.direct_call_id == owner)
                .ok_or("carried meaning has no fresh body")?;
            assert_eq!(
                meaning,
                incan_semantics_core::semantic_digest::body_semantic_digest(&mut body.clone())?
            );
        }
        let mut corrupted = records.clone();
        for record in &mut corrupted {
            let frame = record.body_ir.as_mut().ok_or("no selected body")?;
            frame.physical_inputs = Some([0x42; 32]);
        }
        let refused = check(&after, corrupted)?;
        assert_eq!(refused.type_info().selected_native_meanings().count(), 0);
        assert!(
            after
                .declarations
                .iter()
                .all(|decl| { refused.type_info().selected_callable_body(decl.span).is_none() })
        );
    }
    let mut wrong_parameter = records;
    change_parameter_scope(&mut wrong_parameter)?;
    let shifted = program(&src.replace("def unrelated", "# move the parameter owner\ndef unrelated"))?;
    let refused = check(&shifted, wrong_parameter)?;
    assert!(
        refused
            .type_info()
            .selected_callable_body(shifted.declarations[2].span)
            .is_none()
    );
    Ok(())
}

/// Change only the checked parameter's canonical scope so the shape gate still permits the frame.
fn change_parameter_scope(records: &mut [GraphBodyRecord]) -> Result<(), Box<dyn std::error::Error>> {
    let frame = records
        .iter_mut()
        .filter_map(|record| record.body_ir.as_mut())
        .find(|frame| frame.body.name == "unrelated")
        .ok_or("missing selected parameter owner")?;
    let identity = frame
        .body
        .locals
        .first_mut()
        .ok_or("missing retained parameter")?
        .identity
        .as_deref_mut()
        .ok_or("missing retained parameter identity")?;
    assert!(identity.scope_discriminant.take().is_some());
    assert!(TypeChecker::graph_body_has_scalar_placement(&frame.body));
    Ok(())
}

/// Scalar products and graph pages can select the same untouched callable during an ordinary edit.
/// Only its current checker bindings can authenticate the graph frame that will be published again.
#[test]
fn graph_body_republication_with_a_competing_scalar_product() -> Result<(), Box<dyn std::error::Error>> {
    use crate::declaration_interface::{CallableBodyInputs, ValidatedCallableBodies};

    let source = "def greeting() -> int:\n    return 1\n\ndef twice(value: int) -> int:\n    return  value + value\n";
    let module = vec!["main".to_owned()];
    let check = |parsed: &crate::ast::Program, records, scalar: Option<ValidatedCallableBodies>| {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(module.clone()));
        checker.set_graph_body_records(super::GraphBodyRecords::new(records).map_err(|error| error.to_string())?);
        if let Some(scalar) = scalar {
            checker.set_callable_body_reuse(scalar);
        }
        checker
            .check_test_program(parsed)
            .map_err(|errors| format!("{errors:?}"))?;
        Ok::<_, String>(checker)
    };
    let original = program(source)?;
    let baseline = check(&original, vec![], None)?;
    let lowered = lower_graph_test_module(&original, &baseline);
    let products =
        CallableBodyInputs::from_checked_for_unit(&original, source, &baseline, "fixture", false)?.finish(&lowered)?;
    let owner = checked_owner_record_outputs(&original, &baseline, &module)?
        .into_iter()
        .find_map(|output| match output {
            CheckedOwnerRecordOutput::Value(owner) if owner.name == "twice" => Some(owner),
            _ => None,
        })
        .ok_or("missing checked peer")?;
    let publish = |parsed: &crate::ast::Program,
                   checker: &TypeChecker|
     -> Result<(Vec<u8>, Option<Vec<u8>>), Box<dyn std::error::Error>> {
        let mut lowered = lower_graph_test_module(parsed, checker);
        let body = lowered
            .bodies
            .iter_mut()
            .find(|body| body.name == "twice")
            .ok_or("missing lowered peer")?;
        let physical = checker
            .graph_body_physical_inputs(parsed, body.span)
            .ok_or("missing current physical inputs")?;
        let encoded = encode_graph_executable_owner(
            ExecutableOwnerInputs {
                module: &lowered.module_id,
                source: "main.incn",
                identity: &owner.identity,
                physical_inputs: Some(physical),
                meaning: None,
                coordinates: &[],
                call_witness: None,
                scope_digest: None,
            },
            body,
        )?;
        Ok((encoded.row, encoded.item))
    };
    let (row, item) = publish(&original, &baseline)?;
    let frame = open_graph_executable_owner(&row)?.open(item.as_deref())?.frame;
    let valid = frame.physical_inputs.ok_or("missing baseline proof")?;
    let mut corrupt = valid;
    corrupt[0] ^= 1;
    let edited = source.replace("return 1", "return 2");
    let scalar_only_program = program(&edited)?;
    let scalar_only = check(
        &scalar_only_program,
        vec![],
        Some(products.select(&scalar_only_program, &edited, "fixture", &module)?),
    )?;
    let peer = scalar_only_program.declarations[1].span;
    assert!(scalar_only.type_info().selected_callable_body(peer).is_some());
    assert_eq!(scalar_only.check_work().function_bodies, 1);

    for (input, proof, corrupt_rows, expected_scalar, expected_frame) in [
        (edited.clone(), Some(valid), false, 1, true),
        (edited.clone(), None, false, 1, false),
        (edited.clone(), Some(corrupt), false, 1, false),
        (edited.clone(), Some(valid), true, 1, false),
        (
            edited.replace("return  value + value", "return value  + value"),
            Some(valid),
            false,
            0,
            false,
        ),
    ] {
        let parsed = program(&input)?;
        let selection = products.select(&parsed, &input, "fixture", &module)?;
        assert_eq!(selection.len(), expected_scalar);
        let mut record = selected_graph_record(owner.clone())?;
        let mut candidate = frame.clone();
        candidate.physical_inputs = proof;
        record.body_ir = Some(candidate);
        if corrupt_rows {
            Arc::make_mut(&mut record.final_value)
                .rows
                .retain(|row| !row.first().is_some_and(|field| field == "scope"));
        }
        let warm = check(&parsed, vec![record], Some(selection))?;
        let fresh = check(&parsed, vec![], None)?;
        assert_eq!(warm.check_work().function_bodies, if corrupt_rows { 2 } else { 1 });
        assert_eq!(
            warm.type_info()
                .selected_callable_body(parsed.declarations[1].span)
                .is_some(),
            expected_frame
        );
        assert_eq!(publish(&parsed, &warm)?, publish(&parsed, &fresh)?);
    }
    Ok(())
}

/// Moving a callee invalidates its current physical call target. An earlier owner with no read of that
/// declaration keeps its already lowered frame, even when both owners received valid checker records.
#[test]
fn physical_owner_frames_follow_selected_callable_handles() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def unrelated() -> int:\n    return 1\n\ndef caller() -> int:\n    return provider()\n\ndef caller_through_value() -> int:\n    callback = provider\n    return callback()\n\ndef provider() -> int:\n    return 20\n";
    let module = vec!["main".to_owned()];
    let check = |program: &crate::ast::Program, records| -> Result<TypeChecker, String> {
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(module.clone()));
        checker.set_graph_body_records(super::GraphBodyRecords::new(records).map_err(|err| err.to_string())?);
        checker
            .check_test_program(program)
            .map_err(|errors| format!("{errors:?}"))?;
        Ok(checker)
    };
    let original = program(source)?;
    let cold = check(&original, vec![])?;
    let mut lowered = lower_graph_test_module(&original, &cold);
    let mut inputs = Vec::new();
    for output in checked_owner_record_outputs(&original, &cold, &module)? {
        let CheckedOwnerRecordOutput::Value(owner) = output else {
            return Err("missing checked callable in handle fixture".into());
        };
        if owner.name == "provider" {
            continue;
        }
        let body_index = lowered
            .bodies
            .iter()
            .position(|body| body.name == owner.name)
            .ok_or("missing lowered owner")?;
        let witness = cold
            .graph_body_physical_inputs(&original, owner.span)
            .ok_or("missing physical inputs")?;
        let frame = selected_executable_owner(
            &mut lowered,
            body_index,
            "src/main.incn",
            &owner.identity,
            Some(witness),
            &[],
            None,
        )?;
        let mut input = selected_graph_record(owner)?;
        input.body_ir = Some(frame);
        inputs.push(input);
    }
    let edited = program(&source.replace("return 20", "return 2000"))?;
    let warm = check(&edited, inputs)?;
    let fresh = check(&edited, vec![])?;
    assert!(
        warm.type_info()
            .selected_callable_body(edited.declarations[0].span)
            .is_some()
    );
    assert!(
        warm.type_info()
            .selected_callable_body(edited.declarations[1].span)
            .is_none()
    );
    assert!(
        warm.type_info()
            .selected_callable_body(edited.declarations[2].span)
            .is_none()
    );
    assert_eq!(
        lower_graph_test_module(&edited, &warm).bodies,
        lower_graph_test_module(&edited, &fresh).bodies
    );
    Ok(())
}

/// Frame admission tracks a named type the owner uses and ignores a physically moved ambient type.
#[test]
fn physical_owner_frames_follow_selected_nominal_reads() -> Result<(), Box<dyn std::error::Error>> {
    let parsed = program(concat!(
        "model Selected:\n    value: int\n\n",
        "model Unused:\n    value: int\n\n",
        "def take(item: Selected) -> int:\n    return item.value\n",
    ))?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".to_owned()]));
    checker
        .check_test_program(&parsed)
        .map_err(|errors| format!("{errors:?}"))?;
    let owner = parsed.declarations[2].span;
    let before = checker
        .graph_body_physical_inputs(&parsed, owner)
        .ok_or("missing initial proof")?;
    for (name, same) in [("Unused", true), ("Selected", false)] {
        let binding = checker
            .type_info
            .declarations
            .named_type_identities
            .get_mut(name)
            .ok_or("missing declared type binding")?;
        binding.declaration_span.start += 1;
        let current = checker
            .graph_body_physical_inputs(&parsed, owner)
            .ok_or("missing updated proof")?;
        assert_eq!(current == before, same, "{name}");
    }
    Ok(())
}

/// Moving an imported function changes the executable handles for its direct and first-class users.
/// A separate function in the consumer keeps the same authenticated executable inputs.
#[test]
fn physical_owner_frames_follow_foreign_callable_reads() -> Result<(), Box<dyn std::error::Error>> {
    let consumer = program(concat!(
        "from provider import value\n\n",
        "def unrelated() -> int:\n    return 1\n\n",
        "def direct() -> int:\n    return value()\n\n",
        "def indirect() -> int:\n    callback = value\n    return callback()\n",
    ))?;
    let fingerprints = |provider: &crate::ast::Program| -> Result<BTreeMap<String, [u8; 32]>, String> {
        let path = vec!["provider".to_owned()];
        let mut declarations = TypeChecker::new();
        declarations.set_current_module_path(Some(path.clone()));
        declarations.register_dependency_module_path_segments("provider", path.clone());
        let interface = declarations
            .build_dependency_interface_component(
                &[(
                    "provider",
                    provider,
                    Arc::from(crate::module::exported_symbols(provider)),
                )],
                &[],
                true,
            )
            .pop()
            .ok_or("provider interface missing")?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["main".to_owned()]));
        checker.register_dependency_module_path_segments("provider", path);
        checker.select_dependency_interfaces(vec![interface]);
        checker
            .check_test_program_with_imports(&consumer, &[("provider", provider)])
            .map_err(|errors| format!("{errors:?}"))?;
        consumer
            .declarations
            .iter()
            .filter_map(|decl| match &decl.node {
                crate::ast::Declaration::Function(function) => Some((function.name.clone(), decl.span)),
                _ => None,
            })
            .map(|(name, span)| {
                checker
                    .graph_body_physical_inputs(&consumer, span)
                    .map(|fingerprint| (name.clone(), fingerprint))
                    .ok_or_else(|| format!("missing physical proof for {name}"))
            })
            .collect()
    };
    let provider = "pub def value() -> int:\n    return 20\n";
    let original = fingerprints(&program(provider)?)?;
    let moved = fingerprints(&program(&format!("# moved\n{provider}"))?)?;
    assert_eq!(original.len(), 3);
    assert_ne!(original["direct"], moved["direct"]);
    assert_ne!(original["indirect"], moved["indirect"]);
    assert_eq!(original["unrelated"], moved["unrelated"]);
    Ok(())
}

/// A body folds each const it reads, so its frame follows the const's value. A same-length edit of the const another
/// const derives from changes no identity the body reads, imported or local, and must still change its frame (#3617).
#[test]
fn physical_owner_frames_follow_constant_values() -> Result<(), Box<dyn std::error::Error>> {
    let fingerprints = |provider: &str, version: &str| -> Result<BTreeMap<String, [u8; 32]>, String> {
        let provider = program(&format!(
            "pub const VERSION: str = \"{provider}\"\npub const DIRECTORY: str = \"dir/\" + VERSION\n"
        ))
        .map_err(|error| error.to_string())?;
        let consumer = program(&format!(
            concat!(
                "from provider import DIRECTORY\n\n",
                "const LOCAL_VERSION: str = \"{}\"\n",
                "const LOCAL_DIRECTORY: str = \"local/\" + LOCAL_VERSION\n\n",
                "def unrelated() -> int:\n    return 1\n\n",
                "def imported() -> str:\n    return \"home/\" + DIRECTORY\n\n",
                "def local() -> str:\n    return \"home/\" + LOCAL_DIRECTORY\n",
            ),
            version
        ))
        .map_err(|error| error.to_string())?;
        let path = vec!["provider".to_owned()];
        let mut declarations = TypeChecker::new();
        declarations.set_current_module_path(Some(path.clone()));
        declarations.register_dependency_module_path_segments("provider", path.clone());
        let interface = declarations
            .build_dependency_interface_component(
                &[(
                    "provider",
                    &provider,
                    Arc::from(crate::module::exported_symbols(&provider)),
                )],
                &[],
                true,
            )
            .pop()
            .ok_or("provider interface missing")?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["main".to_owned()]));
        checker.register_dependency_module_path_segments("provider", path);
        checker.select_dependency_interfaces(vec![interface]);
        checker
            .check_test_program_with_imports(&consumer, &[("provider", &provider)])
            .map_err(|errors| format!("{errors:?}"))?;
        consumer
            .declarations
            .iter()
            .filter_map(|decl| match &decl.node {
                crate::ast::Declaration::Function(function) => Some((function.name.clone(), decl.span)),
                _ => None,
            })
            .map(|(name, span)| {
                checker
                    .graph_body_physical_inputs(&consumer, span)
                    .map(|fingerprint| (name.clone(), fingerprint))
                    .ok_or_else(|| format!("missing physical proof for {name}"))
            })
            .collect()
    };
    let original = fingerprints("one", "aaa")?;
    assert_eq!(original.len(), 3);
    assert_eq!(original, fingerprints("one", "aaa")?);
    let imported = fingerprints("two", "aaa")?;
    assert_ne!(original["imported"], imported["imported"]);
    assert_eq!(original["local"], imported["local"]);
    assert_eq!(original["unrelated"], imported["unrelated"]);
    let local = fingerprints("one", "bbb")?;
    assert_ne!(original["local"], local["local"]);
    assert_eq!(original["imported"], local["imported"]);
    assert_eq!(original["unrelated"], local["unrelated"]);
    Ok(())
}

/// A loan-free match scrutinee is retained as a reusable owner fact instead of forcing a source fallback.
#[test]
fn loan_free_match_owner_publishes_reusable_value() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> int:\n    match 1:\n        1 => return 2\n        _ => return 3\n";
    let program = program(source)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;

    let outputs = checked_owner_record_outputs(&program, &checker, &["main".into()])?;
    assert_eq!(outputs.len(), 1, "a checked owner was silently omitted");
    let CheckedOwnerRecordOutput::Value(owner) = &outputs[0] else {
        return Err("the match owner fell back".into());
    };
    assert_eq!(owner.name, "main");
    assert!(
        owner
            .final_value
            .rows
            .iter()
            .any(|row| row[0] == "artifact-protocol" && row[2] == "loan_free_scrutinees" && row[3] == "true")
    );
    Ok(())
}

/// A checked owner whose signature cannot produce a stable identity remains an explicit source fallback. Its module
/// imports an alias of an `Rc` but not `Rc` itself, so nothing in the module identifies that Rust item.
#[test]
fn identityless_checked_owner_publishes_fallback_reason() -> Result<(), Box<dyn std::error::Error>> {
    let guards =
        program("from rust::std::rc import Rc\n\npub model Guard:\n    pub held: int\n\npub type Pin = Rc[Guard]\n")?;
    let source = "from guards import Pin\n\ndef required_pin(pin: Option[Pin]) -> Result[Pin, str]:\n    return Err(\"missing\")\n";
    let program = program(source)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker.register_dependency_module_path_segments("guards", vec!["guards".into()]);
    checker
        .check_test_program_with_imports(&program, &[("guards", &guards)])
        .map_err(|errors| format!("{errors:?}"))?;

    let outputs = checked_owner_record_outputs(&program, &checker, &["main".into()])?;
    assert_eq!(outputs.len(), 1, "a checked owner was silently omitted");
    let CheckedOwnerRecordOutput::Fallback(fallback) = &outputs[0] else {
        return Err("the identity-less owner unexpectedly published a reusable value".into());
    };
    assert_eq!(fallback.name, "required_pin");
    assert_eq!(fallback.identity, None);
    assert_eq!(fallback.reason, "checked owner has no stable declaration identity");
    Ok(())
}
