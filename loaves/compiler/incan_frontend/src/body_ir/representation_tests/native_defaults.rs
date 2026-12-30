//! A native record construction that leaves out published defaults is complete in Body IR.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir};
use crate::loaf_index::LoafIndex;
use incan_lang::interop::{
    RustFieldInfo, RustFunctionSig, RustItemKind, RustItemMetadata, RustMethodSig, RustParam, RustTypeInfo,
    RustTypeShape, RustVisibility,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// `demo::Request` with a required `name` and a `limit` whose default the crate publishes.
fn request_facts() -> BTreeMap<String, RustItemMetadata> {
    let field = |name: &str| RustFieldInfo {
        name: name.into(),
        type_display: "i64".into(),
        type_shape: RustTypeShape::Int,
    };
    let published = RustMethodSig {
        name: "__incan_default_limit".into(),
        signature: RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: Vec::new(),
            return_type: "i64".into(),
            is_async: false,
            is_unsafe: false,
        },
        impl_type_params: Vec::new(),
        impl_self_type: Some("demo::Request".into()),
    };
    let mut facts = BTreeMap::from([(
        "demo::Request".to_owned(),
        RustItemMetadata {
            canonical_path: "demo::Request".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Type(RustTypeInfo {
                fields: vec![field("name"), field("limit")],
                methods: vec![published],
                ..RustTypeInfo::default()
            }),
        },
    )]);
    facts.insert(
        "demo::size".into(),
        RustItemMetadata {
            canonical_path: "demo::size".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Function(RustFunctionSig {
                receiver_contract: None,
                type_params: Vec::new(),
                bounds: Vec::new(),
                params: vec![RustParam {
                    name: Some("request".into()),
                    type_display: "demo::Request".into(),
                }],
                return_type: "i64".into(),
                is_async: false,
                is_unsafe: false,
            }),
        },
    );
    facts.insert("demo::invoke".into(), callback_fact());
    facts
}

/// A native function whose F argument is selected through its declared callable predicate.
fn callback_fact() -> RustItemMetadata {
    use incan_lang::interop::{RustAssociatedTypeBinding, RustTraitBound};
    RustItemMetadata {
        canonical_path: "demo::invoke".into(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Function(RustFunctionSig {
            receiver_contract: None,
            type_params: vec!["F".into()],
            bounds: vec![RustTraitBound {
                self_type: "F".into(),
                path: "std::ops::Fn".into(),
                type_arguments: vec!["(i64,)".into()],
                associated_type_bindings: vec![RustAssociatedTypeBinding {
                    name: "Output".into(),
                    value_path: "i64".into(),
                }],
            }],
            params: vec![RustParam {
                name: Some("callback".into()),
                type_display: "F".into(),
            }],
            return_type: "i64".into(),
            is_async: false,
            is_unsafe: false,
        }),
    }
}

/// Native defaults, their storage and all callable declarations survive graph and scalar replay, including a
/// second body whose fresh check hits the module's existing native layout.
#[test]
fn native_construction_calls_published_defaults() -> Result<(), Box<dyn std::error::Error>> {
    derived_fields_keep_native_defaults()?;
    use crate::checker_records::GraphBodyRecords;
    use crate::declaration_interface::CallableBodyInputs;
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(&Default::default(), request_facts());
    let loaves = Arc::new(loaves);
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module_path = vec!["main".into()];
    for (source, scalar) in [
        (
            "from rust::demo import Request\n\ndef make() -> Request:\n    return Request(name=1)\n\ndef again() -> Request:\n    return Request(name=2)\n",
            false,
        ),
        (
            "from rust::demo import Request, size\n\ndef make() -> int:\n    return size(Request(1))\n\ndef again() -> int:\n    return size(Request(2))\n",
            true,
        ),
    ] {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let baseline = check_default_program(&program, &loaves, GraphBodyRecords::default(), None)?;
        for (_, binding) in baseline.type_info().calls.body_ir_native_constructor_bindings.values() {
            assert_eq!(binding.defaulted_slots, vec![1]);
        }
        let mut module = crate::body_ir::build_body_ir_module(&program, &module_path, baseline.type_info(), &context);
        let function = "demo::Request::__incan_default_limit";
        assert!(module.loaf_callables.iter().any(|callable| callable.item == function));
        let rendered = format!("{:?}", module.bodies);
        assert!(rendered.contains(function), "{rendered}");
        assert!(!rendered.contains("unsupported"), "{rendered}");
        assert!(!rendered.contains("defaulted_slots: [1]"), "{rendered}");
        let products = if scalar {
            Some(
                CallableBodyInputs::from_checked_for_unit(&program, source, &baseline, "fixture", true)?
                    .finish(&module)?,
            )
        } else {
            None
        };
        let records = default_graph_records(&program, &baseline, &mut module)?;
        assert!(
            records
                .iter()
                .all(|record| record.final_value.native_layouts.len() == 1)
        );
        let mut replays = vec![check_default_program(
            &program,
            &loaves,
            GraphBodyRecords::new(records)?,
            None,
        )?];
        if let Some(products) = products {
            let products = crate::declaration_interface::callable_test_fixtures::round_trip_in(
                &products,
                &module.module_id,
                "src/lib.incn",
            )?;
            let selected = products.select_with_rust(&program, source, "fixture", &module_path, true)?;
            assert_eq!(selected.len(), 2, "both primitive owners select scalar products");
            replays.push(check_default_program(
                &program,
                &loaves,
                GraphBodyRecords::default(),
                Some(selected),
            )?);
        }
        for replay in replays {
            assert_eq!(replay.check_work().function_bodies, 0);
            for declaration in program
                .declarations
                .iter()
                .filter(|declaration| matches!(declaration.node, crate::ast::Declaration::Function(_)))
            {
                assert!(replay.type_info().selected_callable_body(declaration.span).is_some());
            }
            let replayed = crate::body_ir::build_body_ir_module(&program, &module_path, replay.type_info(), &context);
            assert_eq!(
                replayed.loaf_callables, module.loaf_callables,
                "restored native default has no callable"
            );
            assert_eq!(
                format!("{:?}", replayed.nominal_declarations),
                format!("{:?}", module.nominal_declarations)
            );
        }
    }
    verify_callback_replay(&loaves, &context)?;
    Ok(())
}

/// Callback ABI slots are module-level dependencies even when the complete calling frame comes from its record.
fn verify_callback_replay(
    loaves: &Arc<LoafIndex>,
    context: &BodyIrContext<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::checker_records::GraphBodyRecords;
    let source = "from rust::demo import invoke\n\ndef identity(value: int) -> int:\n    return value\n\ndef call() -> int:\n    return invoke(identity)\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let baseline = check_default_program(&program, loaves, GraphBodyRecords::default(), None)?;
    let slots = baseline
        .type_info()
        .rust
        .native_callable_parameters
        .get("demo::invoke")
        .ok_or("missing native callback slots")?;
    assert_eq!(slots, &[(0, 0)]);
    let path = &["main".into()];
    let mut module = crate::body_ir::build_body_ir_module(&program, path, baseline.type_info(), context);
    let records = default_graph_records(&program, &baseline, &mut module)?;
    assert_eq!(
        records
            .iter()
            .map(|record| record.final_value.native_callbacks.len())
            .sum::<usize>(),
        1
    );
    let replay = check_default_program(&program, loaves, GraphBodyRecords::new(records)?, None)?;
    assert_eq!(replay.check_work().function_bodies, 0);
    let replayed = crate::body_ir::build_body_ir_module(&program, path, replay.type_info(), context);
    assert_eq!(replayed.loaf_callables, module.loaf_callables);
    Ok(())
}

/// Check a native-default fixture with either ordinary graph records or independently validated scalar products.
fn check_default_program(
    program: &crate::ast::Program,
    loaves: &Arc<LoafIndex>,
    records: crate::checker_records::GraphBodyRecords,
    scalar: Option<crate::declaration_interface::ValidatedCallableBodies>,
) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::clone(loaves));
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker.set_graph_body_records(records);
    if let Some(scalar) = scalar {
        checker.set_callable_body_reuse(scalar);
    }
    checker
        .check_test_program(program)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(checker)
}

/// Cross the actual Crumb boundary for each checker record; typed native demands must survive its encoding.
fn default_record_fields(
    fields: &internal_models_native::CheckerFields,
    family: internal_models_native::CheckedFamily,
) -> Result<Arc<internal_models_native::CheckerFields>, Box<dyn std::error::Error>> {
    use internal_models_native::{checker_fields, decode_record, encode_record, from_checker_fields};
    let record = from_checker_fields(fields, family).map_err(|fault| format!("{fault:?}"))?;
    let encoded = encode_record(&record).map_err(|fault| format!("{fault:?}"))?;
    let decoded =
        decode_record(&encoded, &record.profile, &record.owner, &record.root).map_err(|fault| format!("{fault:?}"))?;
    assert_eq!(decoded.native_layouts, record.native_layouts);
    assert_eq!(decoded.native_callbacks, record.native_callbacks);
    Ok(checker_fields(&decoded).map_err(|fault| format!("{fault:?}"))?.into())
}

/// Publish native-default owners through the normal executable scope and owner codecs, retaining physical inputs.
fn default_graph_records(
    program: &crate::ast::Program,
    checker: &TypeChecker,
    module: &mut bir::BodyIrModule,
) -> Result<Vec<crate::checker_records::GraphBodyRecord>, Box<dyn std::error::Error>> {
    use crate::checker_records::{CheckedOwnerRecordOutput, GraphBodyRecord, checked_owner_record_outputs};
    use crate::typechecker::executable_frames::{
        ExecutableOwnerInputs, ExecutableScopeRecords, encode_graph_executable_owner, open_graph_executable_owner,
        open_graph_executable_scope,
    };
    use internal_models_native::CheckedFamily;
    let records = checked_owner_record_outputs(program, checker, &["main".into()])?;
    let scopes = ExecutableScopeRecords::pack("src/main.incn", module, None)?;
    let mut selected = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let CheckedOwnerRecordOutput::Value(owner) = record else {
            return Err(format!("unadmitted native owner: {record:?}").into());
        };
        let body = &mut module.bodies[index];
        let encoded = encode_graph_executable_owner(
            ExecutableOwnerInputs {
                module: &module.module_id,
                source: "src/main.incn",
                identity: &owner.identity,
                physical_inputs: checker.graph_body_physical_inputs(program, body.span),
                meaning: None,
                coordinates: &[],
                call_witness: None,
                scope_digest: scopes.digests[scopes.slots[index]].as_deref(),
            },
            body,
        )?;
        let mut frame = open_graph_executable_owner(&encoded.row)?.open(encoded.item.as_deref())?;
        if let Some(digest) = frame.scope_digest {
            frame.frame.body.named_type_identities = open_graph_executable_scope(
                scopes.values.get(&digest).ok_or("missing scope")?,
                "src/main.incn",
                &digest,
            )?;
        }
        selected.push(GraphBodyRecord {
            identity: owner.identity.clone(),
            local: default_record_fields(&owner.local, CheckedFamily::Local)?,
            final_value: default_record_fields(&owner.final_value, CheckedFamily::Final)?,
            body_ir: Some(frame.frame),
        });
    }
    Ok(selected)
}

/// Native text keeps its checked ABI on the item and its source text type on every expression result and binding.
/// Length, indexing, slicing, iteration and methods must never receive the native reference as source text storage.
#[test]
fn static_text_constant_reads_its_native_item() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"from rust::demo import GREETING, static_text

def shout() -> str:
    text = (((GREETING)))
    pair = (GREETING, (GREETING))
    assert pair[0] == pair[1]
    assert len(((GREETING))) == len(text)
    assert GREETING[0] == text[0]
    assert GREETING[0:2] == text[0:2]
    assert GREETING == text
    assert f"{GREETING}" == text
    for character in GREETING:
        assert len(character) == 1
    return (((GREETING))).upper() + text

def native_forward() -> str:
    direct = static_text(GREETING)
    grouped = static_text(((GREETING)))
    assert direct == grouped
    return grouped
"#;
    let module = greeting_module(source)?;
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "shout")
        .ok_or("missing shout body")?;
    let native = super::IncanType::Ref(Box::new(super::IncanType::RustInteropPath("str".into())));
    let text = super::IncanType::Primitive(super::IncanPrimitiveType::Str);
    let mut reads = 0;
    for statement in &body.block.stmts {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Constant(bir::Constant::RustItem(path, carrier))),
        } = &statement.kind
        {
            assert_eq!(path, "demo::GREETING");
            assert_eq!(*carrier, native);
            let local = place
                .local_id()
                .and_then(|local| body.locals.get(local.index()))
                .ok_or("missing text result")?;
            assert_eq!(
                local.ty, text,
                "native ABI escaped into source text result: {statement:?}"
            );
            reads += 1;
        }
    }
    assert_eq!(reads, 10, "{body:?}");
    let binding = body
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("text"))
        .ok_or("missing text binding")?;
    assert_eq!(binding.ty, text);
    let pair = body
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("pair"))
        .ok_or("missing text pair")?;
    assert_eq!(pair.ty, super::IncanType::Tuple(vec![text.clone(), text]));
    let forwarded = module
        .bodies
        .iter()
        .find(|body| body.name == "native_forward")
        .ok_or("missing native forward")?;
    verify_native_text_inputs(forwarded, &native)?;
    let rendered = format!("{:?}", module.bodies);
    assert!(!rendered.contains("unsupported"), "{rendered}");
    Ok(())
}

/// Native arguments retain a constant's checked ABI in a temporary that the ordinary native argument borrower can read,
/// including through grouping.
fn verify_native_text_inputs(body: &bir::Body, native: &super::IncanType) -> Result<(), Box<dyn std::error::Error>> {
    let mut constants = 0;
    for statement in &body.block.stmts {
        let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Constant(bir::Constant::RustItem(path, carrier))),
        } = &statement.kind
        else {
            continue;
        };
        assert_eq!(path, "demo::GREETING");
        assert_eq!(carrier, native);
        let local = place.local_id().ok_or("native constant has no argument storage")?;
        assert_eq!(
            &body
                .locals
                .get(local.index())
                .ok_or("missing native argument local")?
                .ty,
            native
        );
        assert!(
            body.block.stmts.iter().any(|statement| matches!(
                &statement.kind,
                bir::StatementKind::Call { args, .. } if args.iter().any(|argument| matches!(
                    argument.as_one(), Some(bir::Operand::Place(read)) if read.place.local_id() == Some(local)
                ))
            )),
            "native constant was not forwarded through its ABI-typed temporary: {body:?}"
        );
        constants += 1;
    }
    assert_eq!(
        constants, 2,
        "native forwarding lost a constant's checked ABI: {body:?}"
    );
    Ok(())
}

/// An unannotated `mut` local first bound to a Rust `&'static str` constant owns its text, as an annotated `str` local
/// does, so a later Incan text constant fits its storage.
#[test]
fn rebound_static_text_constant_local_owns_its_text() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import GREETING\n\nconst LOCAL: str = \"local\"\n\ndef pick(flag: bool) -> str:\n    mut text = GREETING\n    if flag:\n        text = LOCAL\n    return text\n";
    let module = greeting_module(source)?;
    let pick = module
        .bodies
        .iter()
        .find(|body| body.name == "pick")
        .ok_or("missing pick body")?;
    let text = pick
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("text"))
        .ok_or("missing text local")?;
    assert_eq!(
        text.ty,
        super::IncanType::Primitive(super::IncanPrimitiveType::Str),
        "{pick:?}"
    );
    let rendered = format!("{:?}", module.bodies);
    assert!(rendered.contains("RustItem(\"demo::GREETING\""), "{rendered}");
    assert!(!rendered.contains("unsupported"), "{rendered}");
    Ok(())
}

/// The Body IR module of `source`, checked against a crate with a `&'static str` constant and a function that forwards
/// an input with that same static text ABI.
fn greeting_module(source: &str) -> Result<bir::BodyIrModule, Box<dyn std::error::Error>> {
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::GREETING".to_owned(),
            RustItemMetadata {
                canonical_path: "demo::GREETING".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Constant {
                    type_display: "&'static str".into(),
                },
            },
        )]),
    );
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::static_text".into(),
            RustItemMetadata {
                canonical_path: "demo::static_text".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: vec![RustParam {
                        name: Some("text".into()),
                        type_display: "&'static str".into(),
                    }],
                    return_type: "&'static str".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    Ok(super::build_module_seed(&program, &[], &facts, &context))
}

/// A non-generic Rust function's byte-buffer result is Incan bytes: it compares with bytes and returns as bytes.
#[test]
fn byte_buffer_result_is_incan_bytes_in_body_ir() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import encode\n\ndef run() -> Result[bytes, str]:\n    value = encode()?\n    if value == b\"x\":\n        return Ok(b\"\")\n    return Ok(value)\n";
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::encode".to_owned(),
            RustItemMetadata {
                canonical_path: "demo::encode".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: Vec::new(),
                    return_type: "std::result::Result<std::vec::Vec<u8>, std::string::String>".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = super::build_module_seed(&program, &[], &facts, &context);
    let rendered = format!("{:?}", module.bodies);
    assert!(rendered.contains("demo::encode"), "{rendered}");
    assert!(!rendered.contains("unsupported"), "{rendered}");
    Ok(())
}

/// A `mut` text local first bound to a Rust `&'static str` constant owns its text, so a later Incan text constant
/// can replace it (Oven's `mut profile = CHECKER_PROFILE` then `profile = LOWERING_PROFILE`; lowering refused a
/// local left in the constant's native `&str` storage).
#[test]
fn mut_text_local_from_static_text_constant_owns_its_text() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import GREETING\n\nconst LOCAL_PROFILE: str = \"local\"\n\ndef pick(flag: bool) -> str:\n    mut profile = GREETING\n    if flag:\n        profile = LOCAL_PROFILE\n    return profile\n";
    let mut loaves = LoafIndex::default();
    loaves.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::GREETING".to_owned(),
            RustItemMetadata {
                canonical_path: "demo::GREETING".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Constant {
                    type_display: "&'static str".into(),
                },
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = super::build_module_seed(&program, &[], &facts, &context);
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "pick")
        .ok_or("missing body")?;
    let profile = body
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("profile"))
        .ok_or("missing local")?;
    assert_eq!(
        profile.ty,
        incan_semantics_core::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str),
        "{body:?}"
    );
    Ok(())
}

/// A source derive delegates a foreign field's default and retains a type token's represented type.
fn derived_fields_keep_native_defaults() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::demo import Seed\n\n@derive(Default)\nmodel Holder:\n    seed: Seed\n    token: Type[int]\n\ndef build() -> Holder:\n    return Holder.default()\n";
    let directory = tempfile::tempdir()?;
    let mut loaves = crate::typechecker::diagnostic_types_tests::published_prelude::published_prelude(
        "pub trait Default:\n    def default() -> Self: ...\n",
        "derives.copying",
        directory.path(),
    )?;
    let implementations = ["core::default::Default", "core::clone::Clone", "core::fmt::Debug"]
        .map(|path| {
            incan_lang::interop::RustImplTemplate {
                path: path.into(),
                self_type: "demo::Seed".into(),
                definition: None,
                predicate_evidence: None,
                mutable_reference: false,
                type_params: Vec::new(),
                const_params: Vec::new(),
                type_arguments: Vec::new(),
                bounds: Vec::new(),
                associated_type_bindings: Vec::new(),
            }
            .into()
        })
        .to_vec();
    Arc::get_mut(&mut loaves)
        .ok_or("default fixture lost its unique Loaf index")?
        .add_rust_facts(
            &Default::default(),
            BTreeMap::from([(
                "demo::Seed".into(),
                RustItemMetadata {
                    canonical_path: "demo::Seed".into(),
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Type(RustTypeInfo {
                        implemented_traits: implementations,
                        ..RustTypeInfo::default()
                    }),
                },
            )]),
        );
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    // The driver places held opaque owners in their native namespace before planning.
    let mut modules = vec![module];
    let opaque = bir::held_rust_items(&modules);
    for declaration in opaque {
        let owner = bir::native_nominal_module(&declaration.canonical).ok_or("native default has no owner")?;
        let mut native = bir::BodyIrModule::declarations_only(owner);
        native.nominal_declarations.push(declaration);
        modules.push(native);
    }
    let inputs = incan_lowering::SourceInputs {
        sources: std::iter::once(source.to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        files: std::iter::once("app.incn".to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        ..Default::default()
    };
    let result = incan_lowering::unit_plan(
        &modules,
        &inputs,
        0,
        "library",
        &mut Vec::new(),
        &mut incan_lowering::PlanAdmissions::default(),
    )?;
    let incan_lowering::UnitPlanning::Complete(Some(plan)) = result else {
        return Err("missing derived native default plan".into());
    };
    let rendered = format!("{:?}", plan.functions);
    assert!(rendered.contains("core::default::Default::default"), "{rendered}");
    assert!(rendered.contains("TypeToken([Int])"), "{rendered}");
    Ok(())
}
