//! Prepare nominal payloads and closed-set aliases from authored error declarations.

use incan_lang::lang::{
    decorators::{self, DecoratorId},
    stdlib::json_diagnostics,
    traits::{self, TraitId},
    types::{
        UNION_TYPE_NAME,
        collections::{self, CollectionTypeId},
        ownership::OwnershipMode,
    },
};

use crate::ast::{
    AssignmentStmt, BindingKind, CallArg, Declaration, Decorator, ErrorCaseDecl, ErrorCaseModel, ErrorDecl,
    ErrorDefinition, ErrorMemberDecl, Expr, FStringFormat, FStringPart, FieldDecl, ImportPath, Literal, MethodDecl,
    ModelDecl, Param, ParamKind, Program, Receiver, Span, Spanned, Statement, TraitBound, Type, TypeAliasDecl,
    TypeParam, Visibility,
};
use crate::diagnostics::CompileError;

/// Prepare only modules with error declarations. The generated aliases keep the original qualified case names;
/// model storage names distinguish a case's own declaration from every family or alias that selects it.
pub fn project_error_declarations(program: &mut Program) -> Result<(), CompileError> {
    project_declarations(&mut program.declarations)
}

/// Attach private registration storage to the standard decoder's unit case after projecting its authored API.
pub fn register_standard_json_aggregate(program: &mut Program) {
    let path = [json_diagnostics::DECODE_ERROR, json_diagnostics::MULTIPLE];
    for declaration in &mut program.declarations {
        let Declaration::Model(model) = &mut declaration.node else {
            continue;
        };
        let Some(case) = &model.error_case else { continue };
        if case.path.as_slice() != path || !model.fields.is_empty() {
            continue;
        }
        let span = projected_span(declaration.span, json_diagnostics::MEMBERS_FIELD);
        let member = Spanned::new(Type::Simple(json_diagnostics::DECODE_ERROR.into()), span);
        let ty = Type::Generic(collections::as_str(CollectionTypeId::List).into(), vec![member]);
        model.fields.push(Spanned::new(
            FieldDecl {
                visibility: Visibility::Private,
                name: json_diagnostics::MEMBERS_FIELD.into(),
                metadata: crate::ast::FieldMetadata::default(),
                ty: Spanned::new(ty.clone(), span),
                default: Some(Spanned::new(Expr::List(Vec::new()), span)),
            },
            span,
        ));
        let factory_span = projected_span(declaration.span, json_diagnostics::RETAIN_METHOD);
        let trait_span = projected_span(declaration.span, json_diagnostics::REGISTER_TRAIT);
        let adoption = TraitBound {
            name: json_diagnostics::REGISTER_TRAIT.into(),
            name_span: trait_span,
            type_args: Vec::new(),
        };
        model.traits.push(Spanned::new(adoption, trait_span));
        model.methods.push(Spanned::new(
            json_registration_factory(&model.name, ty, factory_span),
            factory_span,
        ));
    }
}

/// Construct the case inside its owning model so ordinary private field checks still protect its registration.
fn json_registration_factory(case: &str, members_type: Type, span: Span) -> MethodDecl {
    let static_method = decorators::as_str(DecoratorId::StaticMethod);
    let members = "values";
    // Both the transfer and its Copy decision belong to the factory's expansion. The nested ranges keep the
    // constructor and its argument distinct while letting ownership authenticate each containing source region.
    let constructor_span = Span {
        start: (span.start + 1).min(span.end),
        ..span
    };
    let value_span = Span {
        end: (constructor_span.start + 1).min(constructor_span.end),
        ..constructor_span
    };
    let parameter = Param {
        is_mut: false,
        kind: ParamKind::Normal,
        name: members.into(),
        ty: Spanned::new(
            Type::Generic(
                OwnershipMode::Owned.as_str().into(),
                vec![Spanned::new(members_type, span)],
            ),
            projected_span(span, "registration-param-type"),
        ),
        default: None,
    };
    let constructor = Expr::Call(
        Box::new(Spanned::new(
            Expr::Ident(case.into()),
            projected_span(span, "registration-case"),
        )),
        Vec::new(),
        vec![CallArg::Named(
            Spanned::new(
                json_diagnostics::MEMBERS_FIELD.into(),
                projected_span(span, "registration-field"),
            ),
            Spanned::new(Expr::Ident(members.into()), value_span),
        )],
    );
    MethodDecl {
        visibility: Visibility::Private,
        decorators: vec![Spanned::new(
            Decorator {
                path: ImportPath::simple(vec![static_method.into()]),
                name: static_method.into(),
                type_args: Vec::new(),
                is_call: false,
                args: Vec::new(),
            },
            projected_span(span, "registration-static"),
        )],
        surface_modifiers: Vec::new(),
        name: json_diagnostics::RETAIN_METHOD.into(),
        type_params: Vec::new(),
        receiver: None,
        receiver_binding: None,
        params: vec![Spanned::new(parameter, projected_span(span, "registration-param"))],
        trait_target: None,
        return_type: Spanned::new(Type::SelfType, projected_span(span, "registration-result")),
        result_source: None,
        body: Some(vec![Spanned::new(
            Statement::Return(Some(Spanned::new(constructor, constructor_span))),
            projected_span(span, "registration-return"),
        )]),
    }
}

/// Expand one compilation-unit or inline-test scope without visiting unrelated function bodies.
fn project_declarations(declarations: &mut Vec<Spanned<Declaration>>) -> Result<(), CompileError> {
    for declaration in declarations.iter_mut() {
        if let Declaration::TestModule(module) = &mut declaration.node {
            project_declarations(&mut module.body)?;
        }
    }
    if declarations
        .iter()
        .all(|declaration| !matches!(declaration.node, Declaration::Error(_)))
    {
        return Ok(());
    }

    let authored = std::mem::take(declarations);
    for declaration in authored {
        let Spanned {
            node,
            span,
            required_features,
            leading_blank_lines,
        } = declaration;
        if let Declaration::Error(error) = node {
            let start = declarations.len();
            project_family(*error, &[], &[], span, true, declarations)?;
            for projected in &mut declarations[start..] {
                projected.required_features.clone_from(&required_features);
            }
        } else {
            declarations.push(Spanned {
                node,
                span,
                required_features,
                leading_blank_lines,
            });
        }
    }
    Ok(())
}

/// Project one family's storage-free type alias and the owned payload layout of each locally defined case.
fn project_family(
    error: ErrorDecl,
    outer: &[String],
    outer_parameters: &[TypeParam],
    span: Span,
    outer_public: bool,
    declarations: &mut Vec<Spanned<Declaration>>,
) -> Result<Spanned<Type>, CompileError> {
    let ErrorDecl {
        visibility,
        decorators,
        name,
        type_params,
        definition,
    } = error;
    let mut path = outer.to_vec();
    path.push(name);
    let mut parameters = outer_parameters.to_vec();
    parameters.extend(type_params);
    let is_public = outer_public && visibility == Visibility::Public;
    let visibility = if is_public {
        Visibility::Public
    } else {
        Visibility::Private
    };
    let family_name = path.join(".");
    let target = match definition {
        ErrorDefinition::Composition(selection) => {
            if let Some(decorator) = decorators.first() {
                return Err(CompileError::syntax(
                    "A composition has no case layout to decorate".into(),
                    decorator.span,
                ));
            }
            selection
        }
        ErrorDefinition::Family {
            parent,
            traits,
            docstring,
            members,
            methods,
        } => {
            if let Some(method) = methods.iter().find(|method| method.node.name == "message") {
                return Err(CompileError::syntax(
                    "Declare an error message on its case".into(),
                    method.span,
                ));
            }
            let mut selected = Vec::new();
            selected.extend(parent);
            for member in members {
                match member.node {
                    ErrorMemberDecl::Case(case) => {
                        let case_alias = format!("{family_name}.{}", case.name);
                        let case_scope = path
                            .iter()
                            .cloned()
                            .chain(std::iter::once(case.name.clone()))
                            .collect::<Vec<_>>();
                        let physical = incan_semantics_core::body_ir::physical_error_case_name(&case_scope);
                        let model = case_model(
                            case_scope,
                            physical.clone(),
                            case,
                            &parameters,
                            &decorators,
                            &traits,
                            &methods,
                            docstring.as_deref(),
                            visibility,
                            member.span,
                        );
                        let storage_span = projected_span(member.span, &physical);
                        declarations.push(Spanned::new(Declaration::Model(model), storage_span));
                        let case_type = applied_type(physical, &parameters, member.span);
                        let alias = TypeAliasDecl {
                            visibility,
                            name: case_alias,
                            type_params: parameters.clone(),
                            target: case_type.clone(),
                            error_role: Some(crate::ast::ErrorAliasRole::Case),
                        };
                        declarations.push(Spanned::new(Declaration::TypeAlias(alias), member.span));
                        selected.push(case_type);
                    }
                    ErrorMemberDecl::Alias(alias) => {
                        let target = applied_type(format!("{family_name}.{}", alias.target), &parameters, member.span);
                        let alias = TypeAliasDecl {
                            visibility,
                            name: format!("{family_name}.{}", alias.name),
                            type_params: parameters.clone(),
                            target,
                            error_role: Some(crate::ast::ErrorAliasRole::Case),
                        };
                        declarations.push(Spanned::new(Declaration::TypeAlias(alias), member.span));
                    }
                    ErrorMemberDecl::Nested(nested) => {
                        selected.push(project_family(
                            nested,
                            &path,
                            &parameters,
                            member.span,
                            is_public,
                            declarations,
                        )?);
                    }
                }
            }
            match selected.as_slice() {
                [] => {
                    return Err(CompileError::syntax(
                        "An error family must select at least one error case".into(),
                        span,
                    ));
                }
                [only] => only.clone(),
                _ => Spanned::new(Type::Generic(UNION_TYPE_NAME.into(), selected), span),
            }
        }
    };

    let selected = applied_type(family_name.clone(), &parameters, span);
    declarations.push(Spanned::new(
        Declaration::TypeAlias(TypeAliasDecl {
            visibility,
            name: family_name,
            type_params: parameters,
            target,
            error_role: Some(crate::ast::ErrorAliasRole::Family),
        }),
        span,
    ));
    Ok(selected)
}

/// Distinguish generated nodes that share diagnostic coordinates with authored declarations and fields.
fn projected_span(span: Span, role: &str) -> Span {
    use sha2::{Digest, Sha256};

    let mut identity = Sha256::new();
    identity.update(b"incan.error-projection/1");
    if let Some(expansion) = span.expansion {
        identity.update(expansion);
    }
    identity.update(role.as_bytes());
    span.with_expansion(Some(identity.finalize().into()))
}

/// Give a qualified unit pattern's selected case a different semantic site from its checked scrutinee type.
pub(crate) fn case_pattern_member_site(pattern: Span, constructor: Span) -> Span {
    if pattern == constructor {
        projected_span(constructor, "unit-case-member")
    } else {
        constructor
    }
}

/// Apply the declaration's own checked generic parameters at a generated alias use.
fn applied_type(name: String, parameters: &[TypeParam], span: Span) -> Spanned<Type> {
    let node = if parameters.is_empty() {
        Type::Simple(name)
    } else {
        Type::Generic(
            name,
            parameters
                .iter()
                .map(|parameter| Spanned::new(Type::Simple(parameter.name.clone()), span))
                .collect(),
        )
    };
    Spanned::new(node, span)
}

/// Reuse model payload checking and the common Error adoption for each defining case.
fn case_model(
    path: Vec<String>,
    name: String,
    case: ErrorCaseDecl,
    parameters: &[TypeParam],
    decorators: &[Spanned<crate::ast::Decorator>],
    traits: &[Spanned<TraitBound>],
    methods: &[Spanned<MethodDecl>],
    documentation: Option<&str>,
    visibility: Visibility,
    span: Span,
) -> ModelDecl {
    let mut traits = traits.to_vec();
    traits.push(Spanned::new(
        TraitBound {
            name: traits::as_str(TraitId::Error).into(),
            name_span: span,
            type_args: Vec::new(),
        },
        span,
    ));
    let message = message_method(&case.name, case.message, &case.fields, span);
    let message_span = message.span;
    ModelDecl {
        visibility,
        decorators: decorators.to_vec(),
        name,
        type_params: parameters.to_vec(),
        rename: None,
        traits,
        docstring: documentation.map(str::to_owned),
        fields: case.fields,
        method_aliases: Vec::new(),
        method_partials: Vec::new(),
        properties: Vec::new(),
        methods: methods.iter().cloned().chain(std::iter::once(message)).collect(),
        error_case: Some(ErrorCaseModel {
            path,
            causes: case.causes,
            message_span,
        }),
    }
}

/// Render a case from the fields it owns. The default uses the same Debug field formatting as a record.
fn message_method(
    name: &str,
    message: Option<Spanned<Expr>>,
    fields: &[Spanned<FieldDecl>],
    span: Span,
) -> Spanned<MethodDecl> {
    let mut body = Vec::new();
    let expression_span = projected_span(span, "message-expression");
    let message = match message {
        Some(expression) => {
            for field in fields {
                let name = &field.node.name;
                if !crate::ast_walk::any_expr_in_expr(
                    &expression.node,
                    |expr| matches!(expr, Expr::Ident(binding) if binding == name),
                ) {
                    continue;
                }
                let ty = Type::Generic(OwnershipMode::Borrowed.as_str().into(), vec![field.node.ty.clone()]);
                body.push(Spanned::new(
                    Statement::Assignment(AssignmentStmt {
                        binding: BindingKind::Let,
                        name: name.clone(),
                        name_span: projected_span(field.span, "message-binding"),
                        ty: Some(Spanned::new(ty, projected_span(field.span, "message-borrow"))),
                        value: field_read(field),
                    }),
                    projected_span(field.span, "message-assignment"),
                ));
            }
            expression
        }
        None if fields.is_empty() => Spanned::new(Expr::Literal(Literal::String(name.into())), expression_span),
        None => {
            let mut parts = vec![FStringPart::Literal(format!("{name} {{ "))];
            for (index, field) in fields.iter().enumerate() {
                let separator = if index == 0 { "" } else { ", " };
                parts.push(FStringPart::Literal(format!("{separator}{}: ", field.node.name)));
                parts.push(FStringPart::Expr {
                    expr: field_read(field),
                    format: FStringFormat::Debug,
                });
            }
            parts.push(FStringPart::Literal(" }".into()));
            Spanned::new(Expr::FString(parts), expression_span)
        }
    };
    body.push(Spanned::new(
        Statement::Return(Some(message)),
        projected_span(span, "message-return"),
    ));
    Spanned::new(
        MethodDecl {
            visibility: Visibility::Public,
            decorators: Vec::new(),
            surface_modifiers: Vec::new(),
            name: "message".into(),
            type_params: Vec::new(),
            receiver: Some(Receiver::Immutable),
            receiver_binding: Some(Spanned::new("self".into(), projected_span(span, "message-self"))),
            params: Vec::new(),
            trait_target: None,
            return_type: Spanned::new(Type::Simple("str".into()), projected_span(span, "message-return-type")),
            result_source: None,
            body: Some(body),
        },
        projected_span(span, "message-method"),
    )
}

/// Borrow a declared error payload field through the same receiver path as an ordinary model method.
fn field_read(field: &Spanned<FieldDecl>) -> Spanned<Expr> {
    Spanned::new(
        Expr::Field(
            Box::new(Spanned::new(
                Expr::SelfExpr,
                projected_span(field.span, "message-field-base"),
            )),
            field.node.name.clone(),
        ),
        projected_span(field.span, "message-field"),
    )
}

#[cfg(test)]
mod tests {
    use super::project_error_declarations;
    use crate::{lexer, parser, typechecker::TypeChecker};

    /// Check case construction, a case annotation, and propagation through the family type.
    #[test]
    fn checks_authored_error_case_projection() -> Result<(), String> {
        let source = r#"
error ConfigurationError:
    Missing(path: str) = f"Missing configuration {path}"

error StartupError:
    Failed(cause: Option[ConfigurationError.Missing]):
        message = "Could not start."
        caused_by = cause


def owned_missing(path: Owned[str]) -> ConfigurationError.Missing:
    return ConfigurationError.Missing(path)


def read_config() -> Result[int, ConfigurationError.Missing]:
    return Err(owned_missing("settings.json"))


def load_config() -> Result[int, ConfigurationError]:
    return Ok(read_config()?)


def main() -> None:
    match load_config():
        Ok(_) => assert false
        Err(failure) => println(failure.message())
"#;
        let (program, checker) = checked_error_program(source)?;
        let module = executable_error_module(&program, &checker);
        let case = module.nominal_declarations.first().ok_or("missing error case layout")?;
        assert_eq!(
            case.canonical.kind,
            incan_semantics_core::SemanticSourceTargetKind::Model
        );
        assert!(module.is_well_formed_nominal_declaration(case), "{case:#?}");
        let wrapper = module
            .nominal_declarations
            .iter()
            .find(|declaration| declaration.fields == ["cause"])
            .ok_or("missing retained case with an upstream field")?;
        let upstream = &wrapper
            .error_diagnostic
            .as_ref()
            .ok_or("missing upstream selection")?
            .upstream_fields;
        assert_eq!(upstream, &wrapper.field_identities);
        plan_error_program(source, &module)
    }

    /// Require the normal planner to consume the checked program and its canonical case layouts.
    fn plan_error_program(source: &str, module: &incan_semantics_core::body_ir::BodyIrModule) -> Result<(), String> {
        let inputs = incan_lowering::SourceInputs {
            sources: vec![source.to_owned()],
            files: vec!["main.incn".to_owned()],
            ..Default::default()
        };
        let outcome = incan_lowering::unit_plan(
            std::slice::from_ref(module),
            &inputs,
            0,
            "program",
            &mut Vec::new(),
            &mut incan_lowering::PlanAdmissions::default(),
        )
        .map_err(|error| error.to_string())?;
        match outcome {
            incan_lowering::UnitPlanning::Complete(Some(plan)) => assert!(!plan.functions.is_empty()),
            incan_lowering::UnitPlanning::Complete(None) => return Err("missing native error program".into()),
            incan_lowering::UnitPlanning::NeedsRuntime(_, requirements) => {
                return Err(format!(
                    "authored error program needs additional runtime {requirements:?}"
                ));
            }
        }
        Ok(())
    }

    /// Retain the defining case carriers through the checked wider family and its payload patterns.
    #[test]
    fn checks_authored_error_case_widening() -> Result<(), String> {
        use incan_semantics_core::body_ir::{StatementKind, TryErrorRouting};

        let source = r#"
error ReadFailure:
    Invalid(path: str) = f"Invalid {path}"
    Unavailable = "Input is unavailable."

error DecodeFailure extends ReadFailure:
    Missing(field: str) = f"Required field {field} is missing."

def read(valid: bool) -> Result[int, ReadFailure]:
    if valid:
        return Ok(41)
    return Err(ReadFailure.Invalid("query"))

def decode(valid: bool) -> Result[int, DecodeFailure]:
    value = read(valid)?
    return Ok(value + 1)

def explain(error: DecodeFailure) -> str:
    match error:
        ReadFailure.Invalid(path) => return path
        ReadFailure.Unavailable => return "unavailable"
        DecodeFailure.Missing(field=field) => return field

def main() -> None:
    match decode(false):
        Ok(_) => assert false
        Err(failure) =>
            println(explain(failure))
            println(failure.message())
"#;
        let (program, checker) = checked_error_program(source)?;
        let module = executable_error_module(&program, &checker);
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == "decode")
            .ok_or("missing decode body")?;
        let routing = body.block.stmts.iter().find_map(|statement| match &statement.kind {
            StatementKind::TryPropagate { error_routing, .. } => Some(error_routing),
            _ => None,
        });
        let Some(TryErrorRouting::ClosedSetWidening {
            source_error_type,
            destination_error_type,
            destination_members,
        }) = routing
        else {
            return Err(format!("missing checked widening witness: {routing:?}"));
        };
        assert_eq!(TryErrorRouting::closed_members(source_error_type).len(), 2);
        assert_eq!(TryErrorRouting::closed_members(destination_error_type).len(), 3);
        assert!(TryErrorRouting::valid_closed_set_widening(
            source_error_type,
            destination_error_type,
            destination_members,
        ));
        plan_error_program(source, &module)
    }

    /// Lower the ordinary checked program to executable Body IR for admission assertions.
    fn executable_error_module(
        program: &crate::ast::Program,
        checker: &TypeChecker,
    ) -> incan_semantics_core::body_ir::BodyIrModule {
        let providers = crate::body_ir::ProviderOperationCatalog::new();
        crate::body_ir::build_body_ir_module(
            program,
            &[],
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

    /// Reopen a checked namespace and construct its original case through an imported alias.
    #[test]
    fn checks_authored_error_case_from_retained_namespace() -> Result<(), String> {
        use crate::typechecker::{CheckedNamespaceInterface, to_atom, to_cell};

        let path = vec!["errors".to_string()];
        let program = error_program("pub error DataError:\n    Invalid(path: str) = path\n")?;
        let mut provider = TypeChecker::new();
        provider.set_current_module_path(Some(path.clone()));
        provider
            .check_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let retained = CheckedNamespaceInterface::from_checked("errors", &path, &program, &provider)?
            .ok_or("provider did not publish its checked error namespace")?;
        let encoded = internal_models_native::encode_namespace_interface(&to_atom(retained.wire_value()?))?;
        let reopened = CheckedNamespaceInterface::from_wire_value(to_cell(
            internal_models_native::decode_namespace_interface(&encoded)?,
        )?)?;
        let mut consumer = TypeChecker::new();
        consumer.register_dependency_module_path_segments("errors", path);
        consumer.select_dependency_interfaces(vec![reopened.installable()?]);
        let caller = error_program(
            r#"
from errors import DataError as Failure

def fail() -> Result[int, Failure]:
    return Err(Failure.Invalid("query"))
"#,
        )?;
        consumer
            .check_test_program_with_imports(&caller, &[("errors", &program)])
            .map_err(|errors| format!("{errors:?}"))?;
        Ok(())
    }

    /// Check the generated constructor's owned handoff in the same source regions as the standard JSON library.
    #[test]
    fn owns_registered_standard_json_failures() -> Result<(), String> {
        let source = r#"
trait _RegisterDecodeFailures:
    def retain(values: Owned[list[JsonDecodeError]]) -> Self

pub error JsonDecodeError:
    Missing = "Missing field."
    Multiple = "Several values failed to decode."

def collect(values: Owned[list[JsonDecodeError]]) -> JsonDecodeError:
    return __IncanErrorCase_15_JsonDecodeError_8_Multiple.retain(values)

def main() -> None:
    println(collect([JsonDecodeError.Missing]).message())
"#;
        let mut program = error_program(source)?;
        super::register_standard_json_aggregate(&mut program);
        let mut checker = TypeChecker::new();
        checker
            .check_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let module = executable_error_module(&program, &checker);
        plan_error_program(source, &module)
    }

    /// Parse and check a projected error program with the ordinary source checker.
    fn checked_error_program(source: &str) -> Result<(crate::ast::Program, TypeChecker), String> {
        let program = error_program(source)?;
        let mut checker = TypeChecker::new();
        checker
            .check_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        Ok((program, checker))
    }

    /// Parse authored source and apply the same projection as the driver.
    fn error_program(source: &str) -> Result<crate::ast::Program, String> {
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let mut program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        project_error_declarations(&mut program).map_err(|error| error.message)?;
        Ok(program)
    }
}
