//! RFC 036 originals with checked module and per-instantiation replacement frames, used exclusively by Body IR.

use super::args::fixed_elements;
use super::{
    BodyBuilder, BodyIrLoweringFacts, IncanCallableParamKind, IncanType, ResolvedType, TypeCheckInfo, ast, bir,
    hir_span, parameter_types,
};
use crate::typechecker::MethodDecoratorReceiverRole;
use incan_lang::lang::decorators;
use std::sync::Arc;

/// The parts of a replacement initializer that its decorator chain adds to the original declaration.
///
/// The initializer is the original declaration without parameters, with this result type, frame and statements: it
/// evaluates the chain once against the original callable value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DecoratorApplication {
    pub(crate) return_type: IncanType,
    pub(crate) locals: Vec<bir::LocalDecl>,
    pub(crate) scopes: Vec<bir::ScopeInfo>,
    pub(crate) block: Arc<bir::Block>,
    pub(crate) callable_representation: Option<bir::CallableRepresentation>,
}

impl DecoratorApplication {
    /// Separate the application from an initializer, whose other fields are its original's.
    pub(crate) fn of(initializer: &bir::Body) -> Self {
        Self {
            return_type: initializer.return_type.clone(),
            locals: initializer.locals.clone(),
            scopes: initializer.scopes.clone(),
            block: Arc::clone(&initializer.block),
            callable_representation: initializer.callable_representation.clone(),
        }
    }

    /// Complete the replacement initializer of this original declaration.
    pub(crate) fn initializer(self, original: &bir::Body) -> bir::Body {
        let mut body = original.clone();
        body.return_type = self.return_type;
        // Applying decorators initializes a callable value synchronously even when the original callable constructs a
        // future. Async-ness belongs only to the separately retained original body.
        body.is_async = false;
        body.locals = self.locals;
        body.params.clear();
        body.param_locals.clear();
        body.scopes = self.scopes;
        body.block = self.block;
        body.callable_representation = self.callable_representation;
        body
    }
}

/// Declare the storage a replacement initializes, under its original declaration's identity.
pub(crate) fn replacement_storage(original: &bir::Body, initializer: bir::Body) -> Option<bir::StaticDeclaration> {
    Some(bir::StaticDeclaration {
        canonical: original.canonical.clone()?,
        ty: initializer.return_type.clone(),
        initial: bir::StaticInitializer::Computed(Box::new(initializer)),
    })
}

/// Admit a checked, nongeneric nominal method chain whose passing signature has unchanged inputs.
pub(super) fn supports_method(method: &ast::MethodDecl, owner: &str, type_info: &TypeCheckInfo) -> bool {
    let Some(binding) = type_info
        .declarations
        .decorated_method_bindings
        .get(&(owner.to_string(), method.name.clone()))
    else {
        return false;
    };
    let (ResolvedType::Function(original, _), ResolvedType::Function(replacement, _)) =
        (&binding.original_unbound_ty, &binding.unbound_ty)
    else {
        return false;
    };
    method.type_params.is_empty()
        && !method.is_async()
        && original.len() == replacement.len()
        && original
            .iter()
            .zip(replacement)
            .all(|(left, right)| left.ty == right.ty && left.is_mut == right.is_mut && left.kind == right.kind)
        && method.decorators.iter().all(|decorator| {
            decorators::from_segments(&decorator.node.path.segments).is_some()
                || decorator.node.path.segments.len() == 1
        })
}

/// Rewrite only shared receiver positions that the existing checker planned for a complete method chain.
/// This operates on Body IR types only; the checker and legacy signature tables are never modified.
pub(super) fn planned_type(ty: IncanType, type_info: &TypeCheckInfo) -> IncanType {
    let mut shapes = Vec::new();
    for (span, slot) in &type_info.declarations.method_decorator_receiver_slots {
        if slot.mutable {
            continue;
        }
        let Some(binding) = type_info.declarations.function_bindings_by_span.get(span) else {
            continue;
        };
        let accepted = binding
            .params
            .first()
            .map(|param| parameter_types::checked_semantic_type(&param.ty, type_info));
        let result = parameter_types::checked_semantic_type(&binding.return_type, type_info);
        let replacements = match slot.role {
            MethodDecoratorReceiverRole::Decorator => vec![accepted, Some(result)],
            MethodDecoratorReceiverRole::Factory => {
                if let IncanType::Function { params, return_type } = result.callable_view_signature() {
                    vec![params.first().map(|param| param.ty.clone()), Some(*return_type.clone())]
                } else {
                    Vec::new()
                }
            }
            MethodDecoratorReceiverRole::Replacement => {
                let original = parameter_types::checked_semantic_type(
                    &ResolvedType::Function(binding.params.clone(), Box::new(binding.return_type.clone())),
                    type_info,
                );
                vec![Some(original)]
            }
        };
        shapes.extend(replacements.into_iter().flatten());
    }
    apply_shared_shapes(ty, &shapes)
}

/// Project the receiver-passing contract inside a checked legacy decorator chain. The chain may only return a
/// declared replacement or the original callable, so those positions keep function-item storage. Other callable
/// positions keep their checked storage and the source-level `Callable` annotation remains authoritative.
fn apply_shared_shapes(ty: IncanType, shapes: &[IncanType]) -> IncanType {
    let signature = ty.callable_view_signature();
    let IncanType::Function { params, return_type } = signature else {
        return ty;
    };
    if shapes.iter().any(|shape| shape.callable_view_signature() == signature) {
        let mut params = params.clone();
        if let Some(receiver) = params.first_mut() {
            receiver.ty = IncanType::Ref(Box::new(receiver.ty.clone()));
        }
        return IncanType::Function {
            params,
            return_type: return_type.clone(),
        };
    }
    let new_result = apply_shared_shapes((**return_type).clone(), shapes);
    let mut new_params = params.clone();
    for parameter in &mut new_params {
        parameter.ty = apply_shared_shapes(parameter.ty.clone(), shapes);
    }
    if new_params == *params && new_result == **return_type {
        ty
    } else {
        IncanType::Function {
            params: new_params,
            return_type: Box::new(new_result),
        }
    }
}

/// Admit checked source callables with an initializer template per generic instantiation, including signatures using
/// declaration binders and overloads keyed on a type bound (`cast[T with Int](expr: Col)`, #1033). Factories retain
/// their validated closed applications; extern delegations cannot bypass the visible replacement.
/// A nongeneric replacement may change required ordinary input types and passing modes; the wrapper retains the
/// original as a separate callable and receives the replacement's checked signature.
pub(super) fn supports_function(
    function: &ast::FunctionDecl,
    span: ast::Span,
    facts: &BodyIrLoweringFacts<'_, '_>,
) -> bool {
    let Some(binding) = facts
        .type_info
        .declarations
        .decorated_function_bindings_by_span
        .get(&span)
    else {
        return false;
    };
    let (ResolvedType::Function(original, original_return), ResolvedType::Function(replacement, replacement_return)) =
        (&binding.original_ty, &binding.ty)
    else {
        return false;
    };
    let type_parameters = function
        .type_params
        .iter()
        .map(|parameter| parameter.name.clone())
        .collect::<Vec<_>>();
    // Open and closed generic signatures alike must keep the original return type.
    let profile = type_parameters.is_empty() || original_return == replacement_return;
    let preserves_inputs = original
        .iter()
        .zip(replacement)
        .all(|(left, right)| left.ty == right.ty && left.is_mut == right.is_mut && left.kind == right.kind);
    let changes_closed_inputs = type_parameters.is_empty()
        && function.params.iter().all(|parameter| parameter.node.default.is_none())
        && original
            .iter()
            .zip(replacement)
            .all(|(left, right)| left.kind == ast::ParamKind::Normal && right.kind == ast::ParamKind::Normal);
    profile
        && original.len() == replacement.len()
        && (preserves_inputs || changes_closed_inputs)
        && function.decorators.iter().all(|decorator| {
            decorators::from_segments(&decorator.node.path.segments).is_some()
                || facts
                    .type_info
                    .declarations
                    .body_ir_decorator_applications
                    .contains_key(&decorator.span)
        })
}

/// Convert an async declaration's logical callable type to the runtime constructor type decorators receive.
///
/// Source checking keeps `async def f() -> T` as a logical `() -> T` plus its async declaration fact. Decorator
/// initialization executes against the actual callable value, whose synchronous invocation constructs
/// `Awaitable[T]`; only this Body IR boundary exposes that carrier.
fn runtime_decorator_callable_type(ty: &ResolvedType, is_async: bool) -> ResolvedType {
    if !is_async {
        return ty.clone();
    }
    let ResolvedType::Function(params, result) = ty else {
        return ty.clone();
    };
    ResolvedType::Function(
        params.clone(),
        Box::new(ResolvedType::Generic("Awaitable".to_string(), vec![(**result).clone()])),
    )
}

/// Retain originals and replacement initializers in source order, replacing their visible bodies with wrappers.
/// Generic signatures retain initializer templates outside module statics, closed together with each callable instance.
pub(super) fn collect(
    program: &ast::Program,
    facts: &BodyIrLoweringFacts<'_, '_>,
    bodies: &mut [bir::Body],
    statics: &mut Vec<bir::StaticDeclaration>,
) -> Vec<bir::DecoratedBinding> {
    let mut retained = Vec::new();
    for declaration in &program.declarations {
        let owner = match &declaration.node {
            ast::Declaration::Class(class) if class.type_params.is_empty() => Some((&class.name, &class.methods)),
            ast::Declaration::Model(model) if model.type_params.is_empty() => Some((&model.name, &model.methods)),
            _ => None,
        };
        if let Some((owner, methods)) = owner {
            for method in methods {
                if !supports_method(&method.node, owner, facts.type_info) {
                    continue;
                }
                let Some(binding) = facts
                    .type_info
                    .declarations
                    .decorated_method_bindings
                    .get(&(owner.clone(), method.node.name.clone()))
                else {
                    continue;
                };
                let Some(body) = bodies.iter_mut().find(|body| body.span == hir_span(method.span)) else {
                    continue;
                };
                retain_binding(
                    &method.node.decorators,
                    method.span,
                    facts,
                    body,
                    parameter_types::checked_semantic_type(&binding.original_unbound_ty, facts.type_info),
                    parameter_types::checked_semantic_type(&binding.unbound_ty, facts.type_info),
                    &mut retained,
                    statics,
                );
            }
        }
        let ast::Declaration::Function(function) = &declaration.node else {
            continue;
        };
        let Some(binding) = facts
            .type_info
            .declarations
            .decorated_function_bindings_by_span
            .get(&declaration.span)
        else {
            continue;
        };
        if !supports_function(function, declaration.span, facts) {
            continue;
        }
        let Some(body) = bodies.iter_mut().find(|body| body.span == hir_span(declaration.span)) else {
            continue;
        };
        let runtime_ty = runtime_decorator_callable_type(&binding.ty, binding.is_async);
        let runtime_original_ty = runtime_decorator_callable_type(&binding.original_ty, binding.is_async);
        let ty = parameter_types::checked_parameter_type(&runtime_ty, facts.type_info, &body.type_parameters);
        let original_ty =
            parameter_types::checked_parameter_type(&runtime_original_ty, facts.type_info, &body.type_parameters);
        retain_binding(
            &function.decorators,
            declaration.span,
            facts,
            body,
            original_ty,
            ty,
            &mut retained,
            statics,
        );
    }
    retained
}

/// Attach a replacement to the original declaration's canonical identity with its checked initialization scope.
/// Generic originals retain the exact initializer template, and only nongeneric replacements become module statics.
#[expect(
    clippy::too_many_arguments,
    reason = "Keep original and replacement signatures and their distinct binding and static outputs explicit at this boundary."
)]
fn retain_binding(
    decorators: &[ast::Spanned<ast::Decorator>],
    span: ast::Span,
    facts: &BodyIrLoweringFacts<'_, '_>,
    body: &mut bir::Body,
    original_ty: IncanType,
    ty: IncanType,
    retained: &mut Vec<bir::DecoratedBinding>,
    statics: &mut Vec<bir::StaticDeclaration>,
) {
    if body.canonical.is_none() {
        return;
    }
    let initializer = initializer(decorators, span, facts, body, &original_ty, &ty);
    let Some(replacement) = replacement_storage(body, initializer) else {
        return;
    };
    let original_body = body.clone();
    if let Some(wrapper) = wrapper(&original_body, &replacement) {
        *body = wrapper;
        let initializer = if original_body.type_parameters.is_empty() {
            None
        } else if let bir::StaticInitializer::Computed(initializer) = &replacement.initial {
            Some(initializer.clone())
        } else {
            return;
        };
        let module_static = initializer.is_none();
        retained.push(bir::DecoratedBinding {
            original_body,
            initializer,
            initialization: if module_static {
                bir::DecoratedInitialization::ModuleStorage
            } else {
                bir::DecoratedInitialization::PerInstantiation
            },
        });
        if module_static {
            statics.push(replacement);
        }
    }
}

/// Compute a decorator chain bottom-up from an explicitly identified original callable, without rechecking source.
fn initializer(
    decorators: &[ast::Spanned<ast::Decorator>],
    span: ast::Span,
    facts: &BodyIrLoweringFacts<'_, '_>,
    original: &bir::Body,
    original_ty: &IncanType,
    replacement_ty: &IncanType,
) -> bir::Body {
    let mut builder = BodyBuilder::new(facts, replacement_ty.clone());
    builder.type_parameters = original.type_parameters.clone();
    builder.shared_method_chain = original
        .locals
        .first()
        .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Receiver { mutable: false }));
    let scope = builder.new_scope(None, hir_span(span));
    let mut statements = Vec::new();

    // ---- Context: the original callable with its checked passing parameters ----
    let mut parameters = original.params.clone();
    let IncanType::Function {
        params: original_parameters,
        ..
    } = original_ty
    else {
        return original.clone();
    };
    for (parameter, ty) in parameters.iter_mut().zip(original_parameters) {
        if ty.kind == IncanCallableParamKind::Normal {
            parameter.ty = ty.ty.clone();
        }
        parameter.kind = ty.kind;
        parameter.mutable = ty.is_mut;
        parameter.native_owned = ty.native_owned;
        parameter.local = builder.new_temp(parameter.ty.clone(), scope, hir_span(span));
    }
    let mut value = builder.push_assign_temp(
        bir::Rvalue::Closure {
            params: parameters,
            captured_operands: Vec::new(),
            body: Box::new(bir::ClosureBody {
                native_storage: None,
                original_callable: original.canonical.clone(),
                function_item: true,
                consumes_environment: false,
                capture_locals: Vec::new(),
                stmts: Vec::new(),
                result: bir::Operand::Constant(bir::Constant::None),
            }),
        },
        original_ty.clone(),
        scope,
        hir_span(span),
        &mut statements,
    );

    // ---- Context: decorators initialize the replacement bottom-up ----
    for decorator in decorators.iter().rev() {
        if decorators::from_segments(&decorator.node.path.segments).is_some() {
            continue;
        }
        let Some(replacement) = lower_application(&mut builder, decorator, value.clone(), scope, &mut statements)
        else {
            break;
        };
        if !builder
            .type_info
            .declarations
            .body_ir_decorator_identity_results
            .contains(&decorator.span)
        {
            value = replacement;
        }
    }

    // ---- Context: the completed once-initialized replacement frame ----
    let returned_type = match &value {
        bir::Operand::Place(operand) if operand.place.projection.is_empty() => operand
            .place
            .local_id()
            .and_then(|local| builder.locals.get(local.index()))
            .map(|local| &local.ty)
            .filter(|ty| {
                matches!(ty, IncanType::Generic { .. })
                    && matches!(ty.callable_view_signature(), IncanType::Function { .. })
            }),
        _ => None,
    };
    let return_type = returned_type.unwrap_or(replacement_ty).clone();
    statements.push(bir::Statement {
        kind: bir::StatementKind::Return { value: Some(value) },
        span: hir_span(span),
    });
    DecoratorApplication {
        return_type,
        locals: builder.locals,
        scopes: builder.scopes,
        block: bir::Block {
            scope,
            stmts: statements,
        }
        .into(),
        callable_representation: Some(bir::CallableRepresentation {
            callable_result_dependency: Default::default(),
            function_pointer_locals: builder.function_pointer_locals,
            closure_holding_locals: Vec::new(),
            closure_holding_parameters: Vec::new(),
            closure_holding_return: false,
        }),
    }
    .initializer(original)
}

/// Lower one validated decorator application, preserving a named refusal for any missing expression or signature.
fn lower_application(
    builder: &mut BodyBuilder<'_, '_>,
    decorator: &ast::Spanned<ast::Decorator>,
    value: bir::Operand,
    scope: bir::ScopeId,
    statements: &mut Vec<bir::Statement>,
) -> Option<bir::Operand> {
    let Some(path) = decorator_expression(decorator) else {
        builder.push_unsupported_stmt(
            "decorator factory arguments".to_string(),
            hir_span(decorator.span),
            statements,
        );
        return None;
    };

    // ---- Context: the factory's result after checked decorator substitution ----
    if let Some(application) = builder
        .type_info
        .declarations
        .body_ir_decorator_applications
        .get(&decorator.span)
    {
        let ty = crate::resolved_type_subst::substitute_resolved_type(
            &application.callable_type,
            &application.type_bindings,
        );
        builder.type_overrides.insert(decorator.span, builder.checked_type(&ty));
    }
    let marks = FrameMarks::of(builder, statements);
    let callable = builder.lower_expr_to_operand(&path, scope, statements);
    let callable_type = builder.resolve_ty(decorator.span);
    let IncanType::Function { return_type, .. } = callable_type.callable_view_signature() else {
        builder.push_unsupported_stmt(
            "decorator callable signature".to_string(),
            hir_span(decorator.span),
            statements,
        );
        return None;
    };
    let mut result_type = return_type.as_ref().clone();
    if !decorator.node.is_call {
        builder
            .lowering_facts
            .retain_stored_return(builder.type_info.resolved_identity(decorator.span), &mut result_type);
    }
    let bir::Operand::Place(operand) = callable else {
        builder.push_unsupported_stmt(
            "decorator callable value".to_string(),
            hir_span(decorator.span),
            statements,
        );
        return None;
    };

    // ---- Context: apply the returned callable to the current initialized binding ----
    let target = match marks.forwarded_function(builder, statements, &operand.place) {
        Some(named) => bir::CallableTarget::Named(named),
        None => bir::CallableTarget::Local(bir::LocalCallableTarget {
            operand,
            binding: bir::ArgumentBinding::resolved_positional(1),
        }),
    };
    let callee = bir::Callee::Function(target);
    Some(builder.push_call_temp(
        callee,
        fixed_elements(vec![value]),
        result_type,
        scope,
        hir_span(decorator.span),
        false,
        statements,
    ))
}

/// How far a frame's locals, scopes and statements reached before one decorator expression was lowered.
struct FrameMarks {
    locals: usize,
    scopes: usize,
    statements: usize,
    next_local: u32,
    next_scope: u32,
}

impl FrameMarks {
    /// The builder's current counts of locals, scopes and `statements`, and its next local and scope numbers.
    fn of(builder: &BodyBuilder<'_, '_>, statements: &[bir::Statement]) -> Self {
        Self {
            locals: builder.locals.len(),
            scopes: builder.scopes.len(),
            statements: statements.len(),
            next_local: builder.next_local,
            next_scope: builder.next_scope,
        }
    }

    /// The named function a decorator expression only forwards to, with the frame taken back to these marks.
    ///
    /// A decorator naming a function lowers to a callable value whose one statement calls that function with its one
    /// input. Applying the function directly evaluates the same call, so the initializer keeps neither the value nor
    /// its frame: every binding the decorator applies to would otherwise carry its own copy.
    fn forwarded_function(
        &self,
        builder: &mut BodyBuilder<'_, '_>,
        statements: &mut Vec<bir::Statement>,
        callable: &bir::Place,
    ) -> Option<bir::NamedCallableTarget> {
        let [statement] = &statements[self.statements..] else {
            return None;
        };
        let bir::StatementKind::Assign {
            place,
            rvalue:
                bir::Rvalue::Closure {
                    params,
                    captured_operands,
                    body,
                },
        } = &statement.kind
        else {
            return None;
        };
        // A mutable parameter lends its input; only an input passed as it is forwards unchanged.
        let [param] = params.as_slice() else {
            return None;
        };
        if param.mutable {
            return None;
        }
        let [call] = body.stmts.as_slice() else {
            return None;
        };
        let bir::StatementKind::Call {
            destination: Some(destination),
            callee: bir::Callee::Function(bir::CallableTarget::Named(named)),
            args,
            ..
        } = &call.kind
        else {
            return None;
        };
        let forwards_its_input = matches!(
            args.as_slice(),
            [bir::ArgumentElement::One(bir::Operand::Place(input))]
                if input.place.projection.is_empty() && input.place.local_id() == Some(param.local)
        );
        let returns_the_call = matches!(
            &body.result,
            bir::Operand::Place(result) if result.place == *destination
        );
        let fresh = |place: &bir::Place| place.local_id().is_some_and(|local| local.0 >= self.next_local);
        // Locals and scopes are numbered by their position; only a frame whose numbering still is can take them back.
        if self.next_local as usize != self.locals
            || self.next_scope as usize != self.scopes
            || place != callable
            || !place.projection.is_empty()
            || !fresh(place)
            || !captured_operands.is_empty()
            || !body.function_item
            || !body.capture_locals.is_empty()
            || !forwards_its_input
            || !returns_the_call
        {
            return None;
        }
        let named = named.clone();
        statements.truncate(self.statements);
        builder.locals.truncate(self.locals);
        builder.scopes.truncate(self.scopes);
        builder.next_local = self.next_local;
        builder.next_scope = self.next_scope;
        builder
            .function_pointer_locals
            .retain(|local| local.0 < self.next_local);
        Some(named)
    }
}

/// Recreate only the expression the checker already evaluated at this decorator's own span. Its recorded identities,
/// argument bindings and result type remain authoritative; this helper does not resolve or recheck a factory.
fn decorator_expression(decorator: &ast::Spanned<ast::Decorator>) -> Option<ast::Spanned<ast::Expr>> {
    let path = decorator_path_expression(&decorator.node.path.segments, decorator.span)?;
    if !decorator.node.is_call {
        return Some(path);
    }
    let mut arguments = Vec::with_capacity(decorator.node.args.len());
    for argument in &decorator.node.args {
        match argument {
            ast::DecoratorArg::Positional(value) => arguments.push(ast::CallArg::Positional(value.clone())),
            ast::DecoratorArg::Named(name, ast::DecoratorArgValue::Expr(value)) => arguments.push(ast::CallArg::Named(
                ast::Spanned::new(name.clone(), ast::Span::default()),
                value.clone(),
            )),
            ast::DecoratorArg::Named(_, ast::DecoratorArgValue::Type(_)) => return None,
        }
    }
    let expression = if decorator.node.path.segments.len() > 1 {
        let receiver = decorator_path_expression(
            &decorator.node.path.segments[..decorator.node.path.segments.len() - 1],
            decorator.span,
        )?;
        ast::Expr::MethodCall(
            Box::new(receiver),
            decorator.node.path.segments.last()?.clone(),
            decorator.node.type_args.clone(),
            arguments,
        )
    } else {
        ast::Expr::Call(Box::new(path), decorator.node.type_args.clone(), arguments)
    };
    Some(ast::Spanned::new(expression, decorator.span))
}

/// Rebuild the exact checked identifier/field path of a decorator without resolving any segment from its spelling.
fn decorator_path_expression(segments: &[String], span: ast::Span) -> Option<ast::Spanned<ast::Expr>> {
    let mut segments = segments.iter();
    let mut expression = ast::Spanned::new(ast::Expr::Ident(segments.next()?.clone()), span);
    for segment in segments {
        expression = ast::Spanned::new(ast::Expr::Field(Box::new(expression), segment.clone()), span);
    }
    Some(expression)
}

/// Forward each wrapper input once under its existing checked receiver and ownership contract.
fn forwarded_arguments(body: &bir::Body) -> Vec<bir::Operand> {
    body.params
        .iter()
        .map(|parameter| {
            let fact = match body.locals[parameter.local.index()].origin {
                bir::LocalOrigin::Receiver { mutable: true } => bir::OwnershipFact::MutBorrow,
                bir::LocalOrigin::Receiver { mutable: false } => bir::OwnershipFact::Borrow,
                _ if parameter.mutable => bir::OwnershipFact::MutBorrow,
                _ if parameter.ty.abi_v0_facts().ownership.is_trivially_copy() => bir::OwnershipFact::Copy,
                _ => bir::OwnershipFact::Move,
            };
            bir::Operand::place(bir::Place::from_local(parameter.local), fact, true)
        })
        .collect()
}

/// Build the visible callable with the final checked signature; every invocation reads the initialized replacement.
pub(crate) fn wrapper(original: &bir::Body, replacement: &bir::StaticDeclaration) -> Option<bir::Body> {
    let IncanType::Function { params, return_type } = replacement.ty.callable_view_signature() else {
        return None;
    };
    if params.len() != original.params.len() {
        return None;
    }
    let mut body = original.clone();
    body.return_type = *return_type.clone();
    // The source binding remains async to the checker, but its replacement wrapper is the synchronous future
    // constructor returned by decoration. The separately retained original remains the coroutine producer.
    body.is_async = false;
    body.locals.truncate(body.params.len());
    for (parameter, ty) in body.params.iter_mut().zip(params) {
        if matches!(
            body.locals[parameter.local.index()].origin,
            bir::LocalOrigin::Receiver { .. }
        ) {
            continue;
        }
        if ty.kind == IncanCallableParamKind::Normal {
            parameter.ty = ty.ty.clone();
        }
        parameter.kind = ty.kind;
        parameter.mutable = ty.is_mut;
        parameter.native_owned = ty.native_owned;
        body.locals[parameter.local.index()].ty = parameter.ty.clone();
    }
    let scope = body.block.scope;
    let callable = bir::LocalId(body.locals.len().try_into().ok()?);
    body.locals.push(bir::LocalDecl {
        id: callable,
        name: None,
        identity: None,
        ty: replacement.ty.clone(),
        inferred_loan: false,
        origin: bir::LocalOrigin::Temporary,
        scope,
        span: body.span,
    });
    let result = bir::LocalId(body.locals.len().try_into().ok()?);
    body.locals.push(bir::LocalDecl {
        id: result,
        name: None,
        identity: None,
        ty: body.return_type.clone(),
        inferred_loan: false,
        origin: bir::LocalOrigin::Temporary,
        scope,
        span: body.span,
    });
    let global = bir::GlobalPlace {
        identity: replacement.canonical.clone(),
        ty: replacement.ty.clone(),
        write_policy: bir::GlobalWritePolicy::ReadOnly,
    };
    let argument_values = forwarded_arguments(&body);
    let stmts = wrapper_statements(&body, callable, result, global, argument_values);
    body.block = bir::Block { scope, stmts }.into();
    body.callable_representation = Some(bir::CallableRepresentation {
        callable_result_dependency: Default::default(),
        function_pointer_locals: if matches!(&replacement.ty, IncanType::Function { .. }) {
            vec![callable]
        } else {
            Vec::new()
        },
        closure_holding_locals: Vec::new(),
        closure_holding_parameters: Vec::new(),
        closure_holding_return: false,
    });
    Some(body)
}

/// Invoke the replacement with the wrapper frame and return its result without re-evaluating arguments.
fn wrapper_statements(
    body: &bir::Body,
    callable: bir::LocalId,
    result: bir::LocalId,
    global: bir::GlobalPlace,
    argument_values: Vec<bir::Operand>,
) -> Vec<bir::Statement> {
    vec![
        bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(callable),
                rvalue: bir::Rvalue::Use(bir::Operand::place(
                    bir::Place::from_global(global),
                    bir::OwnershipFact::Copy,
                    false,
                )),
            },
            span: body.span,
        },
        bir::Statement {
            kind: bir::StatementKind::Call {
                destination: Some(bir::Place::from_local(result)),
                callee: bir::Callee::Function(bir::CallableTarget::Local(bir::LocalCallableTarget {
                    operand: bir::PlaceOperand {
                        place: bir::Place::from_local(callable),
                        fact: bir::OwnershipFact::Copy,
                        last_use: true,
                    },
                    binding: bir::ArgumentBinding::resolved_positional(body.params.len()),
                })),
                args: fixed_elements(argument_values),
                may_panic: false,
            },
            span: body.span,
        },
        bir::Statement {
            kind: bir::StatementKind::Return {
                value: Some(bir::Operand::place(
                    bir::Place::from_local(result),
                    bir::OwnershipFact::Move,
                    true,
                )),
            },
            span: body.span,
        },
    ]
}
