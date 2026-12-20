//! Building one `Body` per lowered function or method declaration, including receiver resolution.

use super::{
    AbiV0RuntimeRequirement, BodyBuilder, BodyIrLoweringFacts, CanonicalSymbolId, CompilerNodeId, HirSourceSpan,
    IncanCallableParamKind, IncanType, TypeCheckInfo, ast, bir, decorated_bindings, hir_span, parameter_types,
    registry_descriptions, registry_effects, vector_views,
};
use crate::symbols::ResolvedType;
use crate::typechecker::FunctionBindingInfo;

/// Retain a nominal owner's methods and concrete property getters under their independent checked identities.
pub(super) fn lower_owner_member_bodies(
    methods: &[ast::Spanned<ast::MethodDecl>],
    properties: &[ast::Spanned<ast::PropertyDecl>],
    owner_name: &str,
    receiver_ty: IncanType,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> Vec<bir::Body> {
    let mut bodies = lower_owner_method_bodies(methods, owner_name, receiver_ty.clone(), lowering_facts);
    bodies.extend(lower_owner_property_bodies(
        properties,
        owner_name,
        receiver_ty,
        lowering_facts,
    ));
    bodies
}

/// Lower every non-abstract method in `methods` (owned by the declaration named `owner_name`) into one
/// [`bir::Body`] each, skipping abstract methods (`body: None`) and documented value-returning trait placeholders.
/// Unit no-ops and real default bodies remain executable. `receiver_ty` is the typechecker-equivalent type for a
/// declared receiver: a concrete nominal type for models, classes, newtypes, and enums, or
/// [`IncanType::SelfType`] for trait defaults.
///
/// Exactly five declaration kinds carry a `methods` field -- model, class, trait, newtype, and enum (see
/// `loaves/kernel/incan_syntax/src/ast/decls.rs`) -- and all five reach this function. No kind that carries methods is
/// skipped, which matters because a skipped kind is the one failure this module cannot make visible: every other
/// unsupported construct leaves a `StatementKind::Unsupported` or `Operand::Unknown` marker behind, while a skipped
/// declaration produces no [`bir::Body`] at all and a consumer counting bodies reads the program as fully
/// represented. `every_declaration_kind_that_carries_methods_lowers_its_bodies` pins that.
pub(super) fn lower_owner_method_bodies(
    methods: &[ast::Spanned<ast::MethodDecl>],
    owner_name: &str,
    receiver_ty: IncanType,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> Vec<bir::Body> {
    methods
        .iter()
        .filter_map(|method| {
            if documented_trait_value_placeholder(method, &receiver_ty, lowering_facts.type_info) {
                return None;
            }
            if let Some(body) = lowering_facts.type_info.selected_callable_body(method.span) {
                return Some(body.clone());
            }
            lower_method_body(&method.node, method.span, owner_name, &receiver_ty, lowering_facts)
        })
        .collect()
}

/// Keep a documented, value-returning trait placeholder as an interface slot rather than returning its documentation.
/// A real return and a valid unit no-op remain executable; the parser and legacy method/default tables are unchanged.
fn documented_trait_value_placeholder(
    method: &ast::Spanned<ast::MethodDecl>,
    receiver_ty: &IncanType,
    type_info: &TypeCheckInfo,
) -> bool {
    if receiver_ty != &IncanType::SelfType {
        return false;
    }
    let Some((first, remaining)) = method.node.body.as_deref().and_then(<[_]>::split_first) else {
        return false;
    };
    if !matches!(&first.node, ast::Statement::Expr(expr) if matches!(&expr.node, ast::Expr::Literal(ast::Literal::String(_))))
        || remaining.is_empty()
        || !remaining
            .iter()
            .all(|statement| matches!(statement.node, ast::Statement::Pass))
    {
        return false;
    }
    type_info
        .declarations
        .method_bindings_by_span
        .get(&method.span)
        .is_some_and(|binding| binding.return_type != ResolvedType::Unit)
}

/// Lower each computed property of a model or class into a receiver-only getter body, which a property read calls.
///
/// The canonical getter record supplies its immutable receiver, owner parameters and declared return type. Every
/// owner uses the same checked getter builder; abstract properties have no executable body and lower nothing.
pub(super) fn lower_owner_property_bodies(
    properties: &[ast::Spanned<ast::PropertyDecl>],
    owner_name: &str,
    receiver_ty: IncanType,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> Vec<bir::Body> {
    properties
        .iter()
        .filter_map(|property| super::properties::lower_getter_body(property, owner_name, &receiver_ty, lowering_facts))
        .collect()
}

/// A refusal for a declaration whose binding a user-defined decorator chain replaced (RFC 036), or `None`.
///
/// The checker rebinds the decorated name to the callable the chain returns, initialized once before `main`. Body IR
/// has no representation for that binding: a call through the name still targets this declaration's own body. Lowering
/// the body would run the undecorated function and skip the decorator's effects, so the declaration refuses by name
/// until the rebinding is represented.
fn decorator_rebinding(rebound: bool, name: &str) -> Option<String> {
    rebound.then(|| format!("declaration `{name}` rebound by a user-defined decorator"))
}

/// Lower an ordinary declaration's statements or retain a checked refusal for a rebound declaration.
///
/// A body returns its trailing expression when it has a value-returning type (#2025). A rebound declaration cannot
/// execute its undecorated body, so lowering records the refusal instead.
fn lower_declaration_statements(
    builder: &mut BodyBuilder<'_, '_>,
    refusal: Option<String>,
    source: &[ast::Spanned<ast::Statement>],
    root_scope: bir::ScopeId,
    span: HirSourceSpan,
) -> Vec<bir::Statement> {
    let mut stmts = Vec::new();
    if let Err(reason) = builder.input_body {
        builder.push_unsupported_stmt(reason.to_owned(), span, &mut stmts);
        return stmts;
    }
    match refusal {
        Some(description) => builder.push_unsupported_stmt(description, span, &mut stmts),
        None => {
            builder.lower_block_into(source, root_scope, &mut stmts);
            let owner_return_type = builder.owner_return_type.clone();
            return_trailing_value(&owner_return_type, &mut stmts);
            builder.insert_scope_drops(&mut stmts, root_scope);
            builder.transfer_at_last_reads(&mut stmts);
        }
    }
    stmts
}

/// Lower a computed static's initializer into a body with no parameters that returns the storage carrier
/// ([`bir::StaticInitializer::Computed`]).
///
/// The body returns the initializer expression as a function body returns a value, checked against the static's
/// carrier, under the static's own identity and declaration-span ids. It is not a callable source declaration, so it
/// never joins the module's bodies; a consumer runs it at most once, where legacy initializes the static.
/// A sole local registry with checked literal method descriptions retains its registrations on this same value before
/// publication. No intermediate source computation can observe that bounded profile, so initialization remains
/// once-only. Scope cleanup may follow the terminal return; registrations precede that return without discarding
/// its trailing drop facts.
pub(super) fn lower_static_initializer_body(
    program: &ast::Program,
    storage: &ast::StaticDecl,
    decl_span: ast::Span,
    canonical: &CanonicalSymbolId,
    ty: &IncanType,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> bir::Body {
    let mut builder = BodyBuilder::new(lowering_facts, ty.clone());
    if registry_effects::entry_type(storage, decl_span, lowering_facts.type_info).as_ref() == Some(ty) {
        builder.type_overrides.insert(storage.value.span, ty.clone());
    }
    if registry_descriptions::initialization_type(storage, lowering_facts.type_info).as_ref() == Some(ty)
        && let ast::Expr::MethodCall(receiver, _, _, _) = &storage.value.node
    {
        builder.type_overrides.insert(storage.value.span, ty.clone());
        builder.type_overrides.insert(receiver.span, ty.clone());
    }
    let root_scope = builder.new_scope(None, hir_span(decl_span));
    let source = [ast::Spanned::new(
        ast::Statement::Return(Some(storage.value.clone())),
        storage.value.span,
    )];
    let mut stmts = lower_declaration_statements(&mut builder, None, &source, root_scope, hir_span(decl_span));
    let terminal = stmts
        .iter()
        .rposition(|statement| !matches!(statement.kind, bir::StatementKind::Drop { .. }));
    if let Some(index) = terminal
        && let bir::StatementKind::Return { value: Some(value) } = &stmts[index].kind
    {
        let value = value.clone();
        let returned = stmts.remove(index);
        let mut cleanup = stmts.split_off(index);
        registry_descriptions::append_registrations(&mut builder, program, storage, &value, root_scope, &mut stmts);
        stmts.push(returned);
        stmts.append(&mut cleanup);
    }
    finish_static_initializer_body(builder, canonical, ty, root_scope, hir_span(decl_span), stmts)
}

/// Lower a computed constant's initializer as a computed static's: a body with no parameters that returns the value,
/// under the constant's identity and declaration span. Frozen fields use retained data, so initialization only builds
/// the surrounding model and its handles.
pub(super) fn lower_constant_initializer_body(
    item: &ast::ConstDecl,
    decl_span: ast::Span,
    canonical: &CanonicalSymbolId,
    ty: &IncanType,
    baked: Option<bir::Constant>,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> bir::Body {
    let mut builder = BodyBuilder::new(lowering_facts, ty.clone());
    builder.type_overrides.insert(item.value.span, ty.clone());
    let root_scope = builder.new_scope(None, hir_span(decl_span));
    let stmts = match baked {
        Some(value) => vec![bir::Statement {
            kind: bir::StatementKind::Return {
                value: Some(bir::Operand::Constant(value)),
            },
            span: hir_span(item.value.span),
        }],
        None => {
            let source = [ast::Spanned::new(
                ast::Statement::Return(Some(item.value.clone())),
                item.value.span,
            )];
            lower_declaration_statements(&mut builder, None, &source, root_scope, hir_span(decl_span))
        }
    };
    finish_static_initializer_body(builder, canonical, ty, root_scope, hir_span(decl_span), stmts)
}

/// Finish a compiler-owned static frame, retaining its actual ownership and source/module provenance.
/// Registration effects use the same once-only storage boundary after the original declaration initializers.
pub(super) fn finish_static_initializer_body(
    mut builder: BodyBuilder<'_, '_>,
    canonical: &CanonicalSymbolId,
    ty: &IncanType,
    root_scope: bir::ScopeId,
    span: HirSourceSpan,
    stmts: Vec<bir::Statement>,
) -> bir::Body {
    record_allocator_requirement(&mut builder);
    let named_type_identities =
        builder.finish_type_identities(parameter_types::shared_retained_type_identities(builder.type_info));
    let direct_call_id = CompilerNodeId::declaration_at(builder.module_identity, span);
    bir::Body {
        type_parameters: Vec::new(),
        trait_default_instantiation: None,
        nominal_instantiation: Vec::new(),
        decl_id: direct_call_id.clone(),
        direct_call_id,
        canonical: Some(canonical.clone()),
        implements: Vec::new(),
        name: canonical.declaration_name.clone(),
        span,
        return_type: ty.clone(),
        checked_input_profile: None,
        explicit_input_bindings: std::mem::take(&mut builder.input_local_bindings),
        returned_view: None,
        callable_representation: Some(bir::CallableRepresentation {
            callable_result_dependency: Default::default(),
            function_pointer_locals: builder.function_pointer_locals,
            closure_holding_locals: builder.closure_holding_locals,
            closure_holding_parameters: Vec::new(),
            closure_holding_return: false,
        }),
        named_type_identities,
        locals: builder.locals,
        params: Vec::new(),
        param_locals: Vec::new(),
        scopes: builder.scopes,
        block: bir::Block {
            scope: root_scope,
            stmts,
        }
        .into(),
        runtime_requirements: builder.runtime_requirements,
        panic_facts: builder.panic_facts,
        is_async: false,
        retired_rust_facade_wire: None,
        native_attributes: Vec::new(),
    }
}

/// Lower one function declaration's body into Body IR v0.
pub(super) fn lower_function_body(
    function: &ast::FunctionDecl,
    decl_span: ast::Span,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> bir::Body {
    tracing::trace!(target: "incan::invocation", phase = "body-ir", action = "lower", kind = "function",
        module = lowering_facts.module_identity, owner = %function.name, input = ?decl_span, "compiler work");
    let direct_call_id = CompilerNodeId::declaration_at(lowering_facts.module_identity, decl_span);
    let decl_id = direct_call_id.clone();
    // The bare-name map is a compatibility projection and collapses top-level overloads. A body is one physical
    // declaration, so its parameter types must come from the same span-keyed fact the direct-call identity uses.
    let binding = lowering_facts
        .type_info
        .declarations
        .function_bindings_by_span
        .get(&decl_span);
    let type_parameters = crate::body_ir_parameter_names::source_parameter_names(&function.type_params);
    let shared_method_chain = shared_method_chain(lowering_facts, decl_span);
    let mut owner_return_type = function_return_type(binding, &type_parameters, shared_method_chain, lowering_facts);
    lowering_facts.retain_stored_return(
        binding.and_then(|binding| binding.identity.as_ref()),
        &mut owner_return_type,
    );

    let mut builder = BodyBuilder::new(lowering_facts, owner_return_type.clone());
    let returned_carrier = retained_nominal_callable_result(&builder, &owner_return_type, &function.body);
    if let Some(owner) = binding.and_then(|binding| binding.identity.as_ref()) {
        builder.input_body = lowering_facts.type_info.checked_input_body(owner);
        builder.retain_input_transfer_subjects(function);
    }
    builder.shared_method_chain = shared_method_chain;
    builder.type_parameters = type_parameters;
    let root_scope = builder.new_scope(None, hir_span(decl_span));

    let param_locals = declare_function_parameters(&mut builder, function, binding, decl_span, root_scope);
    let mut params = Vec::with_capacity(function.params.len());
    lower_callable_parameters(
        &mut builder,
        &function.params,
        &param_locals,
        binding,
        root_scope,
        &mut params,
    );
    retain_parameter_ownership(&mut builder, &params, false);
    prepare_result_relations(&mut builder, binding, &params, false);
    let rebound = lowering_facts
        .type_info
        .declarations
        .decorated_function_bindings_by_span
        .contains_key(&decl_span)
        && !decorated_bindings::supports_function(function, decl_span, lowering_facts);
    let mut stmts = lower_declaration_statements(
        &mut builder,
        decorator_rebinding(rebound, &function.name),
        &function.body,
        root_scope,
        hir_span(decl_span),
    );
    builder.retain_empty_collection_context(&stmts);

    if function.is_async() {
        builder.record_runtime_requirement(AbiV0RuntimeRequirement::AsyncRuntime);
    }

    let checked_input_profile = binding.and_then(|binding| binding.identity.as_ref()).and_then(|owner| {
        builder.checked_function_input_profile(owner, function, &params, hir_span(decl_span), &mut stmts)
    });

    record_allocator_requirement(&mut builder);

    let named_type_identities = builder.finish_type_identities(parameter_types::shared_retained_type_identities(
        lowering_facts.type_info,
    ));
    let returned_view = result_dependency(&builder);
    let callable_representation = function_callable_representation(&mut builder, function, decl_span, &param_locals);
    vector_views::retain_vector_inputs(&mut params, &stmts, &builder.vector_view_sources);
    bir::Body {
        type_parameters: builder.type_parameters,
        trait_default_instantiation: None,
        nominal_instantiation: Vec::new(),
        decl_id,
        direct_call_id,
        canonical: binding.and_then(|binding| binding.identity.clone()),
        implements: Vec::new(),
        name: function.name.clone(),
        span: hir_span(decl_span),
        return_type: returned_carrier.unwrap_or(owner_return_type),
        checked_input_profile,
        explicit_input_bindings: std::mem::take(&mut builder.input_local_bindings),
        returned_view,
        callable_representation: Some(callable_representation),
        named_type_identities,
        locals: builder.locals,
        params,
        param_locals,
        scopes: builder.scopes,
        block: bir::Block {
            scope: root_scope,
            stmts,
        }
        .into(),
        runtime_requirements: builder.runtime_requirements,
        panic_facts: builder.panic_facts,
        is_async: function.is_async(),
        retired_rust_facade_wire: None,
        native_attributes: native_attributes(lowering_facts, decl_span),
    }
}
/// Lower one method declaration's body into Body IR v0, or `None` for an abstract method (`body: None` — a trait
/// requirement with no implementation, which has no body to lower).
///
/// Ordinary (non-receiver) method parameters declare with the resolved type the typechecker recorded in
/// [`DeclarationArtifacts::method_bindings_by_span`](
/// crate::typechecker::type_info::DeclarationArtifacts::method_bindings_by_span), keyed by this method's own
/// declaration span (#1121) — mirroring exactly how [`lower_function_body`] consumes `function_bindings` for top-level
/// `def` parameters. This lookup can only miss (falling back to [`IncanType::Unknown`], matching
/// `lower_function_body`'s own fallback) when the typechecker genuinely produced no fact for this declaration, such as
/// a declaration that never reached method signature preparation; it is
/// not the normal path for an ordinarily checked method. This does not change the accuracy of ownership facts computed
/// for actual *reads* of those parameters inside the body: those go through [`BodyBuilder::resolve_ty`] at each read's
/// own span, which is populated uniformly for every checked expression regardless of whether it sits in a function or a
/// method body.
///
/// The `self`/`mut self` receiver, when present, is declared as the body's first local (before ordinary
/// parameters) via [`BodyBuilder::declare_receiver_local`], typed with the typechecker-equivalent `receiver_ty`.
/// A method with `receiver: None` (a static/associated method) lowers with no receiver local at all, identically
/// in shape to a free function's body; its ordinary parameters still resolve through the same binding lookup. With
/// no receiver frame to close a generic owner, such a body lists the owner's type parameters ahead of its own, and a
/// call supplies the owner's arguments from its checked receiver type. A `Self` return names the owner, as a `Self`
/// parameter does.
pub(super) fn lower_method_body(
    method: &ast::MethodDecl,
    decl_span: ast::Span,
    owner_name: &str,
    receiver_ty: &IncanType,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> Option<bir::Body> {
    let body_stmts = method.body.as_ref()?;
    tracing::trace!(target: "incan::invocation", phase = "body-ir", action = "lower", kind = "method",
        module = lowering_facts.module_identity, nominal = owner_name, owner = %method.name, input = ?decl_span, "compiler work");
    let checked_receiver = lowering_facts.type_info.qualify_semantic_type(receiver_ty.clone());
    let receiver_ty = &checked_receiver;

    // Method names are not unique across a module the way top-level function names are (two classes can each
    // declare a method named `new`), so the method's CompilerNodeId is scoped under its owning declaration's name
    // rather than reusing `CompilerNodeId::declaration(module_identity, &method.name)` directly.
    let decl_id = CompilerNodeId::declaration(
        lowering_facts.module_identity,
        &format!("{owner_name}::{}", method.name),
    );
    let direct_call_id = CompilerNodeId::declaration_at(lowering_facts.module_identity, decl_span);
    // Computed getters use their dedicated checked property frame in `lower_getter_body`.
    let binding = lowering_facts
        .type_info
        .declarations
        .method_bindings_by_span
        .get(&decl_span);
    let mut type_parameters = owner_parameter_names(receiver_ty, owner_name, lowering_facts.type_info);
    type_parameters.extend(method.type_params.iter().map(|parameter| parameter.name.clone()));
    let mut return_template = method_return_type(binding, &type_parameters, lowering_facts);
    lowering_facts.retain_stored_return(
        binding.and_then(|binding| binding.identity.as_ref()),
        &mut return_template,
    );
    let owner_return_type = close_self_type(return_template.clone(), receiver_ty);
    let mut builder = BodyBuilder::new(lowering_facts, owner_return_type.clone());
    let returned_carrier = retained_nominal_callable_result(&builder, &owner_return_type, body_stmts);
    if let Some(owner) = binding.and_then(|binding| binding.identity.as_ref()) {
        builder.input_body = lowering_facts.type_info.checked_input_body(owner);
        builder.retain_method_transfer_subjects(method);
    }
    builder.type_parameters = type_parameters;
    builder.retain_newtype_implementation(owner_name);
    let root_scope = builder.new_scope(None, hir_span(decl_span));

    let class_receiver = method.receiver.is_some()
        && parameter_types::retained_nominal_identity(owner_name, lowering_facts.type_info)
            .is_some_and(|owner| owner.kind == incan_semantics_core::SemanticSourceTargetKind::Class);
    let (mut params, param_locals, self_parameters) = lower_method_parameters(
        &mut builder,
        method,
        binding,
        receiver_ty,
        decl_span,
        root_scope,
        class_receiver,
    );
    retain_parameter_ownership(&mut builder, &params, true);
    prepare_result_relations(&mut builder, binding, &params, method.receiver.is_some());
    let rebound = method_is_rebound(method, owner_name, lowering_facts);
    let mut stmts = lower_declaration_statements(
        &mut builder,
        decorator_rebinding(rebound, &method.name),
        body_stmts,
        root_scope,
        hir_span(decl_span),
    );
    builder.retain_empty_collection_context(&stmts);
    if method.is_async() {
        builder.record_runtime_requirement(AbiV0RuntimeRequirement::AsyncRuntime);
    }
    let checked_input_profile = binding.and_then(|binding| binding.identity.as_ref()).and_then(|owner| {
        builder.checked_method_input_profile(owner, method, &params, hir_span(decl_span), &mut stmts)
    });

    record_allocator_requirement(&mut builder);

    let named_type_identities = builder.finish_type_identities(parameter_types::shared_retained_type_identities(
        lowering_facts.type_info,
    ));
    let returned_view = result_dependency(&builder);
    let return_type = method_frame_result(
        &builder,
        returned_carrier,
        class_receiver,
        return_template,
        owner_return_type,
    );
    for (slot, template) in self_parameters {
        params[slot].ty = template;
    }
    vector_views::retain_vector_inputs(&mut params, &stmts, &builder.vector_view_sources);
    Some(bir::Body {
        trait_default_instantiation: None,
        nominal_instantiation: Vec::new(),
        type_parameters: published_method_type_parameters(method, receiver_ty, &builder.type_parameters),
        decl_id,
        direct_call_id,
        canonical: binding.and_then(|binding| binding.identity.clone()),
        implements: implemented_traits(binding, lowering_facts),
        name: method.name.clone(),
        span: hir_span(decl_span),
        return_type,
        checked_input_profile,
        explicit_input_bindings: std::mem::take(&mut builder.input_local_bindings),
        returned_view,
        callable_representation: Some(method_callable_representation(&mut builder, method, &params)),
        named_type_identities,
        locals: builder.locals,
        params,
        param_locals,
        scopes: builder.scopes,
        block: bir::Block {
            scope: root_scope,
            stmts,
        }
        .into(),
        runtime_requirements: builder.runtime_requirements,
        panic_facts: builder.panic_facts,
        is_async: method.is_async(),
        retired_rust_facade_wire: None,
        native_attributes: Vec::new(),
    })
}

/// Keep the selected carrier when possible. A view of the whole receiver returns its actual frame type so
/// an inherited method can retarget the view together with the receiver.
fn method_frame_result(
    builder: &BodyBuilder<'_, '_>,
    carrier: Option<IncanType>,
    class_receiver: bool,
    return_template: IncanType,
    owner_return_type: IncanType,
) -> IncanType {
    let views_receiver = builder
        .returned_view
        .as_ref()
        .is_some_and(|source| source.view.slot == 0 && source.view.component.is_empty() && source.fields.is_empty());
    if let Some(carrier) = carrier {
        carrier
    } else if class_receiver && !views_receiver {
        return_template
    } else {
        owner_return_type
    }
}

/// Keep the concrete adopter when each checked return path supplies the same nominal type.
/// The source signature remains the interface seen by all callers.
fn retained_nominal_callable_result(
    builder: &BodyBuilder<'_, '_>,
    annotation: &IncanType,
    statements: &[ast::Spanned<ast::Statement>],
) -> Option<IncanType> {
    if !matches!(annotation, IncanType::Function { .. }) {
        return None;
    }
    let values = crate::typechecker::capturing_callables::returned_values(statements);
    let (first, rest) = values.split_first()?;
    let ty = builder.type_info.expr_type(first.span)?;
    if !matches!(ty, ResolvedType::Named(_) | ResolvedType::Generic(..))
        || !rest
            .iter()
            .all(|value| builder.type_info.expr_type(value.span) == Some(ty))
    {
        return None;
    }
    Some(builder.checked_type(ty))
}

/// Publish the function's checked callable dependency and closure storage for the already allocated frame.
fn function_callable_representation(
    builder: &mut BodyBuilder<'_, '_>,
    function: &ast::FunctionDecl,
    decl_span: ast::Span,
    param_locals: &[bir::LocalId],
) -> bir::CallableRepresentation {
    bir::CallableRepresentation {
        callable_result_dependency: builder
            .type_info
            .declarations
            .callable_result_dependencies
            .get(&decl_span)
            .copied()
            .unwrap_or_default(),
        function_pointer_locals: std::mem::take(&mut builder.function_pointer_locals),
        closure_holding_locals: std::mem::take(&mut builder.closure_holding_locals),
        closure_holding_parameters: function
            .params
            .iter()
            .zip(param_locals)
            .filter(|(param, _)| builder.type_info.is_closure_holding_param(param.span))
            .map(|(_, local)| *local)
            .collect(),
        closure_holding_return: builder.type_info.is_closure_returning_type(function.return_type.span),
    }
}

/// Publish checked closure storage for authored parameters, pairing them by span because the frame can also hold a
/// receiver. The representation owns the storage facts once the builder has finished lowering the method.
fn method_callable_representation(
    builder: &mut BodyBuilder<'_, '_>,
    method: &ast::MethodDecl,
    params: &[bir::CallableParam],
) -> bir::CallableRepresentation {
    bir::CallableRepresentation {
        callable_result_dependency: Default::default(),
        function_pointer_locals: std::mem::take(&mut builder.function_pointer_locals),
        closure_holding_locals: std::mem::take(&mut builder.closure_holding_locals),
        closure_holding_parameters: method
            .params
            .iter()
            .filter(|param| builder.type_info.is_closure_holding_param(param.span))
            .filter_map(|param| params.iter().find(|retained| retained.span == hir_span(param.span)))
            .map(|param| param.local)
            .collect(),
        closure_holding_return: builder.type_info.is_closure_returning_type(method.return_type.span),
    }
}

/// Record that a body needs the allocator when any of its locals is not trivially Copy.
fn record_allocator_requirement(builder: &mut BodyBuilder<'_, '_>) {
    if builder
        .locals
        .iter()
        .any(|local| !local.ty.abi_v0_facts().ownership.is_trivially_copy())
    {
        builder.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
    }
}

/// Prepare the returned view and retained result source the checked binding's ownership contract declares.
fn prepare_result_relations(
    builder: &mut BodyBuilder<'_, '_>,
    binding: Option<&FunctionBindingInfo>,
    params: &[bir::CallableParam],
    has_receiver: bool,
) {
    let owner = binding.and_then(|binding| binding.identity.as_ref());
    builder.prepare_returned_view(owner, params, has_receiver);
    builder.prepare_retained_result_source(owner, params, has_receiver);
}

/// The native attributes the checker applied to the function declared at `decl_span`.
fn native_attributes(lowering_facts: &BodyIrLoweringFacts<'_, '_>, decl_span: ast::Span) -> Vec<bir::NativeAttribute> {
    lowering_facts
        .type_info
        .declarations
        .native_attribute_applications
        .get(&decl_span)
        .cloned()
        .unwrap_or_default()
}

/// Whether the function declared at `decl_span` is a method decorator whose receiver slot is shared.
fn shared_method_chain(lowering_facts: &BodyIrLoweringFacts<'_, '_>, decl_span: ast::Span) -> bool {
    lowering_facts
        .type_info
        .declarations
        .method_decorator_receiver_slots
        .get(&decl_span)
        .is_some_and(|slot| !slot.mutable)
}

/// The trait instantiations checking paired the method with; none for a method that implements no trait method.
fn implemented_traits(
    binding: Option<&FunctionBindingInfo>,
    lowering_facts: &BodyIrLoweringFacts<'_, '_>,
) -> Vec<bir::ImplementedTrait> {
    binding
        .and_then(|binding| binding.identity.as_ref())
        .and_then(|identity| lowering_facts.type_info.declarations.implemented_traits.get(identity))
        .cloned()
        .unwrap_or_default()
}

/// Whether a decorator rebinds `owner_name.method` in a shape the direct method lowering does not support.
fn method_is_rebound(method: &ast::MethodDecl, owner_name: &str, lowering_facts: &BodyIrLoweringFacts<'_, '_>) -> bool {
    lowering_facts
        .type_info
        .declarations
        .decorated_method_bindings
        .contains_key(&(owner_name.to_string(), method.name.clone()))
        && !decorated_bindings::supports_method(method, owner_name, lowering_facts.type_info)
}

/// The type parameters a method body publishes. Nominal receiver frames close their owner through layout
/// specialization, so they publish only the method's own; static methods and trait defaults keep their owner binders
/// until the checked adoption specializes them.
fn published_method_type_parameters(
    method: &ast::MethodDecl,
    receiver_ty: &IncanType,
    type_parameters: &[String],
) -> Vec<String> {
    if method.receiver.is_none() || *receiver_ty == IncanType::SelfType {
        type_parameters.to_vec()
    } else {
        method
            .type_params
            .iter()
            .map(|parameter| parameter.name.clone())
            .collect()
    }
}

/// Resolve the checked return contract in a free function's binder context, applying a shared method decorator's
/// planned carrier only when the checker retained a binding. Missing facts keep the existing unknown fallback.
fn function_return_type(
    binding: Option<&FunctionBindingInfo>,
    type_parameters: &[String],
    shared_method_chain: bool,
    facts: &BodyIrLoweringFacts<'_, '_>,
) -> IncanType {
    binding
        .map(|binding| {
            parameter_types::checked_context_type(
                &returned_value(binding, facts),
                facts.type_info,
                type_parameters,
                facts.selected_declarations,
            )
        })
        .map(|ty| {
            if shared_method_chain {
                decorated_bindings::planned_type(ty, facts.type_info)
            } else {
                ty
            }
        })
        .map(|ty| carried_return_type(binding, ty, facts))
        .unwrap_or(IncanType::Unknown)
}

/// Resolve the checked result in its declaration context, retaining written `Self` for receiver instantiation.
fn method_return_type(
    binding: Option<&FunctionBindingInfo>,
    type_parameters: &[String],
    facts: &BodyIrLoweringFacts<'_, '_>,
) -> IncanType {
    binding
        .map(|binding| {
            parameter_types::checked_context_type(
                &returned_value(binding, facts),
                facts.type_info,
                type_parameters,
                facts.selected_declarations,
            )
        })
        .map(|ty| carried_return_type(binding, ty, facts))
        .unwrap_or(IncanType::Unknown)
}

/// A returned view's body returns its source's value type; the view's access travels as the body's returned view.
/// The binding keeps the written mode for callers, as the checker's own body context does.
fn returned_value(binding: &FunctionBindingInfo, facts: &BodyIrLoweringFacts<'_, '_>) -> ResolvedType {
    let contract = binding
        .identity
        .as_ref()
        .and_then(|identity| facts.type_info.declarations.ownership_contracts.get(identity));
    crate::ownership_metadata::result_value_type(contract, &binding.return_type)
        .unwrap_or_else(|_| binding.return_type.clone())
}

/// A carried view's body returns its carrier with the view's reference as the carrying payload, through the same
/// `reference_carrier` its callers use for the call's result. Other bodies keep their checked return type.
fn carried_return_type(
    binding: Option<&FunctionBindingInfo>,
    ty: IncanType,
    facts: &BodyIrLoweringFacts<'_, '_>,
) -> IncanType {
    let contract = binding
        .and_then(|binding| binding.identity.as_ref())
        .and_then(|identity| facts.type_info.declarations.ownership_contracts.get(identity));
    match crate::ownership_metadata::returned_view(contract) {
        Ok(Some(view)) if !view.component.is_empty() => {
            super::returned_views::reference_authored_component(ty, view.access, view.component)
        }
        _ => ty,
    }
}

/// Publish one result-source relationship without changing Body IR's positional representation. Shared and
/// exclusive access remain returned views; owned access marks only a native result's retained parameter loan.
fn result_dependency(builder: &BodyBuilder<'_, '_>) -> Option<bir::ReturnedView> {
    builder
        .returned_view
        .as_ref()
        .map(|source| source.view.clone())
        .or_else(|| {
            builder.retained_result_source.map(|slot| bir::ReturnedView {
                slot,
                access: incan_semantics_core::IncanInputAccess::Owned,
                component: Vec::new(),
                carried: None,
            })
        })
}

/// Declare every free-function parameter before lowering defaults, preserving the shared replacement receiver
/// slot's reference type and the checked representation of rest parameters.
fn declare_function_parameters(
    builder: &mut BodyBuilder<'_, '_>,
    function: &ast::FunctionDecl,
    binding: Option<&FunctionBindingInfo>,
    decl_span: ast::Span,
    scope: bir::ScopeId,
) -> Vec<bir::LocalId> {
    let mut locals = Vec::with_capacity(function.params.len());
    for (index, param) in function.params.iter().enumerate() {
        let mut ty = binding
            .and_then(|b| b.params.get(index))
            .map(|p| {
                super::input_access::value_type(
                    builder,
                    binding.and_then(|binding| binding.identity.as_ref()),
                    index,
                    &p.ty,
                )
            })
            .unwrap_or(IncanType::Unknown);
        let shared_replacement = builder
            .type_info
            .declarations
            .method_decorator_receiver_slots
            .get(&decl_span)
            .is_some_and(|slot| {
                !slot.mutable && slot.role == crate::typechecker::MethodDecoratorReceiverRole::Replacement
            });
        if index == 0 && shared_replacement {
            ty = IncanType::Ref(Box::new(ty));
        }
        if !param.node.kind.is_fixed() {
            ty = builder.checked_rest_parameter_type(param);
        }
        let local = builder.declare_new_local(param.node.name.clone(), ty, scope, hir_span(param.span));
        builder.locals[local.index()].origin = bir::LocalOrigin::Parameter;
        locals.push(local);
    }
    locals
}

/// Declare the optional receiver first, then every ordinary parameter, before evaluating any defaults. The
/// checked receiver closes the parameter locals. Class signatures separately retain each written `Self` parameter
/// so their inherited frames can bind it to a new receiver.
fn lower_method_parameters(
    builder: &mut BodyBuilder<'_, '_>,
    method: &ast::MethodDecl,
    binding: Option<&FunctionBindingInfo>,
    receiver_ty: &IncanType,
    decl_span: ast::Span,
    scope: bir::ScopeId,
    class_receiver: bool,
) -> (Vec<bir::CallableParam>, Vec<bir::LocalId>, Vec<(usize, IncanType)>) {
    let mut params = Vec::with_capacity(method.params.len() + 1);
    let mut param_locals = Vec::with_capacity(method.params.len() + 1);
    if let Some(receiver) = method.receiver {
        let mutable = matches!(receiver, ast::Receiver::Mutable);
        let receiver_span = method
            .receiver_binding
            .as_ref()
            .map_or(decl_span, |binding| binding.span);
        let self_local = builder.declare_receiver_local(receiver_ty.clone(), mutable, scope, hir_span(receiver_span));
        param_locals.push(self_local);
        params.push(bir::CallableParam {
            local: self_local,
            kind: IncanCallableParamKind::Normal,
            name: "self".to_string(),
            ty: receiver_ty.clone(),
            span: hir_span(decl_span),
            default: bir::CallableParamDefault::Required,
            mutable,
            input_access: incan_semantics_core::IncanInputAccess::Inferred,
            native_owned: false,
            native_vector: false,
        });
    }
    let mut ordinary_param_locals = Vec::with_capacity(method.params.len());
    let mut self_parameters = Vec::new();
    for (index, param) in method.params.iter().enumerate() {
        let ty = binding
            .and_then(|b| b.params.get(index))
            .map(|p| {
                super::input_access::value_type(
                    builder,
                    binding.and_then(|binding| binding.identity.as_ref()),
                    index,
                    &p.ty,
                )
            })
            .unwrap_or(IncanType::Unknown);
        let ty = if !param.node.kind.is_fixed() {
            builder.checked_rest_parameter_type(param)
        } else if class_receiver && ty.contains_self_type() {
            let mut closed = ty.clone();
            closed.bind_self_type(receiver_ty);
            self_parameters.push((index + 1, ty));
            closed
        } else {
            close_self_type(ty, receiver_ty)
        };
        let local = builder.declare_new_local(param.node.name.clone(), ty, scope, hir_span(param.span));
        builder.locals[local.index()].origin = bir::LocalOrigin::Parameter;
        param_locals.push(local);
        ordinary_param_locals.push(local);
    }
    lower_callable_parameters(
        builder,
        &method.params,
        &ordinary_param_locals,
        binding,
        scope,
        &mut params,
    );
    (params, param_locals, self_parameters)
}

/// Attach callable parameter contracts to already declared locals in source order. Default lowering sees the
/// complete parameter frame, while native ownership comes from the same span-keyed checked binding.
fn lower_callable_parameters(
    builder: &mut BodyBuilder<'_, '_>,
    source: &[ast::Spanned<ast::Param>],
    locals: &[bir::LocalId],
    binding: Option<&FunctionBindingInfo>,
    scope: bir::ScopeId,
    out: &mut Vec<bir::CallableParam>,
) {
    for (index, (param, local)) in source.iter().zip(locals.iter().copied()).enumerate() {
        let ty = builder.locals[local.index()].ty.clone();
        let mut parameter = bir::CallableParam {
            local,
            kind: parameter_types::source_parameter_kind(param.node.kind),
            name: param.node.name.clone(),
            ty,
            span: hir_span(param.span),
            default: builder.lower_callable_default(param.node.default.as_ref(), scope),
            mutable: param.node.is_mut,
            input_access: incan_semantics_core::IncanInputAccess::Inferred,
            native_vector: false,
            native_owned: binding
                .and_then(|binding| binding.params.get(index))
                .is_some_and(|parameter| {
                    parameter_types::native_collection_parameter(&parameter.ty, builder.type_info)
                }),
        };
        super::input_access::apply(
            &mut parameter,
            builder.type_info,
            binding.and_then(|binding| binding.identity.as_ref()),
            index,
        );
        out.push(parameter);
    }
}

/// Seed parameter ownership from the retained callable contracts. Receiver borrowing is already recorded when a
/// method receiver is declared, so method callers exclude it from this ordinary mutable-parameter pass. A plain
/// collection input is frame storage like any other non-Copy input: its last read transfers it, and the module's
/// settlement then lends it or, when some path consumes it, takes the caller's argument owned (`shared_reads`).
fn retain_parameter_ownership(
    builder: &mut BodyBuilder<'_, '_>,
    params: &[bir::CallableParam],
    exclude_receiver: bool,
) {
    builder.borrowed_parameters.extend(
        params
            .iter()
            .filter(|param| {
                (!exclude_receiver || param.name != "self")
                    && match param.input_access {
                        incan_semantics_core::IncanInputAccess::Shared
                        | incan_semantics_core::IncanInputAccess::InferredShared
                        | incan_semantics_core::IncanInputAccess::Exclusive => true,
                        incan_semantics_core::IncanInputAccess::Owned => false,
                        incan_semantics_core::IncanInputAccess::Inferred => param.mutable && !param.native_owned,
                    }
            })
            .map(|param| param.local),
    );
    builder.owned_parameters.extend(
        params
            .iter()
            .filter(|param| {
                param.input_access == incan_semantics_core::IncanInputAccess::Owned
                    || (param.input_access.is_inferred()
                        && (param.native_owned || param.kind != IncanCallableParamKind::Normal))
                    || ((!exclude_receiver || param.name != "self")
                        && super::shared_reads::plain_collection_input(param))
            })
            .map(|param| param.local),
    );
}

/// Reconstruct the concrete `self` type for a method declared on `owner_name`, mirroring how
/// `concrete_method_self_type` (`loaves/compiler/incan_frontend/src/typechecker/check_decl.rs`) derives its own `self`
/// binding's type: a bare [`IncanType::Named`] for a non-generic owner, or an [`IncanType::Generic`] instantiated with
/// the owner's own type parameters (as type variables) for a generic owner. That typechecker-side resolved type is
/// transient checker state, not persisted anywhere in [`TypeCheckInfo`], so lowering rebuilds the equivalent type
/// directly from the AST rather than depending on a lookup table that does not exist.
pub(super) fn owner_self_type(owner_name: &str, owner_type_params: &[ast::TypeParam]) -> IncanType {
    if owner_type_params.is_empty() {
        IncanType::Named(owner_name.to_string())
    } else {
        IncanType::Generic {
            base: owner_name.to_string(),
            args: owner_type_params
                .iter()
                .map(|type_param| IncanType::TypeVar(type_param.name.clone()))
                .collect(),
        }
    }
}

/// Read `Self` in a declared type's own method signature (`other: Self`, `-> Self`, `-> Option[Self]`) as that type,
/// as the checker reads it at every call site, at any depth.
///
/// Only a trait default keeps `Self` open: its receiver type is `Self` itself, so closing changes nothing there, and
/// trait specialization closes it for each adopter.
pub(super) fn close_self_type(mut ty: IncanType, receiver_ty: &IncanType) -> IncanType {
    if *receiver_ty != IncanType::SelfType {
        ty.bind_self_type(receiver_ty);
    }
    ty
}

/// Read declaration binders from the explicit owner frame, preserving the trait registry for a `Self` receiver.
/// The frontend constructs this frame from the accepted owner declaration; these placeholders never come from values.
fn owner_parameter_names(receiver_ty: &IncanType, owner_name: &str, type_info: &TypeCheckInfo) -> Vec<String> {
    if let IncanType::Generic { args, .. } = receiver_ty {
        return args
            .iter()
            .filter_map(|argument| match argument {
                IncanType::TypeVar(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
    }
    type_info
        .traits
        .type_params
        .get(owner_name)
        .cloned()
        .unwrap_or_default()
}

/// Make a value-returning body's trailing expression its `return` (#2025).
///
/// The checker accepts a function whose last statement is an expression (`n + 1`, a `match`, or an `if`/`else` whose
/// branches end in expressions) because that trailing value is the function's result. Lowered statement by statement,
/// the tail would be an [`bir::StatementKind::Expr`], which Body IR defines as discarding its value, so every consumer
/// would have to guess at a trailing-statement convention Body IR otherwise avoids. This states the result explicitly
/// instead. A unit function keeps its expression statement, a body whose return type the checker did not resolve is
/// left alone rather than guessed at, and a generator's trailing expression is not its yield sequence's result.
fn return_trailing_value(return_type: &IncanType, stmts: &mut [bir::Statement]) {
    let returns_value = !matches!(
        return_type,
        IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Unit) | IncanType::Never | IncanType::Unknown
    );
    if returns_value && !yields(stmts) {
        return_trailing_value_in(stmts);
    }
}

/// Turn the tail of `stmts` into a `return`: an expression statement directly, an `if`/`else` through the tail of
/// each branch.
///
/// A branch block already carries its scope's drops when this runs, so the tail is the last statement that is not a
/// `Drop`. Rewriting it in place gives the branch the shape an explicit `return` there has: the value is the result,
/// and the scope's drops still follow it as that scope's cleanup. An already-returning body keeps its unreachable
/// match result as a discarded placeholder rather than adding a contradictory return carrier.
fn return_trailing_value_in(stmts: &mut [bir::Statement]) {
    if super::representation_facts::statements_return(stmts) {
        return;
    }
    let Some(last) = stmts
        .iter_mut()
        .rev()
        .find(|stmt| !matches!(stmt.kind, bir::StatementKind::Drop { .. }))
    else {
        return;
    };
    match &mut last.kind {
        bir::StatementKind::Expr { value } => {
            last.kind = bir::StatementKind::Return {
                value: Some(value.clone()),
            };
        }
        bir::StatementKind::If {
            then_block,
            else_block: Some(else_block),
            ..
        } => {
            return_trailing_value_in(&mut then_block.stmts);
            return_trailing_value_in(&mut else_block.stmts);
        }
        _ => {}
    }
}

/// Whether `stmts`, or any block nested in them, yields: the body is a generator.
fn yields(stmts: &[bir::Statement]) -> bool {
    stmts.iter().any(|stmt| match &stmt.kind {
        bir::StatementKind::Yield { .. } => true,
        bir::StatementKind::If {
            then_block, else_block, ..
        } => yields(&then_block.stmts) || else_block.as_ref().is_some_and(|block| yields(&block.stmts)),
        bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => yields(&body.stmts),
        _ => false,
    })
}
