//! A Rust method called on a collection that stores Callables is instantiated at the collection's own element storage.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker};
use incan_lang::interop::{
    RustFunctionSig, RustItemKind, RustItemMetadata, RustMethodSig, RustParam, RustTypeInfo, RustVisibility,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// `std::collections::HashMap<K, V>` with its `len(&self)`.
fn map_facts() -> BTreeMap<String, RustItemMetadata> {
    let len = RustMethodSig {
        name: "len".into(),
        signature: RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: vec![RustParam {
                name: Some("self".into()),
                type_display: "&Self".into(),
            }],
            return_type: "usize".into(),
            is_async: false,
            is_unsafe: false,
        },
        impl_type_params: vec!["K".into(), "V".into()],
        impl_self_type: Some("std::collections::HashMap<K, V>".into()),
    };
    BTreeMap::from([(
        "std::collections::HashMap".to_owned(),
        RustItemMetadata {
            canonical_path: "std::collections::HashMap".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Type(RustTypeInfo {
                type_params: vec!["K".into(), "V".into()],
                methods: vec![len],
                ..RustTypeInfo::default()
            }),
        },
    )])
}

/// Map values that store a Callable: an Option of one, and a plain one.
const OPTIONAL: &str = r#"from rust::std::collections import HashMap


def seven() -> int:
    return 7


def count() -> int:
    mut table: dict[str, Option[Callable[() -> int]]] = {}
    table["a"] = Some(seven)
    return int(HashMap.len(table))
"#;

const PLAIN: &str = r#"from rust::std::collections import HashMap


def seven() -> int:
    return 7


def count() -> int:
    mut table: dict[str, Callable[() -> int]] = {}
    table["a"] = seven
    return int(HashMap.len(table))
"#;

/// Check and lower `source` against the map facts, and return its plan with the type arguments of its
/// `HashMap.len(table)` call as the plan spells them.
fn len_call(source: &str) -> Result<(incan_lowering::Plan, String), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let prelude = crate::typechecker::diagnostic_test_support::callable_prelude(directory.path())?;
    let mut loaves = Arc::try_unwrap(prelude).map_err(|_| "shared callable prelude")?;
    loaves.add_rust_facts(&Default::default(), map_facts());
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
    let module = crate::body_ir::build_body_ir_module(&program, &[], &facts, &context);
    let plan = super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module))?;
    let count = plan
        .functions
        .iter()
        .find(|function| function.name == "count")
        .ok_or("missing planned function count")?;
    let rendered = format!("{:?}", count.blocks);
    let call = rendered
        .split("Instantiated(\"std::collections::HashMap::len\", ")
        .nth(1)
        .ok_or("missing HashMap::len call")?;
    let arguments = call.split(']').next().unwrap_or_default().to_owned();
    Ok((plan, arguments))
}

/// The map stores `Option[Callable]` as an Option of an owned Callable, and `HashMap.len(table)` is instantiated at
/// that same carrier. A function pointer read back from the parameter's Rust spelling gave the call a second Option
/// layout, which planning refused against the map's own.
#[test]
fn a_rust_method_on_a_map_of_optional_callables_takes_the_maps_carrier() -> Result<(), Box<dyn std::error::Error>> {
    let (plan, arguments) = len_call(OPTIONAL)?;
    let carrier = arguments
        .split('"')
        .nth(1)
        .ok_or_else(|| format!("no carrier among the call's type arguments {arguments}"))?;
    let stored = plan
        .enums
        .iter()
        .find(|declaration| declaration.name == carrier)
        .ok_or_else(|| format!("missing carrier {carrier}"))?;
    assert_eq!(stored.source_type, "Option[<owned-callable>[() -> int]]");
    Ok(())
}

/// A map of plain Callables stores owned Callables, and the call is instantiated at them, not at function pointers.
#[test]
fn a_rust_method_on_a_map_of_callables_takes_the_maps_value_storage() -> Result<(), Box<dyn std::error::Error>> {
    let (_, arguments) = len_call(PLAIN)?;
    assert!(arguments.contains("Closure"), "{arguments}");
    assert!(!arguments.contains("FunctionPointer"), "{arguments}");
    Ok(())
}
