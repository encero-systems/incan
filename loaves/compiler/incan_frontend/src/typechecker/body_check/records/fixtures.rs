//! Record fixtures for checked declarations and body-owned producers.

use crate::typechecker::ownership_contracts::mutation::MutationLocal;

use super::{
    Arc, BTreeMap, BodyCheckInput, BodyLocal, CheckedBodyView, DiagnosticPositions, Fields, NodeBindingError,
    Positions, Program, SemanticNodeBindings, Span, TypeChecker, call_artifacts_generated, callable_params,
    compare_native, encode_final, final_type_values, function_calls, inputs, install_pending, mutation, next,
    project_calls, project_expressions, project_references, project_reflections, protocol_artifacts_generated,
    read_parameters, read_type, restore, restore_pending, rust_artifacts_generated, span_of, type_fields, unsupported,
};

/// Test-sink entry: check a fixture, select one owner, return only its canonical primitives and drop the checker.
/// This measures the production declaration record without selecting it for reuse.
pub(crate) fn fixture_record(source: &str, name: &str, declaration: bool) -> Result<Fields, NodeBindingError> {
    let (_, checker, owner) = fixture(source, name)?;
    if declaration {
        return match checker.produced_declaration_records.get(&owner) {
            Some(fields) => Ok(fields.clone()),
            None => Err(checker
                .declaration_record_refusal(owner)
                .unwrap_or_else(|| NodeBindingError::InvalidField("fixture declaration record is absent".into()))),
        };
    }
    match checker.produced_final_record(owner) {
        Some(fields) => Ok(fields.clone()),
        None => Err(checker
            .final_record_refusal(owner)
            .unwrap_or_else(|| NodeBindingError::InvalidField("fixture final record is absent".into()))),
    }
}

/// Test baseline: independently check the current revision, retain its coordinate bindings, reconstruct the supplied
/// fields and compare every native field. The cold checker supplies expected values only, never reconstructed ones.
pub(crate) fn verify_fixture(source: &str, name: &str, mut fields: Fields) -> Result<Vec<String>, NodeBindingError> {
    let (program, checker, owner) = fixture(source, name)?;
    verify_checked_fixture(source, &mut fields, program, checker, owner)
}

/// Test baseline for an owner that reads one admitted Loaf dependency; the dependency artifact and module identity
/// are installed before the independent cold check, then the ordinary native comparison proves the decoded fields.
#[cfg(test)]
pub(crate) fn verify_fixture_with_loaves(
    source: &str,
    name: &str,
    mut fields: Fields,
    loaves: std::sync::Arc<crate::loaf_index::LoafIndex>,
    module_path: Vec<String>,
) -> Result<Vec<String>, NodeBindingError> {
    let (program, checker, owner) = fixture_with_context(source, name, Some((loaves, module_path)))?;
    verify_checked_fixture(source, &mut fields, program, checker, owner)
}

/// Round-trip only the ownership protocol rows and recompute their conflicts from the restored graph. Other
/// body families keep their own fixture checks; no unrelated native fact can mask a lost transfer or loan.
#[cfg(test)]
pub(crate) fn verify_input_fixture_with_loaves(
    source: &str,
    name: &str,
    loaves: Arc<crate::loaf_index::LoafIndex>,
) -> Result<(), NodeBindingError> {
    use crate::typechecker::ownership_contracts::InputFlow;

    let (program, checker, owner) = fixture_with_context(source, name, Some((loaves, Vec::new())))?;
    let view = checker.checked_body(owner).ok_or(NodeBindingError::MissingOwner)?;
    let positions = Positions::for_local(&checker, &program, owner, &view.local)?;
    let mut rows = Vec::new();
    inputs::project(&positions, &view.local, &mut rows)?;
    let mut restored = BodyLocal {
        owner,
        ..BodyLocal::default()
    };
    for row in &rows {
        admitted_row(row)
            .map_err(|error| NodeBindingError::InvalidField(format!("ownership row admission: {error}")))?;
        inputs::restore(&positions, &mut restored, row, &[])?;
    }
    for (identity, expected) in &view.local.protocols.explicit_input_flow {
        let InputFlow::Checked { analysis: expected, .. } = expected else {
            return Err(NodeBindingError::Unsupported("ownership fixture has no checked graph"));
        };
        let Some(InputFlow::Checked { analysis: actual, .. }) = restored.protocols.explicit_input_flow.get(identity)
        else {
            return Err(NodeBindingError::MissingOwner);
        };
        if actual.conflicts != expected.conflicts {
            return Err(NodeBindingError::BaselineDifference("ownership conflict replay".into()));
        }
    }
    let mut replayed = Vec::new();
    inputs::project(&positions, &restored, &mut replayed)?;
    if replayed != rows {
        return Err(NodeBindingError::BaselineDifference("ownership record replay".into()));
    }
    Ok(())
}

/// Admit one projected row as the record schema does when a build publishes it.
#[cfg(test)]
pub(super) fn admitted_row(row: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let field = internal_models_native::CanonicalField {
        family: row[0].clone(),
        node: row[1].clone(),
        selector: row[2].clone(),
        values: row[3..].to_vec(),
    };
    internal_models_native::validate_field(&field)
        .map_err(|fault| format!("{} {} is refused: {fault:?}", row[0], row[2]).into())
}

/// Reconstruct one independently checked owner and compare every native field with its cold checked value.
fn verify_checked_fixture(
    source: &str,
    fields: &mut Fields,
    program: Program,
    checker: TypeChecker,
    owner: Span,
) -> Result<Vec<String>, NodeBindingError> {
    let header = fields.rows.first_mut().ok_or(NodeBindingError::MissingOwner)?;
    if header.is_empty() || header[0] != "header" {
        return Err(NodeBindingError::MissingOwner);
    }
    let declaration = if header.len() == 5 {
        match header[3].as_str() {
            "declaration" => true,
            "final" => false,
            _ => return Err(NodeBindingError::Unsupported("record stage")),
        }
    } else if header.len() == 4 {
        header.insert(3, "final".into());
        false
    } else {
        return Err(NodeBindingError::MissingOwner);
    };
    let expected = if declaration {
        checker.checked_declaration(owner)
    } else {
        checker.checked_body(owner)
    }
    .cloned()
    .ok_or(NodeBindingError::MissingOwner)?;
    let mut positions = Positions::new(&checker, &program, owner, declaration)?;
    // Members of imported nominals that the record names bind as they do when a reused body is restored.
    super::imported_members::bind_transitive(&checker, &mut positions, &fields.rows)?;
    let expected_binding = checker.declaration_view().callable(owner).cloned();
    let expected_types = final_type_values(&checker, &expected);
    let expected_ownership = expected_binding
        .as_ref()
        .and_then(|binding| binding.identity.as_ref())
        .and_then(|identity| checker.type_info.declarations.ownership_contracts.get(identity))
        .cloned();
    let loaves = std::sync::Arc::clone(&checker.loaves);
    // The fixture uses the baseline only for identity lookup. Reconstructed facts use this separate authority.
    let mut authority = TypeChecker::new();
    authority.set_loaves(loaves);
    let mut current = DiagnosticPositions::new(&program, positions.nodes.owner().origin.clone());
    let restored = restore(&authority, &positions, &mut current, owner, fields)?;
    compare_checked_body(expected, &restored.view)?;
    if restored.ownership != expected_ownership {
        return Err(NodeBindingError::BaselineDifference("ownership contract".into()));
    }
    if let (Some(contract), Some(binding)) = (&restored.ownership, &expected_binding) {
        contract
            .validate(binding.params.len(), false)
            .map_err(|message| NodeBindingError::InvalidField(message.into()))?;
    }
    if declaration && restored.binding != expected_binding {
        return Err(NodeBindingError::BaselineDifference("declaration signature".into()));
    }
    if declaration && restored.defaults != default_writers(&authority, &program, owner)? {
        return Err(NodeBindingError::BaselineDifference("selected default writers".into()));
    }
    if expected_types != restored.final_types {
        return Err(NodeBindingError::BaselineDifference(
            "finalized own type projections".into(),
        ));
    }
    restored
        .view
        .diagnostics
        .iter()
        .chain(&restored.view.warnings)
        .map(|diagnostic| {
            let error = current.render(diagnostic).map_err(|_| NodeBindingError::MissingNode)?;
            Ok(crate::diagnostics::format_error("case.incn", source, &error))
        })
        .collect()
}

/// Compare reusable semantic values after removing traversal offsets and the cold invocation's frozen observations.
fn compare_checked_body(mut expected: CheckedBodyView, restored: &CheckedBodyView) -> Result<(), NodeBindingError> {
    let mut restored = restored.clone();
    let expected_local = Arc::make_mut(&mut expected.local);
    let mutation = expected_local
        .mutation
        .record_projection()
        .ok_or(NodeBindingError::Unsupported("mutation facts"))?;
    expected_local.mutation = MutationLocal::from_record_projection(mutation);
    expected_local.order = super::super::BodyDiagnosticOrder::default();
    expected_local.rust_record_reads.retain_replayable();
    Arc::make_mut(&mut restored.local).order = super::super::BodyDiagnosticOrder::default();
    compare_native(&expected, &restored)
}

/// Default writer membership comes from exact source default nodes; it never supplies a checked type or value.
pub(super) fn default_writers(
    checker: &TypeChecker,
    program: &Program,
    owner: Span,
) -> Result<BTreeMap<Span, (Span, String)>, NodeBindingError> {
    Ok(callable_params(checker, program, owner)?
        .iter()
        .filter_map(|parameter| {
            parameter
                .node
                .default
                .as_ref()
                .map(|default| (default.span, (owner, parameter.node.name.clone())))
        })
        .collect())
}

/// Independent full checking belongs only to the fixture baseline. Canonical production conversion never invokes it.
pub(super) fn fixture(source: &str, name: &str) -> Result<(Program, TypeChecker, Span), NodeBindingError> {
    fixture_with_context(source, name, None)
}

/// Independently check one fixture after installing only the explicit package and module context it requires.
fn fixture_with_context(
    source: &str,
    name: &str,
    context: Option<(std::sync::Arc<crate::loaf_index::LoafIndex>, Vec<String>)>,
) -> Result<(Program, TypeChecker, Span), NodeBindingError> {
    let tokens = crate::lexer::lex(source).map_err(|_| NodeBindingError::Unsupported("fixture syntax"))?;
    let program = crate::parser::parse(&tokens).map_err(|_| NodeBindingError::Unsupported("fixture syntax"))?;
    let owner = program.declarations.iter().find(|declaration| matches!(&declaration.node, crate::ast::Declaration::Function(function) if function.name == name)).map(|declaration| declaration.span).ok_or(NodeBindingError::MissingOwner)?;
    let mut checker = TypeChecker::new();
    if let Some((loaves, module_path)) = context {
        checker.set_current_module_path(Some(module_path));
        checker.set_loaves(loaves);
    }
    let _ = checker.check_program(&program);
    Ok((program, checker, owner))
}

/// Evaluate one local owner from decoded declaration/environment values in a private checker. Declaration collection
/// supplies only current source coordinates and headers; no whole-program check, settled body or ambient checker is
/// available to the producer.
pub(crate) fn produce_local_record(
    source: &str,
    name: &str,
    declaration: Fields,
    environment: Vec<(String, String, Fields)>,
) -> Result<Fields, NodeBindingError> {
    let (checker, owner) = projected_local_checker(source, name, declaration, environment)?;
    checker
        .produced_local_record(owner)
        .cloned()
        .ok_or_else(|| NodeBindingError::InvalidField("projected local record is absent".into()))
}

/// Recover a source function's package and module from the selected record's stable owner. Both producers
/// subsequently bind the complete identity and syntax root against the freshly collected owner before using it.
fn projected_checker(name: &str, fields: &Fields) -> Result<TypeChecker, NodeBindingError> {
    let identity = fields
        .rows
        .first()
        .filter(|header| header.first().is_some_and(|tag| tag == "header"))
        .and_then(|header| header.get(1))
        .ok_or(NodeBindingError::MissingOwner)?;
    let qualified = identity
        .split_once('|')
        .map_or(identity.as_str(), |(owner, _)| owner)
        .strip_prefix("function:")
        .ok_or(NodeBindingError::WrongOwner)?;
    let (module, function) = qualified.rsplit_once("::").ok_or(NodeBindingError::WrongOwner)?;
    if function != name || module.starts_with("rust::") {
        return Err(NodeBindingError::WrongOwner);
    }
    let mut checker = TypeChecker::new();
    let module = if let Some(published) = module.strip_prefix("pub::") {
        let (package, module) = published.split_once("::").unwrap_or((published, ""));
        if package.is_empty() {
            return Err(NodeBindingError::WrongOwner);
        }
        checker.set_current_package_identity(Some(package.to_owned()));
        module
    } else {
        module
    };
    if !module.is_empty() {
        let path: Vec<_> = module.split("::").map(str::to_owned).collect();
        if path.iter().any(String::is_empty) {
            return Err(NodeBindingError::WrongOwner);
        }
        checker.set_current_module_path(Some(path));
    }
    Ok(checker)
}

/// Certify a project function whose signature resolves entirely through the scalar type registry and whose body
/// can only read its parameters. Run its actual declaration rules and settlement without entering its statements.
pub(crate) fn produce_closed_declaration(
    source: &str,
    name: &str,
    previous: Fields,
) -> Result<Option<Fields>, NodeBindingError> {
    use crate::ast::{Declaration, Expr, FunctionDecl, Literal, ParamKind, Statement, Type};
    use incan_lang::lang::types::{BuiltinTypeName, builtin_type_name};

    /// Whether `ty` names a built-in numeric type.
    fn scalar(ty: &Type) -> bool {
        matches!(ty, Type::Simple(name) if matches!(builtin_type_name(name), Some(BuiltinTypeName::Numeric(_))))
    }
    /// Whether `expr` reads nothing but the function's parameters and int, float or bool literals, through parentheses
    /// and unary or binary operators.
    fn closed(expr: &Expr, function: &FunctionDecl) -> bool {
        match expr {
            Expr::Ident(name) => function.params.iter().any(|parameter| parameter.node.name == *name),
            Expr::Literal(Literal::Int(_) | Literal::Float(_) | Literal::Bool(_)) => true,
            Expr::Paren(inner) | Expr::Unary(_, inner) => closed(&inner.node, function),
            Expr::Binary(left, _, right) => closed(&left.node, function) && closed(&right.node, function),
            _ => false,
        }
    }
    // The normal unit producer owns syntax diagnostics for an edit that changes the discovery shape.
    let Ok(tokens) = crate::lexer::lex(source) else {
        return Ok(None);
    };
    let Ok(program) = crate::parser::parse(&tokens) else {
        return Ok(None);
    };
    let Some((function, owner)) = program.declarations.iter().find_map(|item| match &item.node {
        Declaration::Function(function) if function.name == name => Some((function, item.span)),
        _ => None,
    }) else {
        return Ok(None);
    };
    let [statement] = function.body.as_slice() else {
        return Ok(None);
    };
    let Statement::Return(Some(expression)) = &statement.node else {
        return Ok(None);
    };
    if !function.decorators.is_empty()
        || !function.type_params.is_empty()
        || !function.surface_modifiers.is_empty()
        || function.result_source.is_some()
        || !scalar(&function.return_type.node)
        || !function.params.iter().all(|param| {
            param.node.kind == ParamKind::Normal
                && !param.node.is_mut
                && param.node.default.is_none()
                && scalar(&param.node.ty.node)
        })
        || !closed(&expression.node, function)
    {
        return Ok(None);
    }
    let mut checker = projected_checker(name, &previous)?;
    checker.reset_program_check(&program, false);
    checker.collect_program_check_declarations(&program);
    checker.record_program_header_facts();
    checker.record_source_declaration_identities(&program);
    // The complete prior identity must still designate the collected declaration under this revision's signature.
    if !matches!(decoded_owner(&checker, &program, &previous), Ok(bound) if bound == owner) {
        return Ok(None);
    }
    checker.record_type_param_declaration_spans(&program);
    checker.visibility_point = super::super::VisibilityPoint::Collected;
    checker.prepare_program_body_facts();
    // The ordinary declaration pass validates source annotations and records their resolved type references.
    // Enter the same visibility point before the isolated declaration scope captures those facts.
    checker.validate_source_type_names = true;
    checker.visibility_point = super::super::VisibilityPoint::BeforeDeclaration(owner);
    let _frame =
        checker.check_declaration_owner(owner, |checker| checker.prepare_function_declaration(function, owner));
    checker.visibility_point = super::super::VisibilityPoint::AfterDeclaration(owner);
    let mut current = DiagnosticPositions::new(&program, checker.symbols.declaration_origin());
    checker.settle_body_checks(&mut current)?;
    if checker.check_work().function_bodies != 0 || !checker.errors.is_empty() {
        return Ok(None);
    }
    Ok(checker.produced_declaration_record(owner).cloned())
}

/// Build the private checker used by the local-record producer so tests can inspect its publication boundary.
fn projected_local_checker(
    source: &str,
    name: &str,
    declaration: Fields,
    environment: Vec<(String, String, Fields)>,
) -> Result<(TypeChecker, Span), NodeBindingError> {
    let tokens = crate::lexer::lex(source).map_err(|_| NodeBindingError::Unsupported("fixture syntax"))?;
    let program = crate::parser::parse(&tokens).map_err(|_| NodeBindingError::Unsupported("fixture syntax"))?;
    let selected = program
        .declarations
        .iter()
        .find(|item| matches!(&item.node, crate::ast::Declaration::Function(function) if function.name == name))
        .ok_or(NodeBindingError::MissingOwner)?;
    let owner = selected.span;
    let mut checker = projected_checker(name, &declaration)?;
    checker.reset_program_check(&program, false);
    checker.collect_program_check_declarations(&program);
    checker.record_program_header_facts();
    checker.record_source_declaration_identities(&program);
    for (index, (environment_name, identity, fields)) in environment.into_iter().enumerate() {
        install_environment_declaration(&mut checker, source.len(), index, &environment_name, &identity, &fields)?;
    }
    checker.record_type_param_declaration_spans(&program);
    checker.visibility_point = super::super::VisibilityPoint::Collected;
    checker.prepare_program_body_facts();
    if decoded_owner(&checker, &program, &declaration)? != owner {
        return Err(NodeBindingError::BaselineDifference("local declaration input".into()));
    }
    checker.retain_declaration_record(owner, declaration);
    let crate::ast::Declaration::Function(function) = &selected.node else {
        return Err(NodeBindingError::MissingOwner);
    };
    let mut current = DiagnosticPositions::new(&program, checker.symbols.declaration_origin());
    checker.check_reused_function(&mut current, function, owner);
    Ok((checker, owner))
}

/// Prove a selected declaration remains available when the current revision evaluates its local body record.
#[cfg(test)]
pub(crate) fn selected_declaration_survives_local_projection(source: &str, name: &str) -> Result<(), NodeBindingError> {
    let declaration = fixture_record(source, name, true)?;
    let expected = declaration.clone();
    let (mut checker, owner) = projected_local_checker(source, name, declaration, Vec::new())?;
    if checker.available_declaration_record(owner) != Some(&expected) {
        return Err(NodeBindingError::InvalidField(
            "selected declaration record was not retained for publication".into(),
        ));
    }
    let local = checker
        .available_local_record(owner)
        .cloned()
        .ok_or(NodeBindingError::MissingOwner)?;
    checker.retain_local_record(owner, local);
    if checker.restored_body_record(owner) {
        return Err(NodeBindingError::InvalidField(
            "a retained scalar header hid the freshly produced local body".into(),
        ));
    }
    Ok(())
}

/// Install one authenticated sibling signature without requiring its source declaration in the projected program.
fn install_environment_declaration(
    checker: &mut TypeChecker,
    source_len: usize,
    index: usize,
    name: &str,
    expected_identity: &str,
    fields: &Fields,
) -> Result<(), NodeBindingError> {
    use crate::symbols::{FunctionInfo, Symbol, SymbolKind};

    let fields = &fields.rows;
    let header = fields
        .first()
        .filter(|row| row.len() == 5 && row[0] == "header" && row[3] == "declaration")
        .ok_or(NodeBindingError::MissingOwner)?;
    if header[1] != expected_identity {
        return Err(NodeBindingError::WrongOwner);
    }
    let signature = fields
        .iter()
        .find(|row| row.len() >= 4 && row[0] == "signature" && row[2] == "declaration")
        .ok_or_else(|| NodeBindingError::InvalidField("environment declaration signature is absent".into()))?;
    if !fields.iter().any(|row| row == &["status", "", "refused", "false"]) {
        return Err(NodeBindingError::InvalidField(
            "environment declaration is refused".into(),
        ));
    }
    let mut values = signature[3..].iter();
    let is_async = next(&mut values)?
        .parse::<bool>()
        .map_err(|_| NodeBindingError::MissingNode)?;
    let params = read_parameters(&mut values)?;
    let return_type = read_type(&mut values)?;
    if values.next().is_some() {
        return Err(NodeBindingError::InvalidField(
            "environment declaration signature has trailing fields".into(),
        ));
    }
    let start = source_len.saturating_add(index.saturating_mul(2)).saturating_add(1);
    let span = Span::new(start, start.saturating_add(1));
    let symbol_id = checker.symbols.define(Symbol {
        name: name.to_owned(),
        kind: SymbolKind::Function(FunctionInfo {
            result_dependency: Default::default(),
            params: params.clone(),
            return_type: return_type.clone(),
            is_async,
            type_params: Vec::new(),
            type_param_bounds: std::collections::HashMap::new(),
            type_param_bound_details: std::collections::HashMap::new(),
            emitted_name: None,
        }),
        span,
        scope: 0,
    });
    let canonical = checker
        .symbols
        .identity_of(symbol_id)
        .cloned()
        .ok_or(NodeBindingError::MissingOwner)?;
    let binding = super::super::super::type_info::FunctionBindingInfo {
        is_async,
        params,
        return_type,
        identity: Some(canonical.clone()),
    };
    let stable = checker
        .stable_function_identity(&binding)
        .filter(|identity| identity.render_compact() == expected_identity)
        .ok_or(NodeBindingError::WrongOwner)?;
    checker
        .type_info
        .declarations
        .function_bindings
        .insert(name.to_owned(), binding.clone());
    checker
        .type_info
        .declarations
        .function_bindings_by_span
        .insert(span, binding);
    let declarations = &mut checker.type_info.declarations;
    checker
        .record_positions
        .source
        .insert(stable.render_compact(), canonical.clone());
    declarations.source_identities.insert(canonical, stable);
    Ok(())
}

/// Settle one decoded local value in a private checker and return only that owner's final record. Source collection
/// supplies current coordinates and declaration identities; no body check, ambient checker or sibling local value is
/// available to this producer.
pub(crate) fn produce_final_record(
    source: &str,
    name: &str,
    local: Fields,
    environment: Vec<(String, String, Fields)>,
) -> Result<Fields, NodeBindingError> {
    let tokens = crate::lexer::lex(source).map_err(|_| NodeBindingError::Unsupported("fixture syntax"))?;
    let program = crate::parser::parse(&tokens).map_err(|_| NodeBindingError::Unsupported("fixture syntax"))?;
    let owner = program
        .declarations
        .iter()
        .find(|item| matches!(&item.node, crate::ast::Declaration::Function(function) if function.name == name))
        .map(|item| item.span)
        .ok_or(NodeBindingError::MissingOwner)?;
    let mut checker = projected_checker(name, &local)?;
    checker.reset_program_check(&program, false);
    checker.collect_program_check_declarations(&program);
    checker.record_program_header_facts();
    checker.record_source_declaration_identities(&program);
    for (index, (environment_name, identity, fields)) in environment.into_iter().enumerate() {
        install_environment_declaration(&mut checker, source.len(), index, &environment_name, &identity, &fields)?;
    }
    checker.record_type_param_declaration_spans(&program);
    checker.visibility_point = super::super::VisibilityPoint::Collected;
    checker.prepare_program_body_facts();
    let nodes = SemanticNodeBindings::new(&checker, &program, owner)?;
    let positions = Positions::for_decoded_local(&checker, &program, owner, nodes, &local, false)?;
    let mut current = DiagnosticPositions::new(&program, checker.symbols.declaration_origin());
    let restored = restore_pending(&checker, &mut current, &positions, owner, &local)?;
    let bindings = positions.bindings;
    let restored = install_pending(&mut checker, &mut current, restored)?;
    checker.push_body_check(BodyCheckInput::Local(restored));
    checker.settle_body_checks(&mut current)?;
    let view = checker.checked_body(owner).ok_or(NodeBindingError::MissingOwner)?;
    let positions = Positions::with_bindings(&checker, bindings);
    encode_final(&checker, &mut current, owner, view, &positions, None)
}

/// Resolve one decoded declaration record to the current revision's source handle without reading checked payloads.
fn decoded_owner(checker: &TypeChecker, program: &Program, fields: &Fields) -> Result<Span, NodeBindingError> {
    let identity = fields
        .rows
        .first()
        .filter(|header| header.len() == 5 && header[0] == "header" && header[3] == "declaration")
        .map(|header| header[1].as_str())
        .ok_or(NodeBindingError::MissingOwner)?;
    for declaration in &program.declarations {
        let Some(binding) = checker.declaration_view().function(declaration.span) else {
            continue;
        };
        let Some(canonical) = binding.identity.as_ref() else {
            continue;
        };
        if checker
            .declaration_view()
            .source_identity(canonical)
            .is_some_and(|stable| stable.render_compact() == identity)
        {
            return Ok(declaration.span);
        }
    }
    Err(NodeBindingError::MissingOwner)
}

/// The local profile proves every unsupported semantic collection empty. Traversal offsets are invocation bindings
/// that settlement reconstructs from owner-relative events, so they never enter a reusable value.
pub(super) fn validate_local(local: &BodyLocal) -> Result<(), NodeBindingError> {
    let BodyLocal {
        owner: _,
        kind: _,
        order: _,
        nested: _,
        expressions: _,
        references: _,
        calls: _,
        protocols: _,
        rust: _,
        rust_record_reads: _,
        traits: _,
        c_abi: _,
        mutation: _,
        dictionary: _,
        iterator_sum_items: _,
        diagnostic_slots: _,
        warning_slots: _,
    } = local;
    unsupported::expression_artifacts(&local.expressions)?;
    unsupported::reference_artifacts(&local.references)?;
    unsupported::call_artifacts(&local.calls)?;
    unsupported::protocol_artifacts(&local.protocols)?;
    unsupported::rust_interop_artifacts(&local.rust)?;
    unsupported::trait_artifacts(&local.traits)?;
    unsupported::cabi_interop_artifacts(&local.c_abi)?;
    if !local.iterator_sum_items.is_empty() || !local.dictionary.is_empty() {
        return Err(NodeBindingError::Unsupported("pending local decisions"));
    }
    Ok(())
}

/// One conversion path owns all local field primitives, independently of whether settlement has completed.
pub(super) fn local_fields(positions: &Positions, local: &BodyLocal) -> Result<Fields, NodeBindingError> {
    validate_local(local)?;
    function_calls::validate(positions, local)?;
    let mut fields = Vec::new();
    project_expressions(positions, local, &mut fields)?;
    project_references(positions, local, &mut fields)?;
    project_calls(positions, local, &mut fields)?;
    call_artifacts_generated::project(positions, &local.calls, &mut fields)?;
    rust_artifacts_generated::project(positions, &local.rust, &mut fields)?;
    local.rust_record_reads.project(&mut fields);
    protocol_artifacts_generated::project(positions, &local.protocols, &mut fields)?;
    for (canonical, ty) in &local.rust.value_native_types {
        let mut row = vec![
            "native-value".into(),
            positions.nodes.anchor(span_of(canonical))?.path,
            "type".into(),
            positions.identity(canonical)?,
        ];
        type_fields(ty, &mut row)?;
        fields.push(row);
    }
    inputs::project(positions, local, &mut fields)?;
    if let Some(layout) = &positions.scopes {
        fields.push(layout.row());
    }
    for canonical in local.nested.values() {
        let mut binding = vec![
            "binding".into(),
            positions.nodes.anchor(span_of(canonical))?.path,
            "declaration".into(),
            positions.identity(canonical)?,
        ];
        if let Some(layout) = &positions.scopes {
            let scope = canonical.scope_discriminant.ok_or(NodeBindingError::MissingOwner)?;
            binding.push(layout.binding_ordinal(scope.0)?);
        }
        fields.push(binding);
    }
    mutation::project(positions, local, &mut fields)?;
    Ok(Fields {
        rows: fields,
        reflections: project_reflections(positions, local)?,
        native_layouts: super::native_demands::project(&local.rust.layout_demands),
        native_callbacks: super::native_demands::project_callbacks(&local.rust.native_callable_parameters)?,
        held: super::held_values::project(positions, local)?,
    })
}
