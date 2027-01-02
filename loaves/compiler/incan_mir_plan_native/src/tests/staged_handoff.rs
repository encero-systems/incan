//! Complete current native invocation controls carried by the existing function product case.

use super::support::{assign_at, block, place_at};
use crate::body::{
    BinaryOp, Callee, CalleeKind, Constant, FrozenValue, Operand, OperandKind, Projection, RvalueKind, Terminator,
    TerminatorKind, UnaryOp, Unwind,
};
use crate::plan::{
    AttributeArgument, AttributeValue, ExternalFunction, ExternalLoanContract, Function, GenericLayoutType,
    GenericLoan, NativeAttribute, OpenBound, OpenForwarder, OpenOwner, OpenParameter,
};
use crate::record_types::{
    CanonicalSymbolId, DeclarationKind, HirSourceSpan, PackageIdentity, SymbolNamespace, SymbolOrigin,
};
use crate::records::native_handoff_fields::{
    decode_staged_native_product, encode_staged_native_product, restore_native_generic_layout_type,
};
use crate::types::{PlanType, SourceSpan};

/// Include the checked trait identity absent from the older bounded scalar carrier codec.
fn native_type() -> PlanType {
    PlanType::Trait(
        CanonicalSymbolId {
            namespace: SymbolNamespace::Member,
            origin: SymbolOrigin::Package(
                PackageIdentity {
                    name: "staged".into(),
                    version: "2.3.4".into(),
                },
                vec!["traits".into()],
            ),
            declaration_name: "Bound".into(),
            kind: DeclarationKind::Trait,
            scope_discriminant: Some(5),
            declaration_span: HirSourceSpan {
                file: "staged.incn".into(),
                start: 3,
                end: 9,
                expansion: Some(vec![17; 32]),
            },
        }
        .into(),
    )
}

/// A nonempty nested operand whose native carrier and authored position must survive admission.
fn operand(span: &SourceSpan) -> Operand {
    Operand {
        kind: OperandKind::Literal(Constant::Numeric("17".into(), native_type())),
        span: span.clone(),
    }
}

/// Keep a foreign signature's physical authority distinct from its source-facing name.
fn foreign() -> crate::ForeignFunction {
    crate::ForeignFunction {
        name: "foreign_name".into(),
        symbol: "symbol_name".into(),
        library: "native_library".into(),
        parameters: vec![native_type()],
        return_type: PlanType::Unit,
        clove: "clove_name".into(),
        configuration: "configuration_name".into(),
        framework: true,
    }
}

/// One selected immutable reflection closure with optional and repeated authored facts.
fn shape() -> crate::shape_metadata::StoredShape {
    crate::shape_metadata::StoredShape {
        root: crate::shape_metadata::ShapeDeclaration {
            name: "Root".into(),
            identity: Some(vec![1, 2, 3, 4, 5, 6]),
            renamed_from: vec!["Earlier".into()],
            renamed_from_lifecycle: Some(crate::FieldLifecycle {
                since: Some("1".into()),
                retire_in: Some("3".into()),
                message: Some("message".into()),
                by: Some("author".into()),
                issue: Some("issue".into()),
            }),
            selector: Some("root".into()),
            spelling: Some(0),
            reaches: Vec::new(),
            fields: vec![crate::FieldMetadata {
                name: "value".into(),
                record_identity: vec![6, 5, 4, 3, 2, 1],
                record_canonical: true,
                renamed_from: vec!["before".into()],
                renamed_from_lifecycle: None,
                position: 2,
                default_is_empty: false,
                stored_type: Some("int".into()),
                stored_identity_absence: None,
                alias: Some("alias".into()),
                description: Some("prose".into()),
                type_name: "int".into(),
                has_default: true,
            }],
            variants: Vec::new(),
            identity_absence: None,
        },
        declarations: Vec::new(),
        spelling_graph: vec![crate::ShapeTextNode {
            key: "Root".into(),
            value: crate::ShapeText::Text("Root".into()),
        }],
    }
}

/// Round-trip complete native declaration and executable alternatives without adding another test case.
pub(super) fn qualify(base: &Function) -> Result<(), String> {
    let mut function = base.clone();
    let span = &function.span.clone();

    // ---- Declaration: every invocation field absent from scalar products carries distinct facts. ----
    function.is_async = true;
    function.future_callee = Some(Callee {
        kind: CalleeKind::FutureMethod("native::future".into(), vec![native_type()]),
        span: span.clone(),
    });
    function.parameters.push(crate::Parameter {
        name: "input".into(),
        ty: native_type(),
        span: span.clone(),
    });
    function.return_type = native_type();
    function.signature_lifetimes = vec![vec!["loan".into()], vec!["result".into()]];
    function.generic_loans = vec![GenericLoan {
        slot: 2,
        path: vec![1, 3],
        parameter: 4,
        ty: native_type(),
    }];
    function.retained_result_source = 2;
    function.open_parameters = vec![OpenParameter {
        name: "T".into(),
        bounds: vec![OpenBound {
            path: "native::Bound".into(),
            arguments: open_types(span),
        }],
    }];
    function.open_owner = Some(OpenOwner {
        item: "Owner".into(),
        method: "method".into(),
        binders: 2,
        receiver: true,
        public: false,
        default_docs: vec!["default".into()],
        forwarder: Some(OpenForwarder {
            method: "forward".into(),
            owned: vec![0, 2],
        }),
    });
    function.attributes = vec![NativeAttribute {
        path: "native::attribute".into(),
        arguments: attribute_values(span)
            .into_iter()
            .enumerate()
            .map(|(index, value)| AttributeArgument {
                name: format!("argument_{index}"),
                value,
            })
            .collect(),
    }];

    // ---- Executable facts: each complete alternative crosses the declared current model. ----
    for value in rvalues(span) {
        function.blocks[0]
            .statements
            .push(assign_at(0, Projection::Whole, value, span));
    }
    for projection in projections(span) {
        function.blocks[0]
            .statements
            .push(assign_at(0, projection, RvalueKind::Use(operand(span)), span));
    }
    for value in constants(span) {
        function.blocks[0].statements.push(assign_at(
            0,
            Projection::Whole,
            RvalueKind::Use(Operand {
                kind: OperandKind::Literal(value),
                span: span.clone(),
            }),
            span,
        ));
    }
    for operation in binary_operations(span) {
        function.blocks[0].statements.push(assign_at(
            0,
            Projection::Whole,
            RvalueKind::Binary(operation, operand(span), operand(span)),
            span,
        ));
    }
    for operation in unary_operations(span) {
        function.blocks[0].statements.push(assign_at(
            0,
            Projection::Whole,
            RvalueKind::Unary(operation, operand(span)),
            span,
        ));
    }
    function.blocks[0].statements.push(crate::Statement {
        kind: crate::StatementKind::StorageLive(2),
        span: span.clone(),
    });
    function.blocks[0].statements.push(crate::Statement {
        kind: crate::StatementKind::StorageDead(3),
        span: span.clone(),
    });
    for kind in callees(span) {
        function.blocks.push(block(
            Vec::new(),
            Terminator {
                kind: TerminatorKind::Call(
                    Callee {
                        kind,
                        span: span.clone(),
                    },
                    vec![operand(span)],
                    place_at(0, Projection::Whole, span),
                    2,
                    Unwind::Terminate,
                ),
                span: span.clone(),
            },
            span,
        ));
    }
    for kind in exits(span) {
        function.blocks.push(block(
            Vec::new(),
            Terminator {
                kind,
                span: span.clone(),
            },
            span,
        ));
    }
    let externals = vec![ExternalFunction {
        loan_contract: ExternalLoanContract {
            container_payloads: vec![1, 3],
            result_source: Some(2),
        },
        path: "native::unrestricted_external_path".into(),
        type_arguments: vec![native_type()],
        parameters: vec![
            native_type(),
            PlanType::NativeClosureOnce(vec![PlanType::Unit], true, false),
        ],
        return_type: native_type(),
        span: span.clone(),
    }];

    // ---- Admission: exact facts and source sharing survive, while retired or damaged products do not. ----
    let mut shapes = crate::shape_authority::ShapeAuthorityBuilder::default();
    let bytes = encode_staged_native_product(&function, &externals, &mut shapes)?;
    let prepared = crate::records::native_handoff_fields::staged_dictionary_preparations();
    assert_eq!(prepared, 1);
    assert!(!bytes.starts_with(b"CRMB"));
    assert!(crate::staged_native_product_schema()?.starts_with(b"CRMB"));
    let authority = shapes.authority()?;
    assert_eq!(
        (
            authority.nodes().len(),
            authority.declarations().len(),
            authority.selections().len()
        ),
        (1, 1, 1)
    );
    assert!(decode_staged_native_product(bytes.clone(), &crate::shape_authority::ShapeAuthority::default()).is_err());
    let (restored, restored_externals) = decode_staged_native_product(bytes.clone(), authority)?;
    assert!(
        restored == function && restored_externals == externals,
        "staged native facts changed on admission"
    );
    assert!(restored.span.file.shares(&restored.locals[0].span.file));
    assert_eq!(
        encode_staged_native_product(&restored, &restored_externals, &mut shapes)?,
        bytes
    );
    let placed_bytes = encode_staged_native_product(&function, &[], &mut shapes)?;
    let (placed, empty) = decode_staged_native_product(placed_bytes, shapes.authority()?)?;
    assert!(placed == function && empty.is_empty());
    let earlier = postcard::to_allocvec(&(&function, &externals)).map_err(|why| why.to_string())?;
    assert!(decode_staged_native_product(earlier, shapes.authority()?).is_err());
    assert!(decode_staged_native_product(bytes[..bytes.len() - 1].to_vec(), shapes.authority()?).is_err());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(decode_staged_native_product(trailing, shapes.authority()?).is_err());
    assert!(decode_staged_native_product(crate::staged_native_product_schema()?, shapes.authority()?).is_err());
    assert_eq!(
        crate::records::native_handoff_fields::staged_dictionary_preparations(),
        prepared
    );
    assert!(
        restore_native_generic_layout_type(internal_models::NativeGenericLayoutType::SharedReference(Vec::new()))
            .is_err()
    );
    Ok(())
}

/// All current GenericLayoutType alternatives with nonempty nested fields and distinct scalar facts.
fn open_types(_span: &SourceSpan) -> Vec<GenericLayoutType> {
    vec![
        GenericLayoutType::Parameter("native_1".to_owned()),
        GenericLayoutType::Concrete(native_type()),
        GenericLayoutType::Applied("native_1".to_owned(), vec![GenericLayoutType::Parameter("T".into())]),
        GenericLayoutType::Tuple(vec![GenericLayoutType::Parameter("T".into())]),
        GenericLayoutType::FunctionPointer(vec![GenericLayoutType::Parameter("T".into())]),
        GenericLayoutType::SharedReference(Box::new(GenericLayoutType::Parameter("T".into()))),
        GenericLayoutType::CallableView(vec![GenericLayoutType::Parameter("T".into())], false),
    ]
}

/// All current AttributeValue alternatives with nonempty nested fields and distinct scalar facts.
fn attribute_values(_span: &SourceSpan) -> Vec<AttributeValue> {
    vec![
        AttributeValue::Text("native_1".to_owned()),
        AttributeValue::Int(1),
        AttributeValue::Float(1.25),
        AttributeValue::Bool(true),
        AttributeValue::List(vec![AttributeValue::Text("nested_attribute".into())]),
    ]
}

/// All current RvalueKind alternatives with nonempty nested fields and distinct scalar facts.
fn rvalues(span: &SourceSpan) -> Vec<RvalueKind> {
    vec![
        RvalueKind::Use(operand(span)),
        RvalueKind::NativeAlias(operand(span), native_type(), native_type()),
        RvalueKind::UnitFunction("native_1".to_owned()),
        RvalueKind::FrozenText(operand(span)),
        RvalueKind::FrozenBytes(vec![2]),
        RvalueKind::FrozenCollection(native_type(), vec![FrozenValue::Bytes(vec![0, 255])]),
        RvalueKind::Binary(BinaryOp::Add, operand(span), operand(span)),
        RvalueKind::Unary(UnaryOp::Not, operand(span)),
        RvalueKind::NumericCast(operand(span), native_type(), native_type()),
        RvalueKind::IntToFloat(operand(span)),
        RvalueKind::FloatToInt(operand(span)),
        RvalueKind::BoolToInt(operand(span)),
        RvalueKind::Array(vec![operand(span)]),
        RvalueKind::Enum(1, 2, vec![operand(span)]),
        RvalueKind::Discriminant(place_at(2, Projection::Whole, span)),
        RvalueKind::TagToInt(operand(span)),
        RvalueKind::Model(1, vec![operand(span)]),
        RvalueKind::Tuple(vec![operand(span)]),
        RvalueKind::Range(vec![operand(span)]),
        RvalueKind::Borrow(place_at(2, Projection::Whole, span)),
        RvalueKind::MutBorrow(place_at(2, Projection::Whole, span)),
        RvalueKind::UnsizeSlice(operand(span)),
        RvalueKind::UnsizeTraitObject(operand(span), native_type(), native_type()),
        RvalueKind::FunctionItem(Callee {
            kind: CalleeKind::External("native::raw_path".into()),
            span: span.clone(),
        }),
        RvalueKind::ReifyFunction(operand(span)),
        RvalueKind::FunctionAddress(operand(span)),
        RvalueKind::ClosureObject(place_at(2, Projection::Whole, span)),
        RvalueKind::IsVariant(place_at(2, Projection::Whole, span), 2),
        RvalueKind::RawAddressOf(place_at(2, Projection::Whole, span), false),
        RvalueKind::PointerCast(operand(span), native_type()),
        RvalueKind::PointerOffset(operand(span), operand(span)),
        RvalueKind::PointerAddress(operand(span)),
        RvalueKind::OpenModel("native_1".to_owned(), vec![operand(span)]),
    ]
}

/// All current Projection alternatives with nonempty nested fields and distinct scalar facts.
fn projections(_span: &SourceSpan) -> Vec<Projection> {
    vec![
        Projection::Whole,
        Projection::NumericValue(native_type()),
        Projection::Value,
        Projection::Overflow,
        Projection::VariantField(1, 2, native_type()),
        Projection::Field(1, native_type()),
        Projection::Deref(native_type()),
        Projection::DerefField(1, native_type()),
        Projection::Fields(vec![crate::FieldProjection {
            slot: 2,
            ty: native_type(),
            variant: 4,
            dereferences: 3,
        }]),
        Projection::DerefFields(vec![crate::FieldProjection {
            slot: 2,
            ty: native_type(),
            variant: 4,
            dereferences: 3,
        }]),
    ]
}

/// All current Constant alternatives with nonempty nested fields and distinct scalar facts.
fn constants(_span: &SourceSpan) -> Vec<Constant> {
    vec![
        Constant::Numeric("native_1".to_owned(), native_type()),
        Constant::RustItem("native_1".to_owned(), native_type()),
        Constant::Int(1),
        Constant::Float(1.25),
        Constant::Bool(true),
        Constant::Unit,
        Constant::TypeToken(vec![native_type()]),
        Constant::Text("native_1".to_owned()),
    ]
}

/// All current BinaryOp alternatives with nonempty nested fields and distinct scalar facts.
fn binary_operations(_span: &SourceSpan) -> Vec<BinaryOp> {
    vec![
        BinaryOp::Add,
        BinaryOp::Subtract,
        BinaryOp::Multiply,
        BinaryOp::Divide,
        BinaryOp::Equal,
        BinaryOp::NotEqual,
        BinaryOp::Less,
        BinaryOp::LessEqual,
        BinaryOp::Greater,
        BinaryOp::GreaterEqual,
        BinaryOp::BitAnd,
        BinaryOp::BitOr,
        BinaryOp::BitXor,
        BinaryOp::ShiftLeft,
        BinaryOp::ShiftRight,
    ]
}

/// All current UnaryOp alternatives with nonempty nested fields and distinct scalar facts.
fn unary_operations(_span: &SourceSpan) -> Vec<UnaryOp> {
    vec![UnaryOp::Not, UnaryOp::Negate, UnaryOp::Invert]
}

/// All current CalleeKind alternatives with nonempty nested fields and distinct scalar facts.
fn callees(span: &SourceSpan) -> Vec<CalleeKind> {
    vec![
        CalleeKind::Planned("native_1".to_owned()),
        CalleeKind::External("native_1".to_owned()),
        CalleeKind::CloneEnum(1, "native_2".to_owned()),
        CalleeKind::CloneModel(1, "native_2".to_owned()),
        CalleeKind::Instantiated("native_1".to_owned(), vec![native_type()]),
        CalleeKind::FutureMethod("native_1".to_owned(), vec![native_type()]),
        CalleeKind::SpawnGenerator(
            "native_1".to_owned(),
            crate::ListLeaf::Reference(vec![native_type()]),
            3,
        ),
        CalleeKind::YieldGenerator(crate::ListLeaf::Reference(vec![native_type()]), 2),
        CalleeKind::CollectGenerator(crate::ListLeaf::Reference(vec![native_type()]), 2),
        CalleeKind::Value(operand(span)),
        CalleeKind::ClosureBody("native_1".to_owned(), 2),
        CalleeKind::SharedCallableBody(vec![native_type()]),
        CalleeKind::FieldMetadata(1, 2),
        CalleeKind::ClosureBodyOnce("native_1".to_owned(), 2),
        CalleeKind::CallClosure(vec![native_type()]),
        CalleeKind::CallClosureOnce(vec![native_type()]),
        CalleeKind::CallBorrowingClosure(vec![native_type()]),
        CalleeKind::CallExclusiveClosure(vec![native_type()]),
        CalleeKind::StaticLoad(1),
        CalleeKind::StaticStore(1),
        CalleeKind::StaticForce(1),
        CalleeKind::ModuleInitialized(1),
        CalleeKind::ModuleComplete(1),
        CalleeKind::StaticMethod(1, "native_2".to_owned()),
        CalleeKind::CloneClosure(vec![native_type()]),
        CalleeKind::FormatValue(native_type(), false),
        CalleeKind::InstallPanicHook(vec![native_type()]),
        CalleeKind::Foreign(foreign()),
        CalleeKind::LinkedStaticMethod("native_1".to_owned(), "native_2".to_owned()),
        CalleeKind::ShapeMetadata("native_1".to_owned(), 2, shape().into()),
        CalleeKind::CallLendingClosure(vec![native_type()]),
        CalleeKind::CallBorrowingClosureOnce(vec![native_type()]),
        CalleeKind::CallNativeClosureOnce(vec![native_type()], false, true),
    ]
}

/// All current TerminatorKind alternatives with nonempty nested fields and distinct scalar facts.
fn exits(span: &SourceSpan) -> Vec<TerminatorKind> {
    vec![
        TerminatorKind::Goto(1),
        TerminatorKind::SwitchBool(operand(span), 2, 3),
        TerminatorKind::Call(
            Callee {
                kind: CalleeKind::External("native::raw_path".into()),
                span: span.clone(),
            },
            vec![operand(span)],
            place_at(2, Projection::Whole, span),
            4,
            Unwind::Cleanup(9),
        ),
        TerminatorKind::Drop(place_at(2, Projection::Whole, span), 2, Unwind::Cleanup(9)),
        TerminatorKind::AssertOverflow(
            operand(span),
            BinaryOp::Add,
            operand(span),
            operand(span),
            5,
            Unwind::Cleanup(9),
        ),
        TerminatorKind::Await(
            place_at(2, Projection::Whole, span),
            place_at(2, Projection::Whole, span),
            3,
            4,
            Unwind::Cleanup(9),
            Unwind::Cleanup(9),
        ),
        TerminatorKind::CoroutineDrop,
        TerminatorKind::Return,
        TerminatorKind::Unreachable,
        TerminatorKind::UnwindResume,
    ]
}
