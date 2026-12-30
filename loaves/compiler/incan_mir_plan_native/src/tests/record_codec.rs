//! Complete native-interface round trips include SDK layouts and selected entries, not only function instructions.

use super::support::{block, empty_function, place_at};
use crate::body::{Callee, CalleeKind, Parameter, Projection, Terminator, TerminatorKind, Unwind};
use crate::nominal::{NominalKind, ProductNominal};
use crate::plan::{
    Carrier, EnumDeclaration, EnumVariant, ExternalFunction, GenericEnumDeclaration, GenericEnumVariant,
    GenericLayoutField, GenericLayoutType, GenericModelDeclaration, ModelDeclaration, OpenForwarder, OpenOwner,
    OpenParameter, Plan, PlanExport, StaticCell,
};
use crate::record_types::{CheckedPrimitiveType, CheckedType};
use crate::records::codec::{decode_record_plan, encode_record_plan};
use crate::records::function::{decode_product, encode_product, product_nominals};
use crate::records::plan_function::LoweringDemands;
use crate::records::unit_interface::UnitTable;
use crate::types::{ListLeaf, PlanType, TupleElement, source_span};
use crate::wire::read_wire;
use incan_lang::lang::derives::{self, DeriveId};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

/// Generator and call-only callback targets retain their distinct signatures through the shared function codec.
#[test]
fn generator_calls_round_trip_with_other_revised_targets() -> Result<(), String> {
    let span = source_span("generator_calls.incn", 1, 1);
    let mut function = empty_function("main", PlanType::Unit, &span);
    for ty in [
        PlanType::LendingClosure(vec![PlanType::Unit]),
        PlanType::LendingClosureRef(vec![PlanType::Unit]),
        PlanType::BorrowingClosureOnce(vec![PlanType::Unit]),
    ] {
        function.locals.push(crate::Local { ty, span: span.clone() });
    }
    for (send, sync) in [(false, false), (true, false), (false, true), (true, true)] {
        function.locals.push(crate::Local {
            ty: PlanType::NativeClosureOnce(vec![PlanType::Model(4, "Item".into()), PlanType::Unit], send, sync),
            span: span.clone(),
        });
    }
    let leaf = ListLeaf::Model(4, "Item".into());
    for kind in [
        CalleeKind::SpawnGenerator("items".into(), leaf.clone(), 2),
        CalleeKind::YieldGenerator(leaf.clone(), 2),
        CalleeKind::CollectGenerator(leaf, 2),
        CalleeKind::CallExclusiveClosure(vec![PlanType::Unit]),
        CalleeKind::CallLendingClosure(vec![PlanType::Unit]),
        CalleeKind::CallBorrowingClosureOnce(vec![PlanType::Unit]),
        CalleeKind::CallNativeClosureOnce(vec![PlanType::Unit], false, false),
        CalleeKind::CallNativeClosureOnce(vec![PlanType::Unit], true, false),
        CalleeKind::CallNativeClosureOnce(vec![PlanType::Unit], false, true),
        CalleeKind::CallNativeClosureOnce(vec![PlanType::Unit], true, true),
        CalleeKind::CloneModel(4, "Item".into()),
    ] {
        let call = TerminatorKind::Call(
            Callee {
                kind,
                span: span.clone(),
            },
            Vec::new(),
            place_at(0, Projection::Whole, &span),
            0,
            Unwind::Continue,
        );
        function.blocks.push(block(
            Vec::new(),
            Terminator {
                kind: call,
                span: span.clone(),
            },
            &span,
        ));
    }
    let names = [ProductNominal {
        kind: NominalKind::Model,
        identity: "Item".into(),
        digest: "checked Item".into(),
    }];
    let references = product_nominals(&function, &[], &[])?;
    assert_eq!(references.len(), 1);
    assert_eq!(references[0].index, 4);
    let product = encode_product(&function, &[], &names, &[])?;
    assert!(decode_product(&product, &references)?.0 == function);

    let first = crate::FunctionSlot::from(function);
    let mut second = first.clone();
    let body = second.make_mut();
    body.name = "body".into();
    let TerminatorKind::Call(callee, ..) = &mut body.blocks.last_mut().ok_or("missing cloned model")?.terminator.kind
    else {
        return Err("missing clone call".into());
    };
    callee.kind = CalleeKind::CloneModel(4, "SecondName".into());
    let expected = [first, second];
    let members: Vec<_> = expected.iter().enumerate().collect();
    let stored = crate::encode_interface_module(&members)?;
    let prefix = b"incan.native-plan-module/3\0";
    let compressed = stored
        .strip_prefix(prefix)
        .ok_or("unexpected positioned module version")?;
    let raw = snap::raw::Decoder::new()
        .decompress_vec(compressed)
        .map_err(|error| error.to_string())?;
    let path = span.file.as_str().as_bytes();
    assert_eq!(raw.windows(path.len()).filter(|window| *window == path).count(), 1);
    let restored = crate::decode_interface_module(&stored)?;
    assert!(restored == expected);
    assert!(restored[0].span.file.shares(&restored[1].span.file));

    let old_header = [b"incan.native-plan-module/2\0".as_slice(), compressed].concat();
    assert!(crate::decode_interface_module(&old_header).is_err());

    // Keep distinct module digests for original values, stored protocol members, and callable aggregates.
    let mut digests: Vec<Vec<u8>> = Vec::new();
    for ty in [
        PlanType::List(ListLeaf::Int, 1),
        PlanType::HashedIterator(vec![PlanType::Int]),
        PlanType::List(ListLeaf::Closure(vec![PlanType::Unit]), 1),
    ] {
        let mut frame = empty_function("select_profile", PlanType::Unit, &span);
        frame.locals.push(crate::Local { ty, span: span.clone() });
        let slot = crate::FunctionSlot::from(frame);
        let encoded = crate::encode_interface_module(&[(0, &slot)])?;
        let compressed = encoded.strip_prefix(prefix).ok_or("missing positioned module prefix")?;
        let raw = snap::raw::Decoder::new()
            .decompress_vec(compressed)
            .map_err(|error| error.to_string())?;
        let digest = raw.get(..32).ok_or("missing positioned module digest")?;
        assert!(!digests.iter().any(|previous| previous.as_slice() == digest));
        digests.push(digest.to_vec());
        assert!(crate::decode_interface_module(&encoded)? == [slot]);
    }
    Ok(())
}

/// Keep zip's two checked layouts shared by its owner and borrow carriers through Plan assembly.
#[test]
fn zip_carriers_share_their_checked_elements() -> Result<(), String> {
    let left = crate::ZipElement::from(TupleElement::Int);
    let right = crate::ZipElement::from(TupleElement::Dict(ListLeaf::Str, ListLeaf::Int));
    let owned = PlanType::ZipIterator(left.clone(), right.clone());
    let shared = PlanType::ZipIteratorRef(left.clone(), right.clone());
    let exclusive = PlanType::ZipIteratorMutRef(left, right);
    let (
        PlanType::ZipIterator(owned_left, owned_right),
        PlanType::ZipIteratorRef(shared_left, shared_right),
        PlanType::ZipIteratorMutRef(exclusive_left, exclusive_right),
    ) = (&owned, &shared, &exclusive)
    else {
        return Err("missing checked zip carriers".into());
    };
    assert!(std::ptr::eq(&**owned_left, &**shared_left));
    assert!(std::ptr::eq(&**owned_right, &**exclusive_right));
    assert!(std::ptr::eq(&**shared_right, &**exclusive_right));
    assert!(std::ptr::eq(&**exclusive_left, &**owned_left));

    let span = source_span("zip_carriers.incn", 1, 1);
    let functions = vec![
        empty_function("owned_zip", owned, &span),
        empty_function("shared_zip", shared, &span),
        empty_function("exclusive_zip", exclusive, &span),
    ];
    let plan = Plan::new(Vec::new(), Vec::new(), functions, Vec::new(), span);
    let restored = decode_record_plan(&encode_record_plan(&plan)?)?;
    assert_eq!(restored.functions.len(), 3);
    assert!(restored == plan);
    Ok(())
}

/// Concrete collection fields, uninhabited aggregate slots and typed enum witnesses survive the complete-plan check.
#[test]
fn complete_plan_round_trip() -> Result<(), String> {
    let span = source_span("sdk_layout.incn", 4, 2);
    let function = empty_function("main", PlanType::Unit, &span);
    let mut plan = Plan::new(Vec::new(), Vec::new(), vec![function], Vec::new(), span.clone());
    plan.programs = vec!["main".to_owned()];
    let mut model = ModelDeclaration::new(
        "SDKRecord".to_owned(),
        true,
        vec![Parameter {
            name: "ids".to_owned(),
            ty: PlanType::List(ListLeaf::Int, 1),
            span: span.clone(),
        }],
        vec![true],
        vec![derives::as_str(DeriveId::Clone).to_owned()],
        span.clone(),
    );
    model.source_name = "SDKRecord".to_owned();
    model.library_item = "sdk::SDKRecord".to_owned();
    plan.models.push(model);
    let mut optional = EnumDeclaration::new(
        "OptionalText".to_owned(),
        false,
        vec![
            EnumVariant {
                name: "None".to_owned(),
                fields: Vec::new(),
            },
            EnumVariant {
                name: "Some".to_owned(),
                fields: vec![PlanType::String],
            },
        ],
        Vec::new(),
        span.clone(),
    );
    optional.carrier = Carrier::Option;
    optional.semantic_key = Some(CheckedType::Generic(
        "Option".to_owned(),
        vec![CheckedType::Primitive(CheckedPrimitiveType::Str)],
    ));
    plan.enums.push(optional);
    assert!(decode_record_plan(&encode_record_plan(&plan)?)? == plan);

    // Exercise each aggregate extension alone and together with earlier alternatives in the same model row.
    let empty_list = PlanType::List(ListLeaf::Never, 1);
    let tuple = PlanType::Tuple(vec![TupleElement::Int, TupleElement::Never]);
    let nested = PlanType::Tuple(vec![TupleElement::List(ListLeaf::Never, 1), TupleElement::Never]);
    let shared = TupleElement::Closure(vec![PlanType::Int, PlanType::Int]);
    let exclusive = TupleElement::ExclusiveClosure(vec![PlanType::Unit]);
    let callable_tuple = PlanType::Tuple(vec![shared.clone(), exclusive]);
    let mixed = PlanType::Tuple(vec![
        TupleElement::Never,
        TupleElement::List(ListLeaf::Never, 1),
        shared,
    ]);
    let shared_list = PlanType::List(ListLeaf::Closure(vec![PlanType::Int, PlanType::Int]), 1);
    let exclusive_list = PlanType::List(ListLeaf::ExclusiveClosure(vec![PlanType::Unit]), 1);
    for ty in [
        empty_list,
        tuple,
        nested,
        callable_tuple,
        mixed,
        shared_list,
        exclusive_list,
    ] {
        plan.models[0].fields[0].ty = ty;
        assert!(decode_record_plan(&encode_record_plan(&plan)?)? == plan);
    }

    plan.tests.push("main".to_owned());
    assert!(decode_record_plan(&encode_record_plan(&plan)?)? == plan);
    Ok(())
}

/// Retain ordered export names and paths while discarding the producer's checked binding.
fn check_authored_export(plan: &mut Plan) -> Result<(), String> {
    let mut retained = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), plan.span.clone());
    let table = UnitTable::Exports;
    let original = table.encode(plan, &mut retained)?;
    let whole_original = encode_record_plan(plan)?;
    plan.exports[0].declaration = Some(CanonicalSymbolId::module_declaration(
        vec!["native_tables".to_owned()],
        "Provider",
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 10),
    ));
    assert_eq!(table.encode(plan, &mut retained)?, original);
    assert!(retained.exports[0].declaration.is_none());
    assert!(table.agrees(plan, &retained));
    let whole_bound = encode_record_plan(plan)?;
    assert_eq!(whole_bound, whole_original);
    let decoded = decode_record_plan(&whole_bound)?;
    assert!(decoded.exports == retained.exports);

    // ---- Changed persisted facts ----
    retained.exports[0].name.push('2');
    assert!(!table.agrees(plan, &retained));
    retained.exports[0].name.pop();
    retained.exports[0].path.push('2');
    assert!(!table.agrees(plan, &retained));
    retained.exports[0].path.pop();
    retained.exports.swap(0, 1);
    assert!(!table.agrees(plan, &retained));
    retained.exports.swap(0, 1);
    retained.exports.pop();
    assert!(!table.agrees(plan, &retained));
    plan.exports[0].declaration = None;
    Ok(())
}

/// Keep computed storage and its slot references, library names and generic declarations, and test registration.
#[test]
fn complete_native_inventory() -> Result<(), String> {
    check_frame_request_admission()?;
    let span = source_span("native_tables.incn", 12, 8);
    let mut initialize = empty_function("initialize", PlanType::String, &span);
    for kind in [
        CalleeKind::StaticLoad(4),
        CalleeKind::ModuleInitialized(4),
        CalleeKind::ModuleComplete(4),
        CalleeKind::FieldMetadata(0, 0),
        CalleeKind::InstallPanicHook(vec![PlanType::Unit]),
    ] {
        initialize.blocks.push(block(
            Vec::new(),
            Terminator {
                kind: TerminatorKind::Call(
                    Callee {
                        kind,
                        span: span.clone(),
                    },
                    Vec::new(),
                    place_at(0, Projection::Whole, &span),
                    0,
                    Unwind::Continue,
                ),
                span: span.clone(),
            },
            &span,
        ));
    }
    let test = empty_function("test_storage", PlanType::Unit, &span);
    let mut plan = Plan::new(Vec::new(), Vec::new(), vec![initialize, test], Vec::new(), span.clone());
    plan.models.push(ModelDeclaration::new(
        "MetadataOwner".to_owned(),
        true,
        vec![Parameter {
            name: "value".to_owned(),
            ty: PlanType::String,
            span: span.clone(),
        }],
        vec![true],
        Vec::new(),
        span.clone(),
    ));
    plan.statics.push(StaticCell {
        slot: 4,
        ty: PlanType::String,
        initializer: "initialize".to_owned(),
        span: span.clone(),
        module_completion: true,
    });
    plan.exports = vec![
        PlanExport {
            declaration: None,
            name: "Published".to_owned(),
            path: "crate::Provider".to_owned(),
        },
        PlanExport {
            declaration: None,
            name: "Imported".to_owned(),
            path: "::dependency::Name".to_owned(),
        },
    ];
    check_authored_export(&mut plan)?;
    plan.tests.push("test_storage".to_owned());
    add_generic_native_inventory(&mut plan, span);
    assert!(decode_record_plan(&encode_record_plan(&plan)?)? == plan);
    let mut retained = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), plan.span.clone());
    for &table in UnitTable::ALL {
        let bytes = table.encode(&plan, &mut retained)?;
        assert!(table.agrees(&plan, &retained));
        assert!(table.encode(&plan, &mut retained)? == bytes);
    }
    let members: Vec<_> = plan.functions.iter().enumerate().collect();
    let module = crate::encode_interface_module(&members)?;
    assert_eq!(module, crate::encode_interface_module(&members)?);
    assert!(crate::decode_interface_module(&module[..module.len() - 1]).is_err());
    retained.functions = crate::decode_interface_module(&module)?;
    assert!(retained == plan);
    Ok(())
}

/// Each typed frame-request root admits its input once, including callers carrying no declared-content rows.
fn check_frame_request_admission() -> Result<(), String> {
    crate::records::frame_requests::check_malformed_closures()?;
    use crate::{
        CallableDefaultInstanceRecord, CallableDefaultSourceRecord, DeclaredContentRecord,
        DeclaredContentSupplierRecord, FrameRequestRecord, decode_frame_request, encode_callable_default_instance,
        encode_declared_content_native, encode_declared_content_supplier, encode_instance_request,
    };

    let int = CheckedType::Primitive(CheckedPrimitiveType::Int);
    let ordinary = encode_instance_request("generic", std::slice::from_ref(&int), &[], false)?;
    let specialized = encode_callable_default_instance(CallableDefaultInstanceRecord {
        declaration: "generic".into(),
        arguments: vec![int],
        owned_callable_slots: Vec::new(),
        original_callable: false,
        default_sources: vec![CallableDefaultSourceRecord {
            slot: 0,
            supplier: "supplier".into(),
            supplier_type_arguments: Vec::new(),
            omitted: vec![1],
            witness: "source".into(),
            provider_item: None,
        }],
    })?;
    let supplier = encode_declared_content_supplier(DeclaredContentSupplierRecord {
        kind: "default".into(),
        name: "supplier|with|delimiters".into(),
        closing: "closed".into(),
        slot: 1,
        witness: "source".into(),
        shape: None,
    })?;
    let native = encode_declared_content_native("effective")?;
    for (kind, encoded) in [(0, ordinary), (1, specialized), (2, supplier), (3, native)] {
        crate::wire::take_family_input_copies();
        let record = decode_frame_request(&encoded)?;
        assert_eq!(crate::wire::take_family_input_copies(), (1, encoded.len()));
        match (kind, record) {
            (
                0,
                FrameRequestRecord::Instance {
                    declaration, arguments, ..
                },
            ) => {
                assert_eq!(declaration, "generic");
                assert_eq!(arguments.len(), 1);
            }
            (1, FrameRequestRecord::CallableDefault(record)) => {
                assert_eq!(record.declaration, "generic");
                assert_eq!(record.default_sources.len(), 1);
            }
            (2, FrameRequestRecord::DeclaredContent(DeclaredContentRecord::Supplier(record))) => {
                assert_eq!(record.name, "supplier|with|delimiters");
                assert_eq!(record.slot, 1);
            }
            (3, FrameRequestRecord::DeclaredContent(DeclaredContentRecord::Native(witness))) => {
                assert_eq!(witness, "effective");
            }
            _ => return Err("frame request selected another typed root".into()),
        }
    }
    Ok(())
}

/// Attach generic layout declarations that the unit-table and whole-Plan readers must both preserve.
fn add_generic_native_inventory(plan: &mut Plan, span: crate::SourceSpan) {
    let parameter = GenericLayoutType::Parameter("T".to_owned());
    let applied = GenericLayoutType::Applied("Provider".to_owned(), vec![parameter.clone()]);
    let signature = GenericLayoutType::FunctionPointer(vec![
        GenericLayoutType::SharedReference(Box::new(parameter.clone())),
        GenericLayoutType::Concrete(PlanType::Bool),
    ]);
    plan.generic_models.push(GenericModelDeclaration {
        name: "Provider".to_owned(),
        source_name: "PublicProvider".to_owned(),
        parameters: vec!["T".to_owned()],
        fields: vec![
            GenericLayoutField {
                name: "payload".to_owned(),
                ty: parameter.clone(),
                public: true,
            },
            GenericLayoutField {
                name: "check".to_owned(),
                ty: signature,
                public: false,
            },
            GenericLayoutField {
                name: "transform".to_owned(),
                ty: GenericLayoutType::CallableView(vec![parameter], true),
                public: true,
            },
        ],
        derives: vec![derives::as_str(DeriveId::Clone).to_owned()],
        span: span.clone(),
    });
    plan.generic_enums.push(GenericEnumDeclaration {
        name: "Payload".to_owned(),
        parameters: vec!["T".to_owned()],
        variants: vec![
            GenericEnumVariant {
                name: "Empty".to_owned(),
                fields: Vec::new(),
            },
            GenericEnumVariant {
                name: "Pair".to_owned(),
                fields: vec![GenericLayoutType::Tuple(vec![applied])],
            },
        ],
        derives: Vec::new(),
        span,
    });
}

/// A keyed product owns its own demand. The interface independently holds the resolved runtime inventory.
#[test]
fn whole_plan_keeps_its_own_runtime_inventory() -> Result<(), String> {
    let span = source_span("keyed_products.incn", 1, 1);
    let first = empty_function("first", PlanType::Unit, &span);
    let second = empty_function("second", PlanType::Unit, &span);
    let runtime = ExternalFunction {
        loan_contract: Default::default(),
        path: "incan_native_runtime::println_text".to_owned(),
        type_arguments: Vec::new(),
        parameters: vec![PlanType::String],
        return_type: PlanType::Unit,
        span: span.clone(),
    };
    // A runtime signature projected out of a product must retain the aggregate's scope for its Never alternative.
    let mut scoped = runtime.clone();
    scoped.parameters = vec![PlanType::List(ListLeaf::Never, 1)];
    scoped.return_type = PlanType::Never;
    let scoped_product = encode_product(&second, &[scoped], &[], &[])?;
    let mut demands = LoweringDemands::new();
    let demand = demands.encode(&[], &scoped_product)?;
    assert_eq!(demands.encode(&[], &scoped_product)?, demand);

    let second_runtime = vec![runtime];
    let keyed = vec![
        encode_product(&first, &[], &[], &[])?,
        encode_product(&second, &second_runtime, &[], &[])?,
    ];
    let plan = Plan::new(Vec::new(), Vec::new(), vec![first, second], second_runtime, span);
    let encoded = encode_record_plan(&plan)?;
    assert!(encoded.starts_with(b"CRMB"));
    assert!(keyed[0].starts_with(b"CRMB") && keyed[1].starts_with(b"CRMB"));
    assert!(decode_record_plan(&encoded)? == plan);
    assert_eq!(decode_product(&keyed[1], &[])?.1, plan.externals);
    let schema = &crate::records::wire_schema::STORED_PRODUCT_SCHEMA;
    assert!(
        read_wire(&keyed[0], b"mirpln\x00", schema).is_err(),
        "a function product was accepted under the unit plan selector"
    );
    Ok(())
}

/// An open method keeps the by-value method that Rust callers see, with or without documented defaults.
#[test]
fn an_open_method_keeps_its_by_value_method() -> Result<(), String> {
    let span = source_span("open_methods.incn", 1, 1);
    for (default_docs, forwarder) in [
        (Vec::new(), None),
        (vec!["`count` defaults to 1.".to_owned()], None),
        (
            Vec::new(),
            Some(OpenForwarder {
                method: "get".to_owned(),
                owned: vec![1],
            }),
        ),
        (
            vec!["`count` defaults to 1.".to_owned()],
            Some(OpenForwarder {
                method: "get".to_owned(),
                owned: vec![1, 2],
            }),
        ),
    ] {
        let mut function = empty_function("__incan_open_get", PlanType::Unit, &span);
        function.open_parameters = vec![OpenParameter {
            name: "T".to_owned(),
            bounds: Vec::new(),
        }];
        function.open_owner = Some(OpenOwner {
            item: "Shelf".to_owned(),
            method: "__incan_open_get".to_owned(),
            binders: 1,
            receiver: true,
            public: forwarder.is_none(),
            default_docs,
            forwarder,
        });
        let plan = Plan::new(Vec::new(), Vec::new(), vec![function], Vec::new(), span.clone());
        assert!(decode_record_plan(&encode_record_plan(&plan)?)? == plan);
    }
    Ok(())
}

/// A decoded list holds exactly its items: a restored product a resident worker keeps carries no spare capacity from
/// growing its vectors while it was read.
#[test]
fn a_decoded_list_holds_exactly_its_items() -> Result<(), String> {
    use crate::wire::{Wire, read_list};
    for count in [0_usize, 1, 5, 17, 1000] {
        let list = Wire::List((0_i128..).take(count).map(Wire::Signed).collect());
        let read = read_list(&list, |item| match item {
            Wire::Signed(value) => Ok(*value),
            _ => Err("not a signed value".to_owned()),
        })?;
        assert_eq!(read.len(), count);
        assert_eq!(read.capacity(), count, "a list of {count} items kept spare capacity");
    }
    let refused = read_list(
        &Wire::List(vec![Wire::Signed(1), Wire::Boolean(true)]),
        |item| match item {
            Wire::Signed(value) => Ok(*value),
            _ => Err("not a signed value".to_owned()),
        },
    );
    assert_eq!(refused.err().as_deref(), Some("not a signed value"));
    Ok(())
}
