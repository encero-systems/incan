//! Referenced descriptions of the native-plan profile's `function_records` shapes.

use crate::wire::{Shape, ShapeBody, ShapeVariant, field, variant};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_BLOCK: Shape = Shape {
    selector: b"\x13\xd4\x002\xb2\xad\x00",
    path: "incan.native-plan/5.function_records.StoredBlock",
    body: ShapeBody::Record(&[
        field(b"U\xa8\x1c\xf2\x1eq", "statements", "list<record@2044fcbf30e3>"),
        field(b"\xe5\x96\x89\x9f\x11K", "exit", "enum@b2c544231912"),
        field(b"\x927\x9a<f\xb7", "exit_span", "record@533bfbed0457"),
        field(b"a\x14\x96\xf4\x12\xca", "cleanup", "boolean"),
        field(b"7\xa0\x02Z\xa1\xf2", "span", "record@533bfbed0457"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_EXIT: Shape = Shape {
    selector: b"\xb2\xc5D#\x19\x12\x00",
    path: "incan.native-plan/5.function_records.StoredExit",
    body: ShapeBody::Enum(&[
        variant(
            b"\xf1\x07\x91\x11\xa1\xc1",
            "Goto",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(
            b"9\x92\x1at\x0b\xf2",
            "Switch",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "record@5993b825e223"),
                field(b"k\x86\xb2s\xff4", "1", "i64"),
                field(b"\xd4s^:&^", "2", "i64"),
            ],
        ),
        variant(
            b"\xd6\xe6E\xb7\xd2\xb2",
            "Call",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "enum@575be152b314"),
                field(b"k\x86\xb2s\xff4", "1", "record@533bfbed0457"),
                field(b"\xd4s^:&^", "2", "list<record@5993b825e223>"),
                field(b"N\x07@\x85b\xbe", "3", "record@11e5b2efd53f"),
                field(b"K\x22ww\xd4\xdd", "4", "i64"),
                field(b"\xef-\x12}\xe3{", "5", "enum@0a95e35810e0"),
            ],
        ),
        variant(
            b"\xc8\xaf\x9a\xe3zH",
            "Drop",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "record@11e5b2efd53f"),
                field(b"k\x86\xb2s\xff4", "1", "i64"),
                field(b"\xd4s^:&^", "2", "enum@0a95e35810e0"),
            ],
        ),
        variant(
            b"\x17\xb8\xdc\xf5>K",
            "Overflow",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "record@5993b825e223"),
                field(b"k\x86\xb2s\xff4", "1", "i64"),
                field(b"\xd4s^:&^", "2", "record@5993b825e223"),
                field(b"N\x07@\x85b\xbe", "3", "record@5993b825e223"),
                field(b"K\x22ww\xd4\xdd", "4", "i64"),
                field(b"\xef-\x12}\xe3{", "5", "enum@0a95e35810e0"),
            ],
        ),
        variant(b"k\x01C\xd08d", "Return", &[]),
        variant(b"\xab\xaaF\xad\xb4\xe1", "Unreachable", &[]),
        variant(b"\xd6@\xc7B\x1d\xa0", "Resume", &[]),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_EXTERNAL: Shape = Shape {
    selector: b"t\xaa^\x89\x16D\x00",
    path: "incan.native-plan/5.function_records.StoredExternal",
    body: ShapeBody::Record(&[
        field(b"\xa0\xaf\x9f\x86[\xf6", "path", "string"),
        field(b"\xb1\x92\x01}\xa4\x7f", "arguments", "list<enum@234b6c9b62c7>"),
        field(b"\xf5(!*Im", "parameters", "list<enum@234b6c9b62c7>"),
        field(b"\xf6\xa2\x14\xf7\xa5\xfc", "result", "enum@234b6c9b62c7"),
        field(b"7\xa0\x02Z\xa1\xf2", "span", "record@533bfbed0457"),
        field(b"paylds", "container_payloads", "list<i64>"),
        field(b"rsrc__", "result_source", "i64"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_FUNCTION: Shape = Shape {
    selector: b"\x03\xa6%\x81$\xed\x00",
    path: "incan.native-plan/5.function_records.StoredFunction",
    body: ShapeBody::Record(&[
        field(b"\xdf\x0a\xd6\xe48\x80", "schema", "i64"),
        field(b"\x82\xa3S\x7f\xf0\xdb", "name", "string"),
        field(b"\xf5(!*Im", "parameters", "list<record@47088f12e059>"),
        field(b"\xf6\xa2\x14\xf7\xa5\xfc", "result", "enum@234b6c9b62c7"),
        field(b"\xe9\xe8\xd4\xb1\x93\xcf", "locals", "list<record@4a004ae53e8b>"),
        field(b"*\x12\xda\x17\xd2|", "blocks", "list<record@13d40032b2ad>"),
        field(b"7\xa0\x02Z\xa1\xf2", "span", "record@533bfbed0457"),
        field(b"8\x05\xee\xed\xa5\xe1", "lifetimes", "list<list<string>>"),
        field(b"\xbe\x9a\xa7IM\x82", "loans", "list<record@147b521c5e6a>"),
        field(b"\x01\x8a\x9c\xec\xfa\x93", "retained_result_source", "i64"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_LOAN: Shape = Shape {
    selector: b"\x14{R\x1c^j\x00",
    path: "incan.native-plan/5.function_records.StoredLoan",
    body: ShapeBody::Record(&[
        field(b"eX\x83\x831\xb7", "slot", "i64"),
        field(b"\xa0\xaf\x9f\x86[\xf6", "path", "list<i64>"),
        field(b"c\x906\x1d\xfd\xff", "parameter", "i64"),
        field(b"O\x9d\xb7\xf8\xe5\x06", "ty", "enum@234b6c9b62c7"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_PARAMETER: Shape = Shape {
    selector: b"G\x08\x8f\x12\xe0Y\x00",
    path: "incan.native-plan/5.function_records.StoredParameter",
    body: ShapeBody::Record(&[
        field(b"\x82\xa3S\x7f\xf0\xdb", "name", "string"),
        field(b"eX\x83\x831\xb7", "slot", "record@4a004ae53e8b"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_PRODUCT: Shape = Shape {
    selector: b"G\xc7\x7f$\xca!\x00",
    path: "incan.native-plan/5.function_records.StoredProduct",
    body: ShapeBody::Record(&[
        field(b"\xdf\x0a\xd6\xe48\x80", "schema", "i64"),
        field(b"x\xf9\xac\x01\x8eU", "function", "record@03a6258124ed"),
        field(b"\xd9,j\x81\xb2\xff", "runtime", "list<record@74aa5e891644>"),
        field(b"wYS3\xedF", "nominals", "list<record@5b085623fef4>"),
        field(b"YL\xfd&\x07\xd4", "frames", "list<record@03a6258124ed>"),
        field(b"shapes", "shapes", "binary"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_SLOT: Shape = Shape {
    selector: b"J\x00J\xe5>\x8b\x00",
    path: "incan.native-plan/5.function_records.StoredSlot",
    body: ShapeBody::Record(&[
        field(b"O\x9d\xb7\xf8\xe5\x06", "ty", "enum@234b6c9b62c7"),
        field(b"7\xa0\x02Z\xa1\xf2", "span", "record@533bfbed0457"),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_TARGET: Shape = Shape {
    selector: b"W[\xe1R\xb3\x14\x00",
    path: "incan.native-plan/5.function_records.StoredTarget",
    body: ShapeBody::Enum(&[
        variant(
            b"\xfbo|\x93\xe6\xbf",
            "Planned",
            &[field(b"_\xec\xebf\xff\xc8", "0", "string")],
        ),
        variant(
            b"h\xc1\x14\xea\x9c\x8c",
            "External",
            &[field(b"_\xec\xebf\xff\xc8", "0", "string")],
        ),
        variant(
            b"\x12\xfds\xf8Q\xe0",
            "Instantiated",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "string"),
                field(b"k\x86\xb2s\xff4", "1", "list<enum@234b6c9b62c7>"),
            ],
        ),
        variant(
            b"\xc8\x948\xc6\xc9\xb9",
            "CloneModel",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(
            b"P\x03\xf3_;\xc1",
            "CloneEnum",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(
            b"\x81@\xe21\x84\x11",
            "ClosureBody",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "string"),
                field(b"k\x86\xb2s\xff4", "1", "i64"),
            ],
        ),
        variant(
            b"q9EI8$",
            "ClosureBodyOnce",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "string"),
                field(b"k\x86\xb2s\xff4", "1", "i64"),
            ],
        ),
        variant(
            b"\xb7i\xac\x8f\xcd\xa0",
            "CallClosure",
            &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
        ),
        variant(
            b"\xc4i\xacQ\xb1\x89",
            "CallClosureOnce",
            &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
        ),
        variant(
            b"\xa3C\xf89\x18\xe2",
            "CallBorrowingClosure",
            &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
        ),
        variant(
            b"\xd76^\xdcH\xed",
            "SharedCallableBody",
            &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
        ),
        variant(
            b"\x07\xb9v\xcd\xac\xf6",
            "CloneClosure",
            &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
        ),
        variant(
            b"\x8e7\x95=#\xda",
            "Value",
            &[field(b"_\xec\xebf\xff\xc8", "0", "record@5993b825e223")],
        ),
        variant(
            b"\xd6\x8a\xf6\x95\xfc\x92",
            "FormatValue",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "enum@234b6c9b62c7"),
                field(b"k\x86\xb2s\xff4", "1", "boolean"),
            ],
        ),
        variant(
            b"\xaf\x06\x86\x04\xec\xdc",
            "StaticLoad",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(
            b"\xf1\xe5C\xa8m)",
            "StaticStore",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(
            b";\xf1N\xb8uk",
            "StaticForce",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(
            b"N\xbc\x12Ac$",
            "StaticMethod",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "i64"),
                field(b"k\x86\xb2s\xff4", "1", "string"),
            ],
        ),
        variant(
            b"\x9d\x1d\x51\xf8\x49\xbc",
            "LinkedStaticMethod",
            &[
                field(b"_\xec\xebf\xff\xc8", "0", "string"),
                field(b"k\x86\xb2s\xff4", "1", "string"),
            ],
        ),
    ]),
};

pub(crate) static SHAPE_FUNCTION_RECORDS_STORED_UNWIND: Shape = Shape {
    selector: b"\x0a\x95\xe3X\x10\xe0\x00",
    path: "incan.native-plan/5.function_records.StoredUnwind",
    body: ShapeBody::Enum(&[
        variant(b"1\xfb\xef\x16%\x94", "Continue", &[]),
        variant(
            b"\x9f\x1b#{]\xc3",
            "Cleanup",
            &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
        ),
        variant(b"\xf9\x13\xf0\x92\x10\xe8", "Terminate", &[]),
    ]),
};

pub(crate) const CALL_EXCLUSIVE_CLOSURE: &[u8] = b"\xe4\x35\xa8\xda\x10\x51";
/// Canonical member identity of the call-only native FnMut operation.
pub(crate) const CALL_LENDING_CLOSURE: &[u8] = b"\x71\x3b\x02\x8e\x99\xac";
const EXCLUSIVE_TARGET: ShapeVariant = variant(
    CALL_EXCLUSIVE_CLOSURE,
    "CallExclusiveClosure",
    &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
);
pub(crate) const EXCLUSIVE_TARGET_VARIANTS: &[ShapeVariant] = &[EXCLUSIVE_TARGET];

pub(crate) const SPAWN_GENERATOR: &[u8] = b"\x85\xb4\x8c\x14\x50\x1c";
pub(crate) const YIELD_GENERATOR: &[u8] = b"\xe3\x4a\xdd\xda\x3e\x76";
pub(crate) const COLLECT_GENERATOR: &[u8] = b"\xc3\xae\xf8\x79\xdc\x41";
const SPAWN_TARGET: ShapeVariant = variant(
    SPAWN_GENERATOR,
    "SpawnGenerator",
    &[
        field(b"_\xec\xebf\xff\xc8", "0", "string"),
        field(b"k\x86\xb2s\xff4", "1", "enum@dd8db593bdc0"),
        field(b"\xd4s^:&^", "2", "i64"),
    ],
);
const YIELD_TARGET: ShapeVariant = variant(
    YIELD_GENERATOR,
    "YieldGenerator",
    &[
        field(b"_\xec\xebf\xff\xc8", "0", "enum@dd8db593bdc0"),
        field(b"k\x86\xb2s\xff4", "1", "i64"),
    ],
);
const COLLECT_TARGET: ShapeVariant = variant(
    COLLECT_GENERATOR,
    "CollectGenerator",
    &[
        field(b"_\xec\xebf\xff\xc8", "0", "enum@dd8db593bdc0"),
        field(b"k\x86\xb2s\xff4", "1", "i64"),
    ],
);
pub(crate) const MODULE_INITIALIZED: &[u8] = b"\x67\x77\xd2\x6c\xe6\xba";
pub(crate) const MODULE_COMPLETE: &[u8] = b"\x08\xef\x13\xeb\xe5\x3b";
pub(crate) const INSTALL_PANIC_HOOK: &[u8] = b"\xce\x3f\x1b\x1f\x2d\x41";
/// Generator calls keep their exact element carrier and depth alongside the spawn's producer name.
pub(crate) const GENERATOR_TARGET_VARIANTS: &[ShapeVariant] =
    &[EXCLUSIVE_TARGET, SPAWN_TARGET, YIELD_TARGET, COLLECT_TARGET];

pub(crate) const FIELD_METADATA: &[u8] = b"T?\x92[\xf5(";
const FIELD_METADATA_TARGET: ShapeVariant = variant(
    FIELD_METADATA,
    "FieldMetadata",
    &[
        field(b"_\xec\xebf\xff\xc8", "0", "i64"),
        field(b"k\x86\xb2s\xff4", "1", "i64"),
    ],
);
/// Reflection names both the checked owner and the standard metadata-model layout.
pub(crate) const REFLECTION_TARGET_VARIANTS: &[ShapeVariant] = &[
    EXCLUSIVE_TARGET,
    SPAWN_TARGET,
    YIELD_TARGET,
    COLLECT_TARGET,
    FIELD_METADATA_TARGET,
];

/// Computed storage completion and checked metadata hooks retain their exact native owner slots.
pub(crate) const MODULE_TARGET_VARIANTS: &[ShapeVariant] = &[
    EXCLUSIVE_TARGET,
    SPAWN_TARGET,
    YIELD_TARGET,
    COLLECT_TARGET,
    FIELD_METADATA_TARGET,
    variant(
        MODULE_INITIALIZED,
        "ModuleInitialized",
        &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
    ),
    variant(
        MODULE_COMPLETE,
        "ModuleComplete",
        &[field(b"_\xec\xebf\xff\xc8", "0", "i64")],
    ),
    variant(
        INSTALL_PANIC_HOOK,
        "InstallPanicHook",
        &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
    ),
];

pub(crate) const SHAPE_METADATA: &[u8] = b"\x62\x20\x76\xc8\x4b\x44";
/// A stored shape links its checked primitive carrier and the rooted constant description.
pub(crate) const SHAPE_TARGET_VARIANTS: &[ShapeVariant] = &[
    MODULE_TARGET_VARIANTS[0],
    MODULE_TARGET_VARIANTS[1],
    MODULE_TARGET_VARIANTS[2],
    MODULE_TARGET_VARIANTS[3],
    MODULE_TARGET_VARIANTS[4],
    MODULE_TARGET_VARIANTS[5],
    MODULE_TARGET_VARIANTS[6],
    MODULE_TARGET_VARIANTS[7],
    variant(
        SHAPE_METADATA,
        "ShapeMetadata",
        &[
            field(b"_\xec\xebf\xff\xc8", "0", "string"),
            field(b"k\x86\xb2s\xff4", "1", "i64"),
            field(b"\xd4s^:&^", "2", "binary"),
        ],
    ),
];

/// The independently issued lending-call profile.
pub(crate) const LENDING_TARGET_VARIANTS: &[ShapeVariant] = &[
    MODULE_TARGET_VARIANTS[0],
    MODULE_TARGET_VARIANTS[1],
    MODULE_TARGET_VARIANTS[2],
    MODULE_TARGET_VARIANTS[3],
    MODULE_TARGET_VARIANTS[4],
    MODULE_TARGET_VARIANTS[5],
    MODULE_TARGET_VARIANTS[6],
    MODULE_TARGET_VARIANTS[7],
    variant(
        CALL_LENDING_CLOSURE,
        "CallLendingClosure",
        &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
    ),
];

/// The target profile of a body using both typed shapes and lending callbacks.
pub(crate) const SHAPE_LENDING_TARGET_VARIANTS: &[ShapeVariant] = &[
    SHAPE_TARGET_VARIANTS[0],
    SHAPE_TARGET_VARIANTS[1],
    SHAPE_TARGET_VARIANTS[2],
    SHAPE_TARGET_VARIANTS[3],
    SHAPE_TARGET_VARIANTS[4],
    SHAPE_TARGET_VARIANTS[5],
    SHAPE_TARGET_VARIANTS[6],
    SHAPE_TARGET_VARIANTS[7],
    SHAPE_TARGET_VARIANTS[8],
    LENDING_TARGET_VARIANTS[8],
];

/// Canonical member identity of a call that consumes its environment without a static lifetime grant.
pub(crate) const CALL_BORROWING_CLOSURE_ONCE: &[u8] = b"\x86\xa2\x8b\x84\xf6\x86";
/// Keep the latest earlier target descriptions while adding the call-scoped consuming invocation.
pub(crate) const BORROWING_ONCE_TARGET_VARIANTS: &[ShapeVariant] = &[
    SHAPE_TARGET_VARIANTS[0],
    SHAPE_TARGET_VARIANTS[1],
    SHAPE_TARGET_VARIANTS[2],
    SHAPE_TARGET_VARIANTS[3],
    SHAPE_TARGET_VARIANTS[4],
    SHAPE_TARGET_VARIANTS[5],
    SHAPE_TARGET_VARIANTS[6],
    SHAPE_TARGET_VARIANTS[7],
    SHAPE_TARGET_VARIANTS[8],
    LENDING_TARGET_VARIANTS[8],
    variant(
        CALL_BORROWING_CLOSURE_ONCE,
        "CallBorrowingClosureOnce",
        &[field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>")],
    ),
];

/// Canonical member identity of the native consuming callback and its exact auto traits.
pub(crate) const CALL_NATIVE_CLOSURE_ONCE: &[u8] = b"\xa4\xeb\xab\xa9\xb7\x44";
/// Append the native consuming contract without changing descriptions used by earlier records.
pub(crate) const NATIVE_ONCE_TARGET_VARIANTS: &[ShapeVariant] = &[
    BORROWING_ONCE_TARGET_VARIANTS[0],
    BORROWING_ONCE_TARGET_VARIANTS[1],
    BORROWING_ONCE_TARGET_VARIANTS[2],
    BORROWING_ONCE_TARGET_VARIANTS[3],
    BORROWING_ONCE_TARGET_VARIANTS[4],
    BORROWING_ONCE_TARGET_VARIANTS[5],
    BORROWING_ONCE_TARGET_VARIANTS[6],
    BORROWING_ONCE_TARGET_VARIANTS[7],
    BORROWING_ONCE_TARGET_VARIANTS[8],
    BORROWING_ONCE_TARGET_VARIANTS[9],
    BORROWING_ONCE_TARGET_VARIANTS[10],
    variant(
        CALL_NATIVE_CLOSURE_ONCE,
        "CallNativeClosureOnce",
        &[
            field(b"_\xec\xebf\xff\xc8", "0", "list<enum@234b6c9b62c7>"),
            field(b"k\x86\xb2s\xff4", "1", "boolean"),
            field(b"\xd4s^:&^", "2", "boolean"),
        ],
    ),
];
