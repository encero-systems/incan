//! Type syntax: module-qualified trait bounds, decimal type arguments, constrained primitives, type aliases, RFC 128
//! `Callable[...]` signatures and RFC 029 union pipe normalization.

use super::{
    Declaration, ParseCase, RefusalCase, Type, TypeConstraintKey, Visibility, parse_str, require_function_decl,
    require_newtype_decl, run_parse_cases, run_refusal_cases, test_failure,
};

// ---- Type alias tests ----

// ---- RFC 128: Callable signature applications ----

/// Issue #1790: the `mut` marker belongs to a callable type's parameters, so a tuple or a parenthesized type refuses
/// it instead of dropping it.
#[test]
fn test_mut_marker_outside_callable_params_is_parse_error() -> Result<(), String> {
    for source in [
        "def bad(pair: (mut int, str)) -> None:\n  pass\n",
        "def bad(value: (mut int)) -> None:\n  pass\n",
        "def bad(func: Callable[(mut int, str)]) -> None:\n  pass\n",
    ] {
        let Err(errs) = parse_str(source) else {
            return Err(format!(
                "a `mut` marker outside a callable type's parameters should fail to parse: {source}"
            ));
        };
        assert!(
            errs.iter()
                .any(|err| err.message.contains("`mut` marks a parameter of a callable type")),
            "Expected the mut-marker placement error for {source}, got: {:?}",
            errs.iter().map(|err| &err.message).collect::<Vec<_>>()
        );
    }
    Ok(())
}

// ---- RFC 029: union type parser normalization ----

#[test]
fn type_bound_parse_cases() {
    run_parse_cases(TYPE_BOUND_PARSE_CASES);
}

const TYPE_BOUND_PARSE_CASES: &[ParseCase] = &[
    ParseCase {
        name: "test_parse_module_qualified_trait_bound",
        source: r#"
def encode[T with json.Serialize](value: T) -> str:
  return value.to_json()
"#,
        check: |_source, program| {
            let Declaration::Function(func) = &program.declarations[0].node else {
                return Err(test_failure("Expected function declaration"));
            };
            assert_eq!(func.type_params.len(), 1);
            assert_eq!(func.type_params[0].bounds.len(), 1);
            assert_eq!(func.type_params[0].bounds[0].name, "json.Serialize");
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_decimal_type_arguments",
        source: r#"
const PRICE: decimal[10, 2] = 19.99d
"#,
        check: |_source, program| {
            let Declaration::Const(c) = &program.declarations[0].node else {
                return Err(test_failure("Expected const"));
            };
            let Some(ty) = &c.ty else {
                return Err(test_failure("Expected const type annotation"));
            };
            let Type::Generic(name, args) = &ty.node else {
                return Err(test_failure("Expected generic decimal type"));
            };
            assert_eq!(name, "decimal");
            assert_eq!(args.len(), 2);
            assert!(matches!(&args[0].node, Type::IntLiteral(value) if value.value == 10));
            assert!(matches!(&args[1].node, Type::IntLiteral(value) if value.value == 2));
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_constrained_primitive_int_single_constraint",
        source: "type NonNegativeInt = newtype int[ge=0]\n",
        check: |_source, program| {
            let newtype = require_newtype_decl(&program.declarations[0])?;
            let Type::ConstrainedPrimitive(name, constraints) = &newtype.underlying.node else {
                return Err(test_failure(format!(
                    "Expected constrained primitive type, got: {:?}",
                    newtype.underlying.node
                )));
            };
            assert_eq!(name, "int");
            assert_eq!(constraints.len(), 1);
            assert_eq!(constraints[0].node.key, TypeConstraintKey::Ge);
            assert_eq!(constraints[0].node.value.value, 0);
            assert_eq!(constraints[0].node.value.repr, "0");
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_constrained_primitive_multiple_constraints",
        source: "type Digit = newtype int[gt=-1, lt=10]\n",
        check: |_source, program| {
            let newtype = require_newtype_decl(&program.declarations[0])?;
            let Type::ConstrainedPrimitive(name, constraints) = &newtype.underlying.node else {
                return Err(test_failure(format!(
                    "Expected constrained primitive type, got: {:?}",
                    newtype.underlying.node
                )));
            };
            assert_eq!(name, "int");
            assert_eq!(constraints.len(), 2);
            assert_eq!(constraints[0].node.key, TypeConstraintKey::Gt);
            assert_eq!(constraints[0].node.value.value, -1);
            assert_eq!(constraints[0].node.value.repr, "-1");
            assert_eq!(constraints[1].node.key, TypeConstraintKey::Lt);
            assert_eq!(constraints[1].node.value.value, 10);
            Ok(())
        },
    },
    ParseCase {
        name: "test_parse_constrained_primitive_float_accepts_integer_literal_constraint",
        source: "type UnitRatio = newtype float[ge=0, le=1]\n",
        check: |_source, program| {
            let newtype = require_newtype_decl(&program.declarations[0])?;
            let Type::ConstrainedPrimitive(name, constraints) = &newtype.underlying.node else {
                return Err(test_failure(format!(
                    "Expected constrained primitive type, got: {:?}",
                    newtype.underlying.node
                )));
            };
            assert_eq!(name, "float");
            assert_eq!(constraints.len(), 2);
            assert_eq!(constraints[0].node.key, TypeConstraintKey::Ge);
            assert_eq!(constraints[1].node.key, TypeConstraintKey::Le);
            Ok(())
        },
    },
    ParseCase {
        name: "test_type_alias_simple",
        source: "type Foo = Bar\n",
        check: |_source, prog| {
            assert_eq!(prog.declarations.len(), 1);
            assert!(
                matches!(prog.declarations[0].node, Declaration::TypeAlias(_)),
                "Expected TypeAlias, got: {:?}",
                prog.declarations[0].node
            );
            Ok(())
        },
    },
    ParseCase {
        name: "test_type_alias_generic",
        source: "pub type Query[T] = AxumQuery[T]\n",
        check: |_source, prog| {
            assert_eq!(prog.declarations.len(), 1);
            let Declaration::TypeAlias(alias) = &prog.declarations[0].node else {
                return Err(test_failure(format!(
                    "Expected TypeAlias, got: {:?}",
                    prog.declarations[0].node
                )));
            };
            assert_eq!(alias.name, "Query");
            assert!(matches!(alias.visibility, Visibility::Public));
            assert_eq!(alias.type_params.len(), 1);
            assert_eq!(alias.type_params[0].name, "T");
            Ok(())
        },
    },
    ParseCase {
        name: "test_callable_single_param_retains_function_type",
        source: r#"
def apply(f: Callable[(int) -> int], x: int) -> int:
  return f(x)
"#,
        check: |_source, program| {
            let function = match &program.declarations[0].node {
                Declaration::Function(function) => function,
                _ => return Err(test_failure("Expected function declaration")),
            };
            let Type::Generic(name, arguments) = &function.params[0].node.ty.node else {
                return Err(test_failure("Expected a callable trait application"));
            };
            assert_eq!(name, incan_lang::lang::callables::NAME);
            let [signature] = arguments.as_slice() else {
                return Err(test_failure("Expected exactly one signature argument"));
            };
            match &signature.node {
                Type::Function(params, ret) => {
                    assert_eq!(
                        params.len(),
                        1,
                        "Callable[(int) -> int] should contain one-arg function type"
                    );
                    assert!(matches!(params[0].node, Type::Simple(ref name) if name == "int"));
                    assert!(matches!(ret.node, Type::Simple(ref name) if name == "int"));
                }
                other => {
                    return Err(test_failure(format!(
                        "Expected a function-type argument, got: {other:?}"
                    )));
                }
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_callable_zero_param_retains_function_type",
        source: r#"
def invoke(f: Callable[() -> int]) -> int:
  return f()
"#,
        check: |_source, program| {
            let function = match &program.declarations[0].node {
                Declaration::Function(function) => function,
                _ => return Err(test_failure("Expected function declaration")),
            };
            let Type::Generic(name, arguments) = &function.params[0].node.ty.node else {
                return Err(test_failure("Expected a callable trait application"));
            };
            assert_eq!(name, incan_lang::lang::callables::NAME);
            let [signature] = arguments.as_slice() else {
                return Err(test_failure("Expected exactly one signature argument"));
            };
            match &signature.node {
                Type::Function(params, ret) => {
                    assert!(
                        params.is_empty(),
                        "Callable[() -> int] should contain zero-arg function type"
                    );
                    assert!(matches!(ret.node, Type::Simple(ref name) if name == "int"));
                }
                other => {
                    return Err(test_failure(format!(
                        "Expected a function-type argument, got: {other:?}"
                    )));
                }
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_callable_multi_param_retains_function_type",
        source: r#"
def check(f: Callable[(int, str) -> bool]) -> None:
  pass
"#,
        check: |_source, program| {
            let function = match &program.declarations[0].node {
                Declaration::Function(function) => function,
                _ => return Err(test_failure("Expected function declaration")),
            };
            let Type::Generic(name, arguments) = &function.params[0].node.ty.node else {
                return Err(test_failure("Expected a callable trait application"));
            };
            assert_eq!(name, incan_lang::lang::callables::NAME);
            let [signature] = arguments.as_slice() else {
                return Err(test_failure("Expected exactly one signature argument"));
            };
            match &signature.node {
                Type::Function(params, ret) => {
                    assert_eq!(
                        params.len(),
                        2,
                        "Callable[(int, str) -> bool] should contain two-arg function type"
                    );
                    assert!(matches!(params[0].node, Type::Simple(ref name) if name == "int"));
                    assert!(matches!(params[1].node, Type::Simple(ref name) if name == "str"));
                    assert!(matches!(ret.node, Type::Simple(ref name) if name == "bool"));
                }
                other => {
                    return Err(test_failure(format!(
                        "Expected a function-type argument, got: {other:?}"
                    )));
                }
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_function_type_accepts_reference_params",
        source: r#"
class Box:
  value: int

def decorate(f: (&Box, &mut Box) -> int) -> (&Box) -> int:
  return f
"#,
        check: |_source, program| {
            let function = match &program.declarations[1].node {
                Declaration::Function(function) => function,
                _ => return Err(test_failure("Expected function declaration")),
            };
            let first_param = &function.params[0].node;
            match &first_param.ty.node {
                Type::Function(params, _) => {
                    assert!(matches!(params[0].node, Type::Ref(_)));
                    assert!(matches!(params[1].node, Type::RefMut(_)));
                }
                other => return Err(test_failure(format!("Expected function type, got: {other:?}"))),
            }
            Ok(())
        },
    },
    // Issue #1790: a callable type marks the parameter whose changes the caller sees with `mut`, as a `def` does, in
    // the accepted and in the returned shape alike.
    ParseCase {
        name: "test_function_type_accepts_mut_marked_params",
        source: r#"
class Counter:
  value: int

def keep(func: (mut Counter, int) -> int) -> (mut Counter, int) -> int:
  return func
"#,
        check: |_source, program| {
            let function = require_function_decl(&program.declarations[1])?;
            for shape in [&function.params[0].node.ty.node, &function.return_type.node] {
                assert!(
                    matches!(shape, Type::Function(params, ret)
                if matches!(params.as_slice(), [receiver, value]
                    if matches!(&receiver.node, Type::MutParam(inner) if matches!(&inner.node, Type::Simple(name) if name == "Counter"))
                        && matches!(&value.node, Type::Simple(name) if name == "int"))
                    && matches!(&ret.node, Type::Simple(name) if name == "int")),
                    "expected `(mut Counter, int) -> int` with the receiver marked, got {shape:?}"
                );
                assert_eq!(shape.to_string(), "(mut Counter, int) -> int");
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_union_pipe_return_type_desugars_to_canonical_generic",
        source: r#"
def parse_value(raw: str) -> int | str:
  return raw
"#,
        check: |_source, program| {
            let function = require_function_decl(&program.declarations[0])?;
            match &function.return_type.node {
                Type::Generic(name, args) => {
                    assert_eq!(name, "Union");
                    assert_eq!(args.len(), 2);
                    assert!(matches!(args[0].node, Type::Simple(ref name) if name == "int"));
                    assert!(matches!(args[1].node, Type::Simple(ref name) if name == "str"));
                }
                other => {
                    return Err(test_failure(format!(
                        "Expected canonical Union generic, got: {other:?}"
                    )));
                }
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_union_pipe_inside_generic_binds_looser_than_type_args",
        source: r#"
def load_values() -> List[int | str]:
  return []
"#,
        check: |_source, program| {
            let function = require_function_decl(&program.declarations[0])?;
            match &function.return_type.node {
                Type::Generic(name, args) => {
                    assert_eq!(name, "List");
                    assert_eq!(args.len(), 1);
                    match &args[0].node {
                        Type::Generic(name, members) => {
                            assert_eq!(name, "Union");
                            assert_eq!(members.len(), 2);
                            assert!(matches!(members[0].node, Type::Simple(ref name) if name == "int"));
                            assert!(matches!(members[1].node, Type::Simple(ref name) if name == "str"));
                        }
                        other => {
                            return Err(test_failure(format!(
                                "Expected nested canonical Union generic, got: {other:?}"
                            )));
                        }
                    }
                }
                other => return Err(test_failure(format!("Expected List generic, got: {other:?}"))),
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_union_pipe_accepts_none_member_in_annotation",
        source: r#"
def maybe_name() -> str | None:
  return None
"#,
        check: |_source, program| {
            let function = require_function_decl(&program.declarations[0])?;
            match &function.return_type.node {
                Type::Generic(name, args) => {
                    assert_eq!(name, "Union");
                    assert_eq!(args.len(), 2);
                    assert!(matches!(args[0].node, Type::Simple(ref name) if name == "str"));
                    assert!(matches!(args[1].node, Type::Simple(ref name) if name == "None"));
                }
                other => {
                    return Err(test_failure(format!(
                        "Expected canonical Union generic containing None, got: {other:?}"
                    )));
                }
            }
            Ok(())
        },
    },
    ParseCase {
        name: "test_union_pipe_flattens_nested_union_and_preserves_duplicates",
        source: r#"
def parse_value() -> int | Union[str, int] | None | str:
  return 1
"#,
        check: |_source, program| {
            let function = require_function_decl(&program.declarations[0])?;
            match &function.return_type.node {
                Type::Generic(name, args) => {
                    assert_eq!(name, "Union");
                    let names: Vec<_> = args
                        .iter()
                        .map(|arg| match &arg.node {
                            Type::Simple(name) => Ok(name.as_str()),
                            other => Err(test_failure(format!("Expected simple union member, got: {other:?}"))),
                        })
                        .collect::<Result<_, _>>()?;
                    assert_eq!(names, vec!["int", "str", "int", "None", "str"]);
                }
                other => {
                    return Err(test_failure(format!(
                        "Expected flattened canonical Union generic, got: {other:?}"
                    )));
                }
            }
            Ok(())
        },
    },
];

#[test]
fn type_bound_refusal_cases() {
    run_refusal_cases(TYPE_BOUND_REFUSAL_CASES);
}

const TYPE_BOUND_REFUSAL_CASES: &[RefusalCase] = &[
    RefusalCase {
        name: "test_parse_constrained_primitive_rejects_duplicate_key",
        source: "type Bad = newtype int[ge=0, ge=1]\n",
        check: |_source, errs| {
            assert!(
                errs.iter()
                    .any(|err| err.message.contains("Duplicate constrained primitive key `ge`")),
                "Expected duplicate constraint key error, got: {:?}",
                errs.iter().map(|err| &err.message).collect::<Vec<_>>()
            );
        },
    },
    RefusalCase {
        name: "test_parse_constrained_primitive_rejects_unsupported_key",
        source: "type Bad = newtype int[min=0]\n",
        check: |_source, errs| {
            assert!(
                errs.iter()
                    .any(|err| err.message.contains("Unsupported constrained primitive key `min`")),
                "Expected unsupported constraint key error, got: {:?}",
                errs.iter().map(|err| &err.message).collect::<Vec<_>>()
            );
        },
    },
    RefusalCase {
        name: "test_parse_constrained_primitive_rejects_empty_constraint_block",
        source: "type Bad = newtype int[]\n",
        check: |_source, errs| {
            assert!(
                errs.iter()
                    .any(|err| err.message.contains("requires at least one constraint")),
                "Expected empty constraint block error, got: {:?}",
                errs.iter().map(|err| &err.message).collect::<Vec<_>>()
            );
        },
    },
    RefusalCase {
        name: "test_parse_constrained_primitive_rejects_second_constraint_block",
        source: "type Bad = newtype int[ge=0][lt=10]\n",
        check: |_source, errs| {
            assert!(
                errs.iter()
                    .any(|err| err.message.contains("Only one constraint block is allowed")),
                "Expected second constraint block error, got: {:?}",
                errs.iter().map(|err| &err.message).collect::<Vec<_>>()
            );
        },
    },
    RefusalCase {
        name: "test_parse_constrained_primitive_rejects_non_integer_literal_value",
        source: "type Bad = newtype int[ge=MIN_VALUE]\n",
        check: |_source, errs| {
            assert!(
                errs.iter()
                    .any(|err| err.message.contains("Expected integer literal constraint value")),
                "Expected integer literal constraint value error, got: {:?}",
                errs.iter().map(|err| &err.message).collect::<Vec<_>>()
            );
        },
    },
    RefusalCase {
        name: "test_retired_callable_spelling_carries_migration_code",
        source: r#"
def bad(f: Callable1[int, str]) -> None:
  pass
"#,
        check: |_source, errs| {
            assert!(
                errs.iter().any(|err| err.stable_code() == Some("INCAN-T0146")),
                "Expected Callable arity error, got: {:?}",
                errs.iter().map(|err| &err.message).collect::<Vec<_>>()
            );
        },
    },
];
