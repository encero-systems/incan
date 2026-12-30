use super::{
    ApiCallableMetadata, ApiDeclaration, ApiDocstringEntry, ApiDocstringReturn, CHECKED_API_METADATA_SCHEMA_VERSION,
    CheckedApiMetadata, CheckedApiMetadataPackage, CheckedExportKind, CheckedMethod, Declaration, DecoratorArgMetadata,
    DecoratorCallArgMetadata, DecoratorValue, ParameterDefaults, PartialTargetKindExport, SafeMetadataValue,
    TypeChecker, TypeRef, canonical_identity_export, collect_checked_api_metadata, collect_checked_public_exports,
    materialize_checked_api_public_namespaces, method_export_from_api, methods, model_export_from_api,
    type_ref_from_resolved, validate_checked_api_docstrings,
};
use crate::{lexer, parser, typechecker};

mod documentation;
mod public_namespaces;
mod surface_spellings;
mod type_names;

/// Validate fixtures whose signatures contain no internal nominals.
fn validate_docstrings(metadata: CheckedApiMetadata) -> Result<Vec<super::ApiDocstringDiagnostic>, String> {
    let checked = typechecker::TypeCheckInfo::default();
    validate_checked_api_docstrings(&[metadata], |_| Ok(&checked))
}

/// Collect callable-independent metadata with an isolated checker.
fn metadata_for(source: &str) -> Result<CheckedApiMetadata, Vec<crate::diagnostics::CompileError>> {
    metadata_with(source, TypeChecker::new())
}

/// Admit the published standard callable before checking an authored callable annotation.
fn metadata_with_callable_prelude(source: &str) -> Result<CheckedApiMetadata, String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let loaves = typechecker::published_prelude(
        "pub trait Callable[Signature]:\n    pass\n",
        "traits.callable",
        directory.path(),
    )
    .map_err(|error| error.to_string())?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    metadata_with(source, checker).map_err(|errors| format!("{errors:?}"))
}

/// Preserve the checked declarations from the supplied fixture environment.
fn metadata_with(
    source: &str,
    mut checker: TypeChecker,
) -> Result<CheckedApiMetadata, Vec<crate::diagnostics::CompileError>> {
    let tokens = lexer::lex(source)?;
    let program = parser::parse(&tokens)?;
    checker.check_test_program(&program)?;
    Ok(collect_checked_api_metadata(
        &program,
        &checker,
        vec!["demo".to_string()],
    ))
}

fn metadata_for_src_lib(source: &str) -> Result<CheckedApiMetadata, Vec<crate::diagnostics::CompileError>> {
    let tokens = lexer::lex(source)?;
    let program = parser::parse_with_module_path(&tokens, Some("project/src/lib.incn"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker.check_test_program(&program)?;
    Ok(collect_checked_api_metadata(
        &program,
        &checker,
        vec!["lib".to_string()],
    ))
}

/// Every public overload must retain its own authored anchor so nested aliases can prove canonical backing.
#[test]
fn checked_api_preserves_each_overloaded_alias_target() -> Result<(), String> {
    let source = r#"
pub def select(value: int) -> int:
    return value

pub def select(value: str) -> str:
    return value

pub pick = alias select
"#;
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some("alias_repro".to_string()));
    checker.set_current_module_path(Some(vec!["entries".to_string()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&program, &checker);
    let metadata = collect_checked_api_metadata(&program, &checker, vec!["entries".to_string()]);
    let functions = metadata
        .declarations
        .iter()
        .filter_map(|declaration| match declaration {
            ApiDeclaration::Function(function) => Some(function),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), 2, "checked exports: {exports:#?}; API: {metadata:#?}");
    for export in exports.iter().filter(|export| export.name == "select") {
        let identity = export
            .identity
            .canonical
            .as_ref()
            .ok_or("missing canonical overload identity")?;
        assert!(
            functions
                .iter()
                .any(|function| function.name == identity.declaration_name
                    && function.anchor.span == identity.declaration_span),
            "unbacked overload: {identity:#?}; API: {metadata:#?}"
        );
    }
    assert_ne!(functions[0].return_type, functions[1].return_type);
    Ok(())
}

#[test]
fn checked_api_preserves_package_owned_method_identity() -> Result<(), String> {
    let source = r#"
pub class Buffer:
    def getvalue(self) -> int:
        return 1
"#;
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some("std/system".to_string()));
    checker.set_current_module_path(Some(vec!["io".to_string()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let metadata = collect_checked_api_metadata(&program, &checker, vec!["io".to_string()]);
    let method = metadata
        .declarations
        .iter()
        .find_map(|declaration| match declaration {
            ApiDeclaration::Class(class) if class.name == "Buffer" => {
                class.methods.iter().find(|method| method.name == "getvalue")
            }
            _ => None,
        })
        .ok_or("missing checked Buffer.getvalue metadata")?;
    let canonical = method.canonical.as_ref().ok_or("missing canonical method identity")?;

    assert_eq!(canonical.declaration_name, "getvalue");
    assert_eq!(canonical.kind, "method");
    assert_eq!(
        canonical.origin,
        crate::library_manifest::CanonicalIdentityOriginExport::Package {
            library: "std/system".to_string(),
            module_path: vec!["io".to_string()],
        }
    );
    assert_eq!(method_export_from_api(method).canonical.as_ref(), Some(canonical));
    Ok(())
}

#[test]
fn checked_api_metadata_extracts_function_decorator_and_docstring() -> Result<(), String> {
    for (retired, expected) in [
        (
            "@rust.extern\ndef native() -> None:\n    pass\n",
            "`@rust.extern` has been removed; import the Rust function through `rust::` instead",
        ),
        (
            "@rust.allow(\"dead_code\")\ndef helper() -> None:\n    pass\n",
            "`@rust.allow(...)` has been removed because native compilation generates no Rust source to carry it",
        ),
    ] {
        let errors = metadata_for(retired)
            .err()
            .ok_or("expected retired decorator refusal")?;
        assert!(
            errors.iter().any(|error| error.message == expected),
            "expected exact retired decorator diagnostic `{expected}`, got {errors:?}"
        );
    }

    let source = r#"
@marker(kind="test", runner_only=true)
pub def avg(mut values: List[float]) -> float:
    """
    Return the arithmetic mean.

    Args:
        values: Input values.

    Returns:
        float: Mean value.

    Decorators:
        marker: Declares test-runner metadata.
    """
    return 0.0
"#;
    let metadata = metadata_for(source).map_err(|errs| format!("{errs:?}"))?;
    let function = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Function(function) => Some(function),
            _ => None,
        })
        .ok_or_else(|| "expected function metadata".to_string())?;

    assert_eq!(function.name, "avg");
    assert_eq!(function.anchor.id, "demo::avg");
    assert!(function.params[0].is_mut);
    assert_eq!(
        function.docstring.as_deref().map(str::trim),
        Some(
            "Return the arithmetic mean.\n\n    Args:\n        values: Input values.\n\n    Returns:\n        float: Mean value.\n\n    Decorators:\n        marker: Declares test-runner metadata."
        )
    );
    let docstring = function
        .docstring_sections
        .as_ref()
        .ok_or_else(|| "expected parsed docstring sections".to_string())?;
    assert_eq!(docstring.summary.as_deref(), Some("Return the arithmetic mean."));
    assert_eq!(
        docstring.params,
        vec![ApiDocstringEntry {
            name: "values".to_string(),
            description: "Input values.".to_string(),
        }]
    );
    assert_eq!(
        docstring.returns,
        Some(ApiDocstringReturn {
            ty: Some("float".to_string()),
            description: "Mean value.".to_string(),
        })
    );
    assert_eq!(
        docstring.decorators,
        vec![ApiDocstringEntry {
            name: "marker".to_string(),
            description: "Declares test-runner metadata.".to_string(),
        }]
    );
    assert_eq!(function.params.len(), 1);
    assert_eq!(function.decorators.len(), 1);
    assert_eq!(function.decorators[0].path, vec!["marker".to_string()]);
    assert_eq!(
        function.decorators[0].args,
        vec![
            DecoratorArgMetadata::Named {
                name: "kind".to_string(),
                value: DecoratorValue::Literal {
                    value: SafeMetadataValue::String("test".to_string()),
                },
            },
            DecoratorArgMetadata::Named {
                name: "runner_only".to_string(),
                value: DecoratorValue::Literal {
                    value: SafeMetadataValue::Bool(true),
                },
            },
        ]
    );
    Ok(())
}

#[test]
fn checked_api_docstring_validation_reports_signature_drift() -> Result<(), String> {
    let source = r#"
pub def avg(values: List[float]) -> float:
    """
    Return the arithmetic mean.

    Args:
        missing: Stale argument.

    Returns:
        str: Wrong return type.

    Decorators:
        marker: Stale decorator.
    """
    return 0.0
"#;
    let metadata = metadata_for(source).map_err(|errs| format!("{errs:?}"))?;
    let diagnostics = validate_docstrings(metadata)?;
    let messages = diagnostics
        .iter()
        .map(|diagnostic| diagnostic.error.message.as_str())
        .collect::<Vec<_>>();

    assert!(
        messages
            .iter()
            .any(|message| message.contains("documented parameter `missing` does not exist")),
        "expected unknown parameter diagnostic, got {messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("checked parameter `values` is missing")),
        "expected missing checked parameter diagnostic, got {messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("documented return type `str` does not match checked return type `float`")),
        "expected return type drift diagnostic, got {messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("documented decorator `marker` does not exist")),
        "expected decorator drift diagnostic, got {messages:?}"
    );
    Ok(())
}

#[test]
fn checked_api_metadata_preserves_decorated_function_source_signature() -> Result<(), String> {
    let source = r#"
def keep(func: Callable[(int) -> int]) -> Callable[(int) -> int]:
    return func

@keep
pub def decorated(value: int) -> int:
    """Return the input value.

    Args:
        value: Input value.
    """
    return value
"#;
    let metadata = metadata_with_callable_prelude(source)?;
    let function = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Function(function) if function.name == "decorated" => Some(function),
            _ => None,
        })
        .ok_or_else(|| "expected decorated function metadata".to_string())?;

    assert_eq!(function.params.len(), 1);
    assert_eq!(function.params[0].name, "value");
    assert_eq!(
        function.params[0].ty,
        TypeRef::Named {
            origin: None,
            name: "int".to_string(),
        }
    );

    let diagnostics = validate_docstrings(metadata)?;
    assert!(
        diagnostics.is_empty(),
        "expected decorated source signature to satisfy docstring validation, got {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn checked_api_metadata_preserves_generic_decorator_factory_source_signature() -> Result<(), String> {
    let source = r#"
model ColumnExpr:
    name: str

def registered[F](name: str) -> Callable[(F) -> F]:
    return (func) => func

@registered("incql.functions.col")
pub def col(name: str) -> ColumnExpr:
    """Build a column expression.

    Args:
        name: Column name.
    """
    return ColumnExpr(name=name)
"#;
    let metadata = metadata_with_callable_prelude(source)?;
    let function = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Function(function) if function.name == "col" => Some(function),
            _ => None,
        })
        .ok_or_else(|| "expected decorated function metadata".to_string())?;

    assert_eq!(function.params.len(), 1);
    assert_eq!(function.params[0].name, "name");
    assert_eq!(
        function.params[0].ty,
        TypeRef::Named {
            origin: None,
            name: "str".to_string(),
        }
    );
    assert_eq!(
        function.return_type,
        TypeRef::Named {
            origin: None,
            name: "ColumnExpr".to_string(),
        }
    );

    let diagnostics = validate_docstrings(metadata)?;
    assert!(
        diagnostics.is_empty(),
        "expected generic decorator factory source signature to satisfy docstring validation, got {diagnostics:?}"
    );
    Ok(())
}

/// Require the decorator context to retain the callable's complete named parameter and return signature.
fn assert_decorated_callable_signature(callable: &ApiCallableMetadata) {
    assert_eq!(callable.name, "eq");
    assert_eq!(
        callable
            .params
            .iter()
            .map(|param| (param.name.as_str(), &param.ty))
            .collect::<Vec<_>>(),
        vec![
            (
                "left",
                &TypeRef::Named {
                    origin: None,
                    name: "ColumnExpr".to_string()
                }
            ),
            (
                "right",
                &TypeRef::Named {
                    origin: None,
                    name: "ColumnExpr".to_string()
                }
            ),
        ]
    );
    assert_eq!(
        callable.return_type,
        TypeRef::Named {
            origin: None,
            name: "ColumnExpr".to_string()
        }
    );
}

/// Preserve decorated callable context and nested structural arguments without losing checked constant facts.
#[test]
fn checked_api_metadata_projects_decorated_callable_context_issue694() -> Result<(), String> {
    let source = r#"
const EQUAL_FUNCTION_ANCHOR = "substrait.equal"

model ColumnExpr:
    name: str

model FunctionLifecycle:
    since: str
    changed: List[str]
    deprecated: Option[str]

def extension_mapping(name: str, anchor: str) -> str:
    return name

def deterministic_spec(kind: str, lifecycle: FunctionLifecycle, mapping: str) -> str:
    return kind

def registered[F](spec: str) -> Callable[(F) -> F]:
    return (func) => func

@registered(deterministic_spec("scalar", FunctionLifecycle(since="v0.3", changed=[], deprecated=None), extension_mapping("equal", EQUAL_FUNCTION_ANCHOR)))
pub def eq(left: ColumnExpr, right: ColumnExpr) -> ColumnExpr:
    return left
"#;
    let metadata = metadata_with_callable_prelude(source)?;
    let function = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Function(function) if function.name == "eq" => Some(function),
            _ => None,
        })
        .ok_or_else(|| "expected decorated function metadata".to_string())?;
    let decorator = function
        .decorators
        .first()
        .ok_or_else(|| "expected decorator metadata".to_string())?;
    let callable = decorator
        .decorated_callable
        .as_ref()
        .ok_or_else(|| "expected decorated callable context".to_string())?;

    assert_decorated_callable_signature(callable);

    let [
        DecoratorArgMetadata::Positional {
            value: DecoratorValue::Call { callee, args, .. },
        },
    ] = decorator.args.as_slice()
    else {
        return Err(format!(
            "expected structured decorator call metadata, got {decorator:?}"
        ));
    };
    assert_eq!(callee, &vec!["deterministic_spec".to_string()]);
    let lifecycle_args = args
        .iter()
        .find_map(|arg| match arg {
            DecoratorCallArgMetadata::Positional {
                value: DecoratorValue::Call { callee, args, .. },
            } if callee == &vec!["FunctionLifecycle".to_string()] => Some(args),
            _ => None,
        })
        .ok_or_else(|| format!("expected nested lifecycle constructor call metadata, got {args:?}"))?;
    assert!(
        lifecycle_args.iter().any(|arg| matches!(
            arg,
            DecoratorCallArgMetadata::Named {
                name,
                value: DecoratorValue::List { items },
            } if name == "changed" && items.is_empty()
        )),
        "expected lifecycle `changed=[]` metadata, got {lifecycle_args:?}"
    );
    assert!(
        lifecycle_args.iter().any(|arg| matches!(
            arg,
            DecoratorCallArgMetadata::Named {
                name,
                value: DecoratorValue::Literal {
                    value: SafeMetadataValue::None,
                },
            } if name == "deprecated"
        )),
        "expected lifecycle `deprecated=None` metadata, got {lifecycle_args:?}"
    );
    assert!(
        args.iter().any(|arg| matches!(
            arg,
            DecoratorCallArgMetadata::Positional {
                value: DecoratorValue::Call { callee, args, .. },
            } if callee == &vec!["extension_mapping".to_string()]
                && args.iter().any(|arg| matches!(
                    arg,
                    DecoratorCallArgMetadata::Positional {
                        value: DecoratorValue::ConstRef {
                            name,
                            value: Some(SafeMetadataValue::String(value)),
                        },
                    } if name == "EQUAL_FUNCTION_ANCHOR" && value == "substrait.equal"
                ))
        )),
        "expected nested extension mapping call metadata with checked const ref, got {args:?}"
    );
    Ok(())
}

#[test]
fn checked_api_metadata_rejects_non_symbolic_decorator_field_metadata() -> Result<(), String> {
    let source = r#"
model Holder:
    value: str

def holder() -> Holder:
    return Holder(value="equal")

def registered[F](name: str) -> Callable[(F) -> F]:
    return (func) => func

@registered(holder().value)
pub def eq(left: int, right: int) -> int:
    return left
"#;
    let metadata = metadata_with_callable_prelude(source)?;
    let function = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Function(function) if function.name == "eq" => Some(function),
            _ => None,
        })
        .ok_or_else(|| "expected decorated function metadata".to_string())?;
    let [
        DecoratorArgMetadata::Positional {
            value: DecoratorValue::Unsupported { reason },
        },
    ] = function.decorators[0].args.as_slice()
    else {
        return Err(format!(
            "expected non-symbolic field decorator argument to stay unsupported, got {:?}",
            function.decorators[0].args
        ));
    };

    assert_eq!(reason, "decorator field expression is not a symbolic path");
    Ok(())
}

#[test]
fn checked_api_docstring_validation_matches_overloaded_method_by_params() -> Result<(), String> {
    let source = r#"
pub class Writer:
    def write(self, data: bytes) -> Result[int, str]:
        """
        Write raw bytes.

        Args:
            data: Bytes to write.
        """
        return Ok(len(data))

    def write(self, value: u8, _endian: str) -> Result[None, str]:
        return Ok(None)
"#;
    let tokens = lexer::lex(source).map_err(|errs| format!("{errs:?}"))?;
    let program = parser::parse(&tokens).map_err(|errs| format!("{errs:?}"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("ordinary method overloads should check: {errors:?}"))?;
    let class = program
        .declarations
        .iter()
        .find_map(|decl| match &decl.node {
            Declaration::Class(class) => Some(class),
            _ => None,
        })
        .ok_or_else(|| "expected class declaration".to_string())?;
    let checked_methods = vec![
        CheckedMethod {
            read_decorators: Vec::new(),
            ownership: None,
            name: "write".to_string(),
            canonical: None,
            visibility: crate::ast::Visibility::Public,
            alias_of: None,
            type_params: Vec::new(),
            owner_type_param_bounds: Vec::new(),
            receiver: Some(crate::ast::Receiver::Immutable),
            params: vec![
                crate::symbols::CallableParam::named(
                    "value",
                    crate::symbols::ResolvedType::Int,
                    crate::ast::ParamKind::Normal,
                ),
                crate::symbols::CallableParam::named(
                    "_endian",
                    crate::symbols::ResolvedType::Str,
                    crate::ast::ParamKind::Normal,
                ),
            ],
            param_defaults: vec![None, None],
            return_type: crate::symbols::ResolvedType::Unit,
            is_async: false,
            has_body: true,
            made_private: None,
        },
        CheckedMethod {
            read_decorators: Vec::new(),
            ownership: None,
            name: "write".to_string(),
            canonical: None,
            visibility: crate::ast::Visibility::Public,
            alias_of: None,
            type_params: Vec::new(),
            owner_type_param_bounds: Vec::new(),
            receiver: Some(crate::ast::Receiver::Immutable),
            params: vec![crate::symbols::CallableParam::named(
                "data",
                crate::symbols::ResolvedType::Bytes,
                crate::ast::ParamKind::Normal,
            )],
            param_defaults: vec![None],
            return_type: crate::symbols::ResolvedType::Int,
            is_async: false,
            has_body: true,
            made_private: None,
        },
    ];
    let api_methods = methods(
        &class.methods,
        &class.method_aliases,
        &class.method_partials,
        &checked_methods,
        &checker,
        &["demo".to_string()],
        "Writer",
        ParameterDefaults::Public,
    );
    assert_eq!(api_methods.len(), 2);
    assert_eq!(
        api_methods[0]
            .params
            .iter()
            .map(|param| param.name.as_str())
            .collect::<Vec<_>>(),
        vec!["data"]
    );
    assert_eq!(
        api_methods[1]
            .params
            .iter()
            .map(|param| param.name.as_str())
            .collect::<Vec<_>>(),
        vec!["value", "_endian"]
    );

    assert_conflicting_method_overloads_refused()?;
    Ok(())
}

/// Two method overloads whose parameter lists overlap are refused as a declaration conflict (RFC 174).
fn assert_conflicting_method_overloads_refused() -> Result<(), String> {
    let conflicting = r#"
class ConflictingWriter:
    def write(self, value: int) -> int:
        return value

    def write(self, value: int, radix: int = 10) -> int:
        return value + radix
"#;
    let conflicting_tokens = lexer::lex(conflicting).map_err(|errors| format!("{errors:?}"))?;
    let conflicting_program = parser::parse(&conflicting_tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut conflicting_checker = typechecker::TypeChecker::new();
    let conflicts = conflicting_checker
        .check_test_program(&conflicting_program)
        .err()
        .ok_or_else(|| "overlapping method overloads should be refused".to_string())?;
    assert!(
        conflicts
            .iter()
            .any(|error| error.message == "Type 'ConflictingWriter' declares conflicting 'write' method overloads"),
        "expected the RFC 174 declaration conflict, got {conflicts:?}"
    );
    Ok(())
}

#[test]
fn checked_api_docstring_validation_matches_overloaded_method_by_type_shape() -> Result<(), String> {
    let source = r#"
pub class Parser:
    def parse(self, value: str) -> str:
        """
        Parse text.
        """
        return value

    def parse(self, value: bytes) -> bytes:
        """
        Parse bytes.
        """
        return value
"#;
    let tokens = lexer::lex(source).map_err(|errs| format!("{errs:?}"))?;
    let program = parser::parse(&tokens).map_err(|errs| format!("{errs:?}"))?;
    let class = program
        .declarations
        .iter()
        .find_map(|decl| match &decl.node {
            Declaration::Class(class) => Some(class),
            _ => None,
        })
        .ok_or_else(|| "expected class declaration".to_string())?;
    let checked_methods = vec![
        CheckedMethod {
            read_decorators: Vec::new(),
            ownership: None,
            name: "parse".to_string(),
            canonical: None,
            visibility: crate::ast::Visibility::Public,
            alias_of: None,
            type_params: Vec::new(),
            owner_type_param_bounds: Vec::new(),
            receiver: Some(crate::ast::Receiver::Immutable),
            params: vec![crate::symbols::CallableParam::named(
                "value",
                crate::symbols::ResolvedType::Bytes,
                crate::ast::ParamKind::Normal,
            )],
            param_defaults: vec![None],
            return_type: crate::symbols::ResolvedType::Bytes,
            is_async: false,
            has_body: true,
            made_private: None,
        },
        CheckedMethod {
            read_decorators: Vec::new(),
            ownership: None,
            name: "parse".to_string(),
            canonical: None,
            visibility: crate::ast::Visibility::Public,
            alias_of: None,
            type_params: Vec::new(),
            owner_type_param_bounds: Vec::new(),
            receiver: Some(crate::ast::Receiver::Immutable),
            params: vec![crate::symbols::CallableParam::named(
                "value",
                crate::symbols::ResolvedType::Str,
                crate::ast::ParamKind::Normal,
            )],
            param_defaults: vec![None],
            return_type: crate::symbols::ResolvedType::Str,
            is_async: false,
            has_body: true,
            made_private: None,
        },
    ];
    let checker = typechecker::TypeChecker::new();
    let api_methods = methods(
        &class.methods,
        &class.method_aliases,
        &class.method_partials,
        &checked_methods,
        &checker,
        &["demo".to_string()],
        "Parser",
        ParameterDefaults::Public,
    );
    assert_eq!(api_methods.len(), 2);
    assert_eq!(
        api_methods[0].return_type,
        TypeRef::Named {
            origin: None,
            name: "str".to_string()
        }
    );
    assert_eq!(
        api_methods[0].docstring.as_deref().unwrap_or_default().trim(),
        "Parse text."
    );
    assert_eq!(
        api_methods[1].return_type,
        TypeRef::Named {
            origin: None,
            name: "bytes".to_string()
        }
    );
    assert_eq!(
        api_methods[1].docstring.as_deref().unwrap_or_default().trim(),
        "Parse bytes."
    );
    Ok(())
}

#[test]
fn checked_api_docstring_validation_reports_field_drift() -> Result<(), String> {
    let source = r#"
pub model Order:
    """
    Order contract.

    Fields:
        missing: Stale field documentation.
    """
    pub id: int
"#;
    let metadata = metadata_for(source).map_err(|errs| format!("{errs:?}"))?;
    let diagnostics = validate_docstrings(metadata)?;
    let messages = diagnostics
        .iter()
        .map(|diagnostic| diagnostic.error.message.as_str())
        .collect::<Vec<_>>();

    assert!(
        messages
            .iter()
            .any(|message| message.contains("documented field `missing` does not exist")),
        "expected unknown field diagnostic, got {messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("checked field `id` is missing")),
        "expected missing checked field diagnostic, got {messages:?}"
    );
    Ok(())
}

#[test]
fn checked_api_metadata_extracts_model_fields_methods_and_const_values() -> Result<(), String> {
    let source = r#"
pub const DEFAULT_LABEL = "none"

pub trait Labeled:
    def label(self) -> str: ...


@derive(Clone)
pub model Order with Labeled:
    """
    Order contract.
    """
    pub id [description="Stable id", renamed_from=["legacy_id", "order_id"], canonical=false] as "orderId": int
    pub fallback_label: str = DEFAULT_LABEL

    def label(self) -> str:
        """
        Return the display label.
        """
        return DEFAULT_LABEL
"#;
    let metadata = metadata_for(source).map_err(|errs| format!("{errs:?}"))?;
    let konst = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Const(konst) => Some(konst),
            _ => None,
        })
        .ok_or_else(|| "expected const metadata".to_string())?;
    assert_eq!(konst.value, Some(SafeMetadataValue::String("none".to_string())));

    let model = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Model(model) => Some(model),
            _ => None,
        })
        .ok_or_else(|| "expected model metadata".to_string())?;
    assert_eq!(model.docstring.as_deref().map(str::trim), Some("Order contract."));
    assert_eq!(model.traits, vec!["Labeled".to_string()]);
    assert_eq!(model.trait_adoptions.len(), 1);
    assert_eq!(model.trait_adoptions[0].name, "Labeled");
    assert_eq!(
        model.fields.iter().map(|field| field.name.as_str()).collect::<Vec<_>>(),
        vec!["id", "fallback_label"]
    );
    assert_eq!(model.fields[0].alias.as_deref(), Some("orderId"));
    assert_eq!(model.fields[0].description.as_deref(), Some("Stable id"));
    assert_eq!(model.fields[0].record_identity, "1def36ed989f");
    assert!(!model.fields[0].record_canonical);
    assert_eq!(model.fields[0].renamed_from, vec!["legacy_id", "order_id"]);
    assert_eq!(
        model.methods[0].docstring.as_deref().map(str::trim),
        Some("Return the display label.")
    );
    Ok(())
}

#[test]
fn field_record_metadata_round_trips_and_omitted_fields_derive_defaults() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
pub model Customer:
    pub email_address [renamed_from=["email", "primary_email"], canonical=false]: str
"#;
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some("records".to_string()));
    checker.set_current_module_path(Some(vec!["lib".to_string()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&program, &checker);
    let manifest = crate::library_manifest::LibraryManifest::from_checked_exports("records", "0.1.0", &exports);
    let decoded = manifest.round_trip_checked_interface()?;
    let field = decoded
        .exports
        .models
        .first()
        .and_then(|model| model.fields.first())
        .ok_or("missing round-tripped model field")?;
    assert_eq!(field.record_identity, "82244417f956");
    assert!(!field.record_canonical);
    assert_eq!(field.renamed_from, vec!["email", "primary_email"]);

    let mut raw = serde_json::to_value(field)?;
    let fields = raw.as_object_mut().ok_or("missing raw record field")?;
    fields.remove("record_identity");
    fields.remove("record_canonical");
    fields.remove("renamed_from");
    let projected = internal_models_native::library_fact_values::project(&raw)?;
    let field: crate::library_manifest::FieldExport = internal_models_native::library_fact_values::restore(projected)?;
    assert!(field.record_identity.is_empty());
    assert!(field.record_canonical);
    assert!(field.renamed_from.is_empty());
    Ok(())
}

#[test]
fn checked_api_metadata_preserves_same_type_method_aliases() -> Result<(), String> {
    let source = r#"
pub model Measurements:
    pub value: int

    def average(self) -> int:
        return self.value

    mean = alias average
"#;
    let metadata = metadata_for(source).map_err(|errs| format!("{errs:?}"))?;
    let model = metadata
        .declarations
        .iter()
        .find_map(|declaration| match declaration {
            ApiDeclaration::Model(model) => Some(model),
            _ => None,
        })
        .ok_or_else(|| "expected model metadata".to_string())?;
    let mean = model
        .methods
        .iter()
        .find(|method| method.name == "mean")
        .ok_or_else(|| "expected method alias metadata".to_string())?;
    assert_eq!(mean.alias_of.as_deref(), Some("average"));
    assert_eq!(mean.anchor.id, "demo::Measurements.mean");
    assert_eq!(mean.params.len(), 0);
    assert_eq!(
        mean.return_type,
        TypeRef::Named {
            origin: None,
            name: "int".to_string()
        }
    );
    assert_eq!(
        model_export_from_api(model)
            .methods
            .iter()
            .find(|method| method.name == "mean")
            .and_then(|method| method.alias_of.as_deref()),
        Some("average")
    );
    Ok(())
}

#[test]
fn checked_api_metadata_extracts_public_import_alias_targets() -> Result<(), String> {
    let source = r#"
pub from loaf.widgets import Widget as PublicWidget
"#;
    let metadata = metadata_for_src_lib(source).map_err(|errs| format!("{errs:?}"))?;
    let alias = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Alias(alias) => Some(alias),
            _ => None,
        })
        .ok_or_else(|| "expected alias metadata".to_string())?;

    assert_eq!(alias.name, "PublicWidget");
    assert_eq!(alias.anchor.id, "lib::PublicWidget");
    assert!(alias.is_public);
    assert_eq!(
        alias.target_path,
        vec!["crate".to_string(), "widgets".to_string(), "Widget".to_string()]
    );
    Ok(())
}

#[test]
fn checked_api_metadata_marks_implementation_imports_private() -> Result<(), String> {
    let source = "from loaf.widgets import Widget\n";
    let metadata = metadata_for_src_lib(source).map_err(|errs| format!("{errs:?}"))?;
    let alias = metadata
        .declarations
        .iter()
        .find_map(|declaration| match declaration {
            ApiDeclaration::Alias(alias) => Some(alias),
            _ => None,
        })
        .ok_or_else(|| "expected internal alias metadata for registry projection".to_string())?;

    assert_eq!(alias.name, "Widget");
    assert!(!alias.is_public);
    Ok(())
}

#[test]
fn checked_api_metadata_extracts_public_partial_callable_preset() -> Result<(), String> {
    let source = r#"
pub def route(method: str, path: str = "/") -> str:
    return path

pub get = partial route(method="GET")
"#;
    let metadata = metadata_for(source).map_err(|errs| format!("{errs:?}"))?;
    let partial = metadata
        .declarations
        .iter()
        .find_map(|decl| match decl {
            ApiDeclaration::Partial(partial) => Some(partial),
            _ => None,
        })
        .ok_or_else(|| "expected partial metadata".to_string())?;

    assert_eq!(partial.name, "get");
    assert_eq!(partial.anchor.id, "demo::get");
    assert_eq!(partial.target_path, vec!["route".to_string()]);
    assert_eq!(partial.target_kind, PartialTargetKindExport::Function);
    assert_eq!(partial.presets.len(), 1);
    assert_eq!(partial.presets[0].name, "method");
    assert_eq!(
        partial
            .params
            .iter()
            .map(|param| param.name.as_str())
            .collect::<Vec<_>>(),
        vec!["method", "path"]
    );
    assert!(
        partial.params[0].has_default,
        "partial-projected callable params should preserve ordinary default display metadata"
    );
    assert!(
        partial.params[1].has_default,
        "ordinary target defaults should remain visually distinct on partial metadata"
    );
    Ok(())
}

/// Generated validation constructors must survive the API metadata used by standard packages and source interfaces.
#[test]
fn checked_api_preserves_generated_validation_constructor() -> Result<(), String> {
    let source = r#"
@derive(Validate)
pub model Checked:
    pub value: int
    pub label: str = "default"

    def validate(self) -> Result[Checked, str]:
        if self.value > 9:
            return Err("too large")
        return Ok(self)
"#;
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = typechecker::TypeChecker::new();
    checker.set_current_package_identity(Some("std/primitives".into()));
    checker.set_current_module_path(Some(vec!["reflection".into()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&program, &checker);
    let checked = exports
        .iter()
        .find_map(|export| match &export.kind {
            CheckedExportKind::Model(model) => model.methods.iter().find(|method| method.name == "new"),
            _ => None,
        })
        .ok_or("missing checked constructor")?;
    let metadata = collect_checked_api_metadata(&program, &checker, vec!["reflection".into()]);
    let model = metadata
        .declarations
        .iter()
        .find_map(|declaration| match declaration {
            ApiDeclaration::Model(model) => Some(model),
            _ => None,
        })
        .ok_or("missing API model")?;
    let method = model
        .methods
        .iter()
        .find(|method| method.name == "new")
        .ok_or("API metadata discarded the generated validation constructor")?;
    assert_eq!(method.canonical, canonical_identity_export(checked.canonical.as_ref()));
    assert_eq!(method.params.len(), 1);
    assert_eq!(method.params[0].name, "value");
    assert_eq!(method.return_type, type_ref_from_resolved(&checked.return_type));
    assert_eq!(method.receiver, None);
    assert!(method.has_body);
    assert!(method.decorators.is_empty());
    assert_eq!(method.docstring, None);
    assert_eq!(method.anchor.span, model.anchor.span);
    let manifest = model_export_from_api(model);
    let constructor = manifest
        .methods
        .iter()
        .find(|method| method.name == "new")
        .ok_or("manifest discarded the generated constructor")?;
    assert_eq!(constructor.canonical, method.canonical);
    assert_eq!(constructor.params, method.params);
    Ok(())
}

/// Publish a minimal standard package through the checked API projection shared by interfaces and native libraries.
fn standard_validation_fixture()
-> Result<(std::sync::Arc<crate::loaf_index::LoafIndex>, tempfile::TempDir), Box<dyn std::error::Error>> {
    let mut modules = Vec::new();
    let mut checked_exports = Vec::new();
    for (path, source) in [
        (vec!["reflection".to_owned()], VALIDATED_MODEL),
        (
            vec!["primitives".to_owned(), "reflection".to_owned()],
            "pub from loaf.reflection import Checked\n",
        ),
    ] {
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("std/primitives".into()));
        checker.set_current_module_path(Some(path.clone()));
        if path.len() == 1 {
            checker
                .check_test_program(&program)
                .map_err(|errors| format!("{errors:?}"))?;
        } else {
            let dependency_tokens = lexer::lex(VALIDATED_MODEL).map_err(|errors| format!("{errors:?}"))?;
            let dependency = parser::parse(&dependency_tokens).map_err(|errors| format!("{errors:?}"))?;
            checker
                .check_test_program_with_imports(&program, &[("reflection", &dependency)])
                .map_err(|errors| format!("{errors:?}"))?;
        }
        checked_exports.push((path.clone(), collect_checked_public_exports(&program, &checker)));
        modules.push(collect_checked_api_metadata(&program, &checker, path));
    }
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules,
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = crate::library_manifest::LibraryManifest::new("std/primitives", "0.6.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports("std/primitives", &api, &checked_exports)?;
    manifest.contract_metadata.api = Some(api);
    let directory = tempfile::tempdir()?;
    manifest.write_checked_interface(
        &directory
            .path()
            .join(format!("{}.incnlib", incan_loaf_names::artifact_stem("std/primitives"))),
    )?;
    let entry = crate::loaf_index::LoafIndex::standard("std/primitives", directory.path())?;
    Ok((
        std::sync::Arc::new(crate::loaf_index::LoafIndex::new([entry])?),
        directory,
    ))
}

const VALIDATED_MODEL: &str = r#"
@derive(Validate)
pub model Checked:
    pub value: int
    pub label: str = "default"

    def validate(self) -> Result[Checked, str]:
        if self.value > 9:
            return Err("too large")
        return Ok(self)
"#;

/// Local checked construction is the unchanged control for standard-package imports.
#[test]
fn local_validation_constructor_is_accepted() -> Result<(), String> {
    metadata_for(&format!(
        "{VALIDATED_MODEL}\ndef main() -> None:\n    value = Checked.new(value=1)\n    assert value.is_ok()\n"
    ))
    .map_err(|errors| format!("{errors:?}"))?;
    Ok(())
}

/// Both public import paths retain checked construction without granting raw construction.
#[test]
fn standard_validation_constructor_imports_and_raw_refusal() -> Result<(), Box<dyn std::error::Error>> {
    let (loaves, _directory) = standard_validation_fixture()?;
    for import in ["std.primitives.reflection", "std.reflection"] {
        for (call, accepted) in [("Checked.new(value=1)", true), ("Checked(value=1)", false)] {
            let source = format!("from {import} import Checked\ndef main() -> None:\n    value = {call}\n");
            let tokens = lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
            let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            let mut checker = TypeChecker::new();
            checker.set_loaves(loaves.clone());
            let result = checker.check_test_program(&program);
            if accepted {
                result.map_err(|errors| format!("{import}: {errors:?}"))?;
            } else {
                let errors = result.err().ok_or("raw construction unexpectedly accepted")?;
                assert!(
                    errors.iter().any(|error| error
                        .message
                        .contains("Direct construction 'Checked'(...) is not allowed")),
                    "{import}: {errors:?}"
                );
            }
        }
    }
    Ok(())
}
