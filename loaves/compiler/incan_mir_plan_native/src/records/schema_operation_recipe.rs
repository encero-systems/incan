//! Crumb descriptions for frame-local recipes, using the existing Plan target and type shapes.

use internal_models_native::namespace_operation_sites::{LexicalComponent, OperationInput, PositionWireCase};

use crate::wire::{Shape, ShapeBody, ShapeField, ShapeVariant, field, variant};

pub(super) const ROOT: &[u8] = b"oprcpt\0";
const P0: &[u8] = b"\x5f\xec\xeb\x66\xff\xc8";
const P1: &[u8] = b"\x6b\x86\xb2\x73\xff\x34";
const P2: &[u8] = b"\xd4\x73\x5e\x3a\x26\x5e";
const P3: &[u8] = b"\x4e\x07\x40\x85\x62\xbe";
const P4: &[u8] = b"\x4b\x22\x77\x77\xd4\xdd";
const POSITION: &[ShapeField] = &[field(P0, "0", "u64")];
const TARGET: &str = "enum@575be152b314";
const PLAN_TYPE: &str = "enum@234b6c9b62c7";
const SCALAR_CELL: &[ShapeField] = &[
    field(P0, "0", "u64"),
    field(P1, "1", "u64"),
    field(P2, "2", "boolean"),
    field(P3, "3", "boolean"),
    field(P4, "4", "option<u64>"),
];

pub(super) static ROOT_SHAPE: Shape = Shape {
    selector: ROOT,
    path: "incan.native-plan-operation-receipt/1",
    body: ShapeBody::Record(&[field(b"frames", "frames", "list<record@6f706672616d>")]),
};

pub(super) static FRAME: Shape = Shape {
    selector: b"opfram\0",
    path: "incan.native-plan-operation-frame/1",
    body: ShapeBody::Record(&[
        field(b"owner_", "owner", "tuple<u64,u64,enum@6f70726f6c65>"),
        field(b"part__", "part", "tuple<u64,boolean>"),
        field(b"sites_", "sites", "list<tuple<option<u64>,enum@6f7073697465>>"),
        field(b"effect", "effects", "list<enum@6f7065666374>"),
        field(b"ops___", "operations", "list<record@6f7065726f77>"),
    ]),
};

pub(super) static ROLE: Shape = Shape {
    selector: b"oprole\0",
    path: "incan.native-plan-operation-frame-role/1",
    body: ShapeBody::Enum(&[
        variant(b"call__", "Callable", POSITION),
        variant(b"static", "StaticInitializer", POSITION),
        variant(b"decorg", "DecoratedOriginal", POSITION),
        variant(b"decini", "DecoratorInitializer", POSITION),
        variant(b"instnc", "ClosedInstance", POSITION),
        variant(b"eval__", "Evaluator", POSITION),
    ]),
};

/// Reuse checked selectors and payload identities in the Plan schema.
const fn position_variants<const N: usize>(cases: &[PositionWireCase]) -> [ShapeVariant; N] {
    const INDEX: &[ShapeField] = &[field(b"index_", "index", "u64")];
    let mut variants = [variant(b"", "", &[]); N];
    let mut position = 0;
    while position < N {
        let case = &cases[position];
        let fields = if case.indexed { INDEX } else { &[] };
        variants[position] = variant(case.selector, case.name, fields);
        position += 1;
    }
    variants
}

pub(super) static LEXICAL: Shape = Shape {
    selector: b"opsite\0",
    path: "incan.compiler.operation-lexical-component/1",
    body: ShapeBody::Enum(&position_variants::<{ LexicalComponent::WIRE_CASES.len() }>(
        LexicalComponent::WIRE_CASES,
    )),
};

pub(super) static INPUT: Shape = Shape {
    selector: b"opinpt\0",
    path: "incan.compiler.operation-input/1",
    body: ShapeBody::Enum(&position_variants::<{ OperationInput::WIRE_CASES.len() }>(
        OperationInput::WIRE_CASES,
    )),
};

pub(super) static EFFECT: Shape = Shape {
    selector: b"opefct\0",
    path: "incan.native-plan-operation-effect/2",
    body: ShapeBody::Enum(&[
        variant(
            b"target",
            "Target",
            &[
                field(P0, "0", TARGET),
                field(P1, "1", "record@e9253e623e14"),
                field(P2, "2", "option<u64>"),
                field(P3, "3", "option<u64>"),
            ],
        ),
        variant(
            b"frgn__",
            "ForeignTarget",
            &[
                field(
                    P0,
                    "0",
                    "tuple<string,string,string,string,string,boolean,list<enum@234b6c9b62c7>,enum@234b6c9b62c7>",
                ),
                field(P1, "1", "record@e9253e623e14"),
                field(P2, "2", "option<u64>"),
            ],
        ),
        variant(
            b"helper",
            "Helper",
            &[field(P0, "0", "u64"), field(P1, "1", "option<u64>")],
        ),
        variant(b"instnc", "Instance", POSITION),
    ]),
};

pub(super) static OPERATION: Shape = Shape {
    selector: b"operow\0",
    path: "incan.native-plan-operation/2",
    body: ShapeBody::Record(&[
        field(b"addr__", "address", "tuple<u64,enum@6f70696e7074>"),
        field(b"route_", "route", "enum@6f70726f7574"),
        field(
            b"inputs",
            "operands",
            "list<tuple<enum@6f7073726365,enum@6f7061636373,option<enum@234b6c9b62c7>>>",
        ),
        field(b"result", "result", "enum@6f7072736c74"),
    ]),
};

pub(super) static ROUTE: Shape = Shape {
    selector: b"oprout\0",
    path: "incan.native-plan-operation-route/1",
    body: ShapeBody::Enum(&[
        variant(
            b"race__",
            "Race",
            &[
                field(P0, "0", "tuple<u64,u64>"),
                field(P1, "1", "tuple<u64,u64>"),
                field(P2, "2", "u64"),
            ],
        ),
        variant(
            b"compar",
            "Compare",
            &[field(P0, "0", "u64"), field(P1, "1", "enum@6f70636f6d70")],
        ),
        variant(
            b"bindcl",
            "Closure",
            &[
                field(P0, "0", "u64"),
                field(P1, "1", "option<u64>"),
                field(P2, "2", "boolean"),
            ],
        ),
        variant(
            b"collct",
            "Collection",
            &[field(P0, "0", PLAN_TYPE), field(P1, "1", "option<u64>")],
        ),
        variant(
            b"hashcl",
            "HashedCollection",
            &[
                field(P0, "0", PLAN_TYPE),
                field(P1, "1", "option<u64>"),
                field(P2, "2", "enum@6f7068617368"),
            ],
        ),
        variant(
            b"member",
            "Membership",
            &[
                field(P0, "0", PLAN_TYPE),
                field(P1, "1", "u64"),
                field(P2, "2", "option<tuple<u64,enum@234b6c9b62c7>>"),
            ],
        ),
        variant(b"stread", "ScalarRead", SCALAR_CELL),
        variant(b"stwrit", "ScalarWrite", SCALAR_CELL),
        variant(b"decl__", "DeclaredCall", POSITION),
        variant(b"argptr", "ForwardPointer", &[field(P0, "0", "tuple<u64,u64>")]),
        variant(
            b"dyn___",
            "DynamicCall",
            &[
                field(P0, "0", "u64"),
                field(P1, "1", "list<enum@234b6c9b62c7>"),
                field(P2, "2", "enum@6f7064766965"),
            ],
        ),
        variant(b"fmtlit", "FormatText", &[]),
        variant(b"fmtscl", "FormatScalar", &[field(P0, "0", "boolean")]),
        variant(b"fmtnat", "FormatNative", POSITION),
        variant(b"inline", "Inline", &[]),
        variant(b"refdst", "RefuseDestination", &[]),
        variant(b"refopr", "RefuseOperand", POSITION),
    ]),
};

pub(super) static HASH_ACTION: Shape = Shape {
    selector: b"ophash\0",
    path: "incan.native-plan-operation-hashed-action/1",
    body: ShapeBody::Enum(&[
        variant(b"read__", "Read", &[]),
        variant(b"option", "Optional", &[]),
        variant(b"clear_", "Clear", &[]),
        variant(b"insert", "Insert", &[]),
    ]),
};

pub(super) static DYNAMIC_RECEIVER: Shape = Shape {
    selector: b"opdvie\0",
    path: "incan.native-plan-operation-dynamic-receiver/1",
    body: ShapeBody::Enum(&[
        variant(b"value_", "Value", &[]),
        variant(b"owned_", "OwnedClosure", &[]),
        variant(b"borrow", "BorrowingClosure", &[]),
        variant(b"exclus", "ExclusiveClosure", &[]),
    ]),
};

pub(super) static COMPARISON: Shape = Shape {
    selector: b"opcomp\0",
    path: "incan.native-plan-operation-comparison/1",
    body: ShapeBody::Enum(&[
        variant(b"inline", "Inline", &[]),
        variant(b"native", "Native", POSITION),
        variant(
            b"guard_",
            "Guarded",
            &[field(
                P0,
                "0",
                "tuple<u64,u64,u64,boolean,enum@7b687d4be52b,enum@6f7067617267,enum@6f7067626479>",
            )],
        ),
    ]),
};

pub(super) static GUARDED_ARGUMENT: Shape = Shape {
    selector: b"opgarg\0",
    path: "incan.native-plan-operation-guarded-argument/1",
    body: ShapeBody::Enum(&[
        variant(b"text__", "Text", &[]),
        variant(b"slice_", "Slice", &[]),
        variant(b"collct", "Collection", &[]),
        variant(b"nomnal", "Nominal", &[]),
        variant(b"omit__", "Omitted", &[]),
    ]),
};

pub(super) static GUARDED_BODY: Shape = Shape {
    selector: b"opgbdy\0",
    path: "incan.native-plan-operation-guarded-body/1",
    body: ShapeBody::Enum(&[
        variant(b"tags__", "Tags", &[]),
        variant(b"nonetg", "NoneTag", &[]),
        variant(
            b"borrow",
            "Borrowed",
            &[
                field(P0, "0", "u64"),
                field(P1, "1", "enum@234b6c9b62c7"),
                field(P2, "2", "boolean"),
            ],
        ),
        variant(
            b"slice_",
            "Sliced",
            &[
                field(P0, "0", "u64"),
                field(P1, "1", "enum@234b6c9b62c7"),
                field(P2, "2", "tuple<option<enum@234b6c9b62c7>,option<enum@234b6c9b62c7>>"),
            ],
        ),
    ]),
};

pub(super) static SOURCE: Shape = Shape {
    selector: b"opsrce\0",
    path: "incan.native-plan-operation-operand-source/1",
    body: ShapeBody::Enum(&[
        variant(b"writtn", "Written", POSITION),
        variant(b"recv__", "Receiver", &[]),
        variant(b"local_", "Local", POSITION),
        variant(b"deflt_", "Default", POSITION),
        variant(b"prior_", "PriorResult", POSITION),
    ]),
};

pub(super) static ACCESS: Shape = Shape {
    selector: b"opaccs\0",
    path: "incan.native-plan-operation-operand-access/1",
    body: ShapeBody::Enum(&[
        variant(b"move__", "Move", &[]),
        variant(b"copy__", "Copy", &[]),
        variant(b"share_", "Shared", &[]),
        variant(b"exclus", "Exclusive", &[]),
        variant(b"materl", "Materialize", &[]),
        variant(b"owninp", "OwnedInput", &[]),
        variant(b"infsrd", "InferredShared", &[]),
        variant(b"omit__", "Omitted", &[]),
    ]),
};

pub(super) static RESULT: Shape = Shape {
    selector: b"oprslt\0",
    path: "incan.native-plan-operation-result/1",
    body: ShapeBody::Enum(&[
        variant(b"none__", "None", &[]),
        variant(b"local_", "Local", POSITION),
        variant(b"temp__", "Temporary", &[field(P0, "0", PLAN_TYPE)]),
    ]),
};
