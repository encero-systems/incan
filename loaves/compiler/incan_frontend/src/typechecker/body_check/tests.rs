//! Complete per-body cold comparisons with the original shared-output checker.

use super::super::canonical_nodes::{NodeBindingError, SemanticNodeBindings};
use super::baseline_compare::canonical_debug;
use super::{AnchorFault, BodyLocal, CheckedBodyView, DiagnosticPositions, DiagnosticValueFault, TypeChecker};
use crate::ast::Span;

/// An owner reading an attached import still reports its winning Rust declaration, even when collection read both.
#[test]
fn rust_record_reads_stay_with_each_checked_owner() -> Result<(), Box<dyn std::error::Error>> {
    let program = parsed(concat!(
        "from rust::native import a, b\n",
        "def first() -> int:\n    return a()\n",
        "def second() -> int:\n    return b()\n",
    ))?;
    let mut loaves = crate::loaf_index::LoafIndex::default();
    use crate::rust_abi_cache::{
        LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, RustAbiCache,
        encode_native_facts,
    };
    use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustVisibility};
    let mut facts = NativeFacts::new();
    for path in ["native::a", "native::b"] {
        facts.items.insert(
            path.to_owned(),
            RustItemMetadata {
                canonical_path: path.to_owned(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: Vec::new(),
                    return_type: "i64".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        );
        facts.declarations.insert(
            path.to_owned(),
            NativeDeclaration {
                definition: LibraryDeclarationKey {
                    kind: LibraryDeclarationKind::Function,
                    identity: path.to_owned(),
                },
                defining_library: "native".into(),
                exporting_library: None,
                alias: None,
                signature_digest: None,
                body_digest: None,
                references: Vec::new(),
                fields: Vec::new(),
            },
        );
    }
    loaves.add_rust_abi_cache(super::Arc::new(RustAbiCache::decode_owned(encode_native_facts(
        &facts,
    )?)?));
    loaves.capture_rust_lookup_witnesses(&Default::default());
    let mut checker = TypeChecker::new();
    checker.set_loaves(super::Arc::new(loaves));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;

    let owners = program
        .declarations
        .iter()
        .filter(|declaration| matches!(&declaration.node, crate::ast::Declaration::Function(_)));
    for (owner, path) in owners.zip(["native::a", "native::b"]) {
        let body = checker.checked_body(owner.span).ok_or("missing checked body")?;
        let mut rows = Vec::new();
        body.local.rust_record_reads.project(&mut rows);
        let witnesses = checker.rust_lookup_witnesses(rows.iter())?;
        assert_eq!(witnesses.len(), 1);
        let witness = witnesses.get(path).ok_or("missing memoized Rust witness")?;
        let signature = witness.definition_digest.as_deref().ok_or("missing signature digest")?;
        let identity = format!("{path}::[rust-value:{signature}]");
        assert_eq!(witness.identity.as_deref(), Some(identity.as_str()));
        assert_eq!(
            rows,
            [vec!["native-read", "", path, "declaration", "function", &identity, ""]]
        );
        assert!(witness.item_digest.is_some());
    }
    Ok(())
}

/// A failed Rust item lookup stays in the exact owner's read set as an absence.
#[test]
fn rust_record_reads_keep_an_absent_slot() {
    let mut checker = TypeChecker::new();
    let scope = super::BodyCheckScope::enter(&mut checker);
    assert!(checker.rust_item_metadata_for_path("native::missing").is_none());
    let local = scope.finish(&mut checker);
    let mut rows = Vec::new();
    local.rust_record_reads.project(&mut rows);
    assert_eq!(rows, [vec!["native-read", "", "native::missing", "absent"]]);
}

#[test]
fn graph_body_records_restore_through_checked_body_assembly() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    println(\"hello\")\n";
    let program = parsed(source)?;
    let declaration = super::records::fixture_record(source, "main", true)?;
    let mut local = super::records::produce_local_record(source, "main", declaration, Vec::new())?;
    local
        .rows
        .first_mut()
        .ok_or("missing local header")?
        .insert(3, "local".into());
    let mut final_value = super::records::fixture_record(source, "main", false)?;
    final_value
        .rows
        .first_mut()
        .ok_or("missing final header")?
        .insert(3, "final".into());
    let identity = local.rows.first().ok_or("missing local header")?[1].clone();
    let records = crate::checker_records::GraphBodyRecords::new(vec![crate::checker_records::GraphBodyRecord {
        identity,
        local: local.clone().into(),
        final_value: final_value.clone().into(),
        body_ir: None,
    }])?;

    let mut selected = TypeChecker::new();
    selected.set_graph_body_records(records.clone());
    selected
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let work = selected.check_work();
    assert_eq!(work.function_bodies, 0);
    assert_eq!(work.local_record_evaluations, 0);
    assert_eq!(work.final_record_evaluations, 0);
    assert_eq!(work.body_view_reuses, 1);
    let owner = program.declarations.first().ok_or("missing declaration")?.span;
    assert!(selected.available_declaration_record(owner).is_some());
    assert_eq!(selected.available_local_record(owner), Some(&local));
    assert_eq!(selected.available_final_record(owner), Some(&final_value));

    let edited = parsed("def main() -> None:\n    println(\"changed\")\n")?;
    let mut fallback = TypeChecker::new();
    fallback.set_graph_body_records(records);
    fallback
        .check_test_program(&edited)
        .map_err(|errors| format!("{errors:?}"))?;
    let fallback_work = fallback.check_work();
    assert_eq!(fallback_work.function_bodies, 1);
    assert_eq!(fallback_work.local_record_evaluations, 1);
    assert_eq!(fallback_work.final_record_evaluations, 1);
    Ok(())
}

#[test]
fn selected_declaration_is_republished_with_a_fresh_local_body() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        "def output_index_key(profile: str, output: str) -> str:\n    key = profile + output\n    return key\n";
    super::records::selected_declaration_survives_local_projection(source, "output_index_key")?;
    Ok(())
}

/// A private settlement writer receives the same place-loan conflict as the original full check.
#[test]
fn scoped_settlement_keeps_local_diagnostic_values() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        "def first() -> str:\n    mut rows = [\"old\"]\n    value = rows[0]\n    rows[0] = \"new\"\n    return value\n";
    for (source, code) in [
        (source, "INCAN-T0126"),
        (
            "async def ready() -> int:\n    return 1\n\ndef first() -> list[int]:\n    return [ready()]\n",
            "INCAN-T0001",
        ),
    ] {
        let declaration = super::records::fixture_record(source, "first", true)?;
        let mut local = super::records::produce_local_record(source, "first", declaration, Vec::new())?;
        local
            .rows
            .first_mut()
            .ok_or("missing local header")?
            .insert(3, "local".into());
        let scoped = super::records::produce_final_record(source, "first", local, Vec::new())?;
        let cold = super::records::fixture_record(source, "first", false)?;
        let diagnostics: Vec<_> = cold
            .rows
            .iter()
            .filter(|row| row.first().is_some_and(|tag| tag == "diagnostic"))
            .collect();
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].iter().any(|value| value == code), "{diagnostics:?}");
        assert_eq!(scoped, cold);
    }
    crate::typechecker::async_call_uses::assert_tentative_call_uses_are_isolated();
    let span = Span::new(0, 2);
    let original = crate::typechecker::helpers::list_ty(crate::symbols::ResolvedType::Unknown);
    let closed = crate::typechecker::helpers::list_ty(crate::symbols::ResolvedType::Never);
    let mut checker = TypeChecker::new();
    checker.retain_body_ir_value_type(span, original.clone());
    let frame = crate::typechecker::overload_candidate::CandidateFrame::enter(&mut checker);
    checker.retain_body_ir_value_type(span, closed.clone());
    drop(frame.finish(&mut checker, Vec::new()));
    assert_eq!(checker.body_ir_checked_value_type(span), Some(&original));
    let frame = crate::typechecker::overload_candidate::CandidateFrame::enter(&mut checker);
    checker.retain_body_ir_value_type(span, closed.clone());
    frame.finish(&mut checker, Vec::new()).publish(&mut checker);
    assert_eq!(checker.body_ir_checked_value_type(span), Some(&closed));
    Ok(())
}

/// Parse one record-boundary fixture without introducing an alternate checker setup.
fn parsed(source: &str) -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

impl TypeChecker {
    /// Declaration-owned defaults never become statement-body inputs, and the separate owner keeps the checked
    /// expression even when the body is refused. Constant and static rules are exercised by the cold matrix.
    pub(in crate::typechecker) fn assert_declaration_expression_owners() -> Result<(), Box<dyn std::error::Error>> {
        let source = "model Item:\n    value: int = 5\nclass Other:\n    value: int = 6\nconst seed: int = 3\nstatic total: int = 4\ndef first(value: int = seed + 1) -> int:\n    return value\ndef refused(value: int = 2) -> int:\n    return \"wrong\"\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        let errors = checker
            .check_test_program(&program)
            .err()
            .ok_or("expected the invalid return to be refused")?;
        assert_eq!(errors.len(), 1, "nested owners retain each diagnostic once");
        assert_eq!(checker.checked_declarations.len(), 6);
        for declaration in &program.declarations {
            let defaults = match &declaration.node {
                crate::ast::Declaration::Function(function) => function
                    .params
                    .iter()
                    .filter_map(|param| param.node.default.as_ref())
                    .collect::<Vec<_>>(),
                crate::ast::Declaration::Model(model) => model
                    .fields
                    .iter()
                    .filter_map(|field| field.node.default.as_ref())
                    .collect::<Vec<_>>(),
                crate::ast::Declaration::Class(class) => class
                    .fields
                    .iter()
                    .filter_map(|field| field.node.default.as_ref())
                    .collect::<Vec<_>>(),
                _ => continue,
            };
            let owner = checker
                .checked_declarations
                .iter()
                .find(|owner| owner.local.owner == declaration.span)
                .ok_or("missing checked declaration")?;
            for default in defaults {
                assert!(
                    owner.local.expressions.expr_types.contains_key(&default.span),
                    "the declaration retains its checked default even when its statement body is refused"
                );
                assert!(
                    checker.checked_bodies.iter().all(|body| !body
                        .local
                        .expressions
                        .expr_types
                        .contains_key(&default.span)),
                    "a statement output must not own its declaration's default expression"
                );
            }
        }
        for declaration in &program.declarations {
            let crate::ast::Declaration::Function(function) = &declaration.node else {
                continue;
            };
            let statement = checker
                .checked_body(declaration.span)
                .ok_or("missing settled statement view")?;
            let declaration_view = checker
                .checked_declaration(declaration.span)
                .ok_or("missing settled declaration view")?;
            assert_eq!(statement.owner(), declaration.span);
            assert_eq!(statement.is_refused(), function.name == "refused");
            assert!(
                !declaration_view.is_refused(),
                "a body refusal belongs to its statement result"
            );
        }
        let first = program.declarations.iter().find(|declaration|
            matches!(&declaration.node, crate::ast::Declaration::Function(function) if function.name == "first"))
            .ok_or("missing accepted warning control")?;
        assert_canonical_node_bindings()?;
        assert_canonical_record_fields()?;
        assert_warning_only_inputs(&checker, &program, first.span)?;
        for body in &checker.checked_bodies {
            assert!(
                checker.checked_declarations.iter().all(|owner| {
                    owner
                        .local
                        .nested
                        .keys()
                        .all(|span| !body.local.nested.contains_key(span))
                }),
                "nested body declarations have one output owner"
            );
        }
        assert_eq!(
            checker.check_work.callable_defaults, 2,
            "each default expression is checked once"
        );
        assert_eq!(checker.check_work.declaration_local_checks, 6);
        assert_eq!(checker.check_work.declaration_finalizations, 6);
        assert_eq!(checker.check_work.field_defaults, 2);
        assert_eq!(checker.check_work.body_local_checks, 2);
        assert_eq!(checker.check_work.body_finalizations, 2);
        eprintln!(
            "declaration-owners\towners={}\tbodies={}\tdefault_checks={}\tfield_default_checks={}\tdefaults_in_body=0\trefusals={}",
            checker.check_work.declaration_local_checks,
            checker.check_work.body_local_checks,
            checker.check_work.callable_defaults,
            checker.check_work.field_defaults,
            errors.len()
        );
        Ok(())
    }

    /// Capture all local fact families and ordered pending decisions after a body. These verification snapshots never
    /// become producer inputs; only unordered Debug containers are sorted and every ordered element is retained.
    pub(in crate::typechecker) fn observe_body_local(&mut self, span: Span) {
        // Reconstruct only the legacy observation container in this test adapter. It never becomes an input to
        // checking or settlement and performs no semantic operations.
        if !self.legacy_body_checking && !self.body_checks.is_empty() {
            let enclosing = BodyLocal::take(self);
            let nested = self.type_info.declarations.nested_declaration_identities.clone();
            let errors = self.errors.clone();
            let warnings = self.warnings.clone();
            enclosing.clone().install(self);
            for local in self.body_enclosing_observations.clone() {
                local.append(self);
            }
            for input in self.body_checks.clone() {
                input.local().clone().append(self);
            }
            self.capture_body_observation(span);
            enclosing.install(self);
            self.type_info.declarations.nested_declaration_identities = nested;
            self.errors = errors;
            self.warnings = warnings;
            return;
        }
        self.capture_body_observation(span);
    }

    /// Capture exact checked containers without changing the checker or filtering any field.
    fn capture_body_observation(&mut self, span: Span) {
        let value = format!(
            "{:?}",
            (
                &self.type_info.expressions,
                &self.type_info.references,
                &self.type_info.calls,
                &self.type_info.protocols,
                &self.type_info.rust,
                &self.type_info.traits,
                &self.type_info.c_abi,
                (
                    &self.type_info.body_ir_iterator_sum_items,
                    &self.type_info.body_ir_newtypes,
                ),
                &self.mutation,
                &self.pending_uncopyable_dict_lookups,
                &self.errors,
                &self.warnings,
            )
        );
        self.body_local_observations.push((span, canonical_debug(&value)));
    }
}

impl TypeChecker {
    /// Extend the existing cold baseline with edit reuse: applicability is proved from exact unchanged ASTs and G1
    /// declaration projections at fixed coordinates. The harness calls the production local/finalization adapters;
    /// it is not an incremental engine, a persistent cache, or proof of position remapping.
    pub(in crate::typechecker) fn assert_body_edit_reuse() -> Result<(), Box<dyn std::error::Error>> {
        let program_text = |body: &str| {
            format!(
                "def touch(mut items: list[int]) -> None:\n    {body:<24}\ndef first() -> None:\n    items = [1]\n    touch(items)\ndef second() -> None:\n    items = [2]\n    touch(items)\ndef sibling(value: int = 3) -> int:\n    return value\n"
            )
        };
        let parse = |source: &str| -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
        };
        let original = parse(&program_text("println(1)"))?;
        let mut envelope = TypeChecker::new();
        envelope.prepare_body_edit_program(&original);
        let environment = canonical_debug(&format!(
            "{:?}",
            (
                &envelope.type_info.declarations,
                envelope.symbols.all_symbols(),
                &envelope.type_aliases
            )
        ));
        let mut base = TypeChecker::new();
        assert!(base.check_test_program(&original).is_ok());
        assert_eq!(base.checked_bodies.len(), 4);
        assert_eq!(base.check_work.callable_defaults, 1);
        for (body, expected_finalizations, expected_reuses) in
            [("println(2)", 1, 3), ("touch(items)", 1, 3), ("items.append(2)", 3, 1)]
        {
            let edited = parse(&program_text(body))?;
            let mut candidate = TypeChecker::new();
            candidate.prepare_body_edit_program(&edited);
            let mut positions = DiagnosticPositions::new(&edited, candidate.symbols.declaration_origin());
            // This fixture has no imports, decorators or signature influences. The default-bearing sibling's
            // exact syntax and the complete G1 projection must be equal before its declaration output is reused.
            assert_eq!(
                canonical_debug(&format!(
                    "{:?}",
                    (
                        &candidate.type_info.declarations,
                        candidate.symbols.all_symbols(),
                        &candidate.type_aliases
                    )
                )),
                environment
            );
            candidate.validate_source_type_names = true;
            for (index, declaration) in edited.declarations.iter().enumerate() {
                if index == 0 {
                    candidate.check_environment_declaration(declaration);
                } else {
                    assert_eq!(
                        declaration, &original.declarations[index],
                        "exact local syntax/coordinate precondition"
                    );
                    let declaration_value = base
                        .checked_declarations
                        .iter()
                        .find(|checked| checked.local.owner == declaration.span)
                        .ok_or("missing sibling declaration value")?;
                    candidate
                        .reuse_checked_declaration(std::sync::Arc::clone(declaration_value), &mut positions)
                        .map_err(|fault| format!("{fault:?}"))?;
                    let checked = base
                        .checked_bodies
                        .iter()
                        .find(|checked| checked.local.owner == declaration.span)
                        .ok_or("missing sibling value")?;
                    candidate
                        .reuse_checked_body(std::sync::Arc::clone(checked), &mut positions)
                        .map_err(|fault| format!("{fault:?}"))?;
                }
            }
            let errors = candidate.assert_body_edit_result(
                &edited,
                &base,
                original.declarations[0].span,
                expected_finalizations,
                expected_reuses,
            )?;
            let work = candidate.check_work();
            eprintln!(
                "body-edit\tbody={body}\tlocal_checks={}\tfinalizations={}\treused_views={}\tdeclaration_reuses={}\tdefault_checks={}\tcomponents={}\tmembers={}\terrors={}\tdifferences=0",
                work.body_local_checks,
                work.body_finalizations,
                work.body_view_reuses,
                work.declaration_view_reuses,
                work.callable_defaults,
                work.mutation_components,
                work.mutation_member_visits,
                errors
            );
        }
        Ok(())
    }
    /// Settle the edited records and compare every final fact and diagnostic with an independently checked program.
    fn assert_body_edit_result(
        &mut self,
        edited: &crate::ast::Program,
        base: &Self,
        changed: Span,
        expected_finalizations: usize,
        expected_reuses: usize,
    ) -> Result<usize, Box<dyn std::error::Error>> {
        let mut positions = DiagnosticPositions::new(edited, self.symbols.declaration_origin());
        self.settle_body_checks(&mut positions)?;
        self.record_program_lowering_facts(edited);
        let result = self.finish_program_check(edited);
        let mut legacy = TypeChecker::new();
        let fresh = legacy.legacy_check_program(edited);
        self.assert_test_diagnostics(&result);
        legacy.assert_test_diagnostics(&fresh);
        assert_eq!(result, fresh, "complete ordered diagnostics after edit");
        self.observe_body_local(Span::default());
        legacy.observe_body_local(Span::default());
        assert_eq!(
            self.body_local_observations.last(),
            legacy.body_local_observations.last(),
            "all final fact families after edit"
        );
        assert_eq!(
            self.type_info.semantic_fact_store(&[]).render_snapshot(),
            legacy.type_info.semantic_fact_store(&[]).render_snapshot(),
            "complete semantic facts after edit"
        );
        assert_eq!(
            self.type_info.declarations.nested_declaration_identities,
            legacy.type_info.declarations.nested_declaration_identities,
            "unused lexical declarations survive reuse"
        );
        let work = self.check_work();

        assert_eq!(work.body_local_checks, 1);
        assert_eq!(work.body_finalizations, expected_finalizations);
        assert_eq!(work.body_view_reuses, expected_reuses);
        assert_eq!(work.declaration_view_reuses, 3);
        assert_eq!(work.callable_defaults, 0);
        assert_eq!(
            work.mutation_arguments,
            legacy.check_work().mutation_arguments,
            "cached obligations receive the current traversal binding"
        );
        for previous in base
            .checked_bodies
            .iter()
            .filter(|checked| checked.local.owner != changed)
        {
            let current = self
                .checked_bodies
                .iter()
                .find(|checked| checked.local.owner == previous.local.owner)
                .ok_or("missing final sibling")?;
            let subscribed = !previous.effect_reads.is_empty();
            assert_eq!(
                std::sync::Arc::ptr_eq(previous, current),
                expected_reuses == 3 || !subscribed
            );
            assert!(
                std::sync::Arc::ptr_eq(&previous.local, &current.local),
                "caller local facts are reused even when its effect decision changes"
            );
        }
        Ok(result.as_ref().err().map_or(0, Vec::len))
    }

    /// Prepare exactly the production G1 envelope before a test driver admits any reused body.
    fn prepare_body_edit_program(&mut self, program: &crate::ast::Program) {
        self.reset_program_check(program, false);
        self.collect_program_check_declarations(program);
        self.record_program_header_facts();
        self.record_source_declaration_identities(program);
        self.visibility_point = super::super::VisibilityPoint::Collected;
        self.prepare_program_body_facts();
    }
}

/// Stored diagnostic families of one settled owner, compared as values.
fn stored_values(view: &CheckedBodyView) -> impl PartialEq + std::fmt::Debug + '_ {
    (
        &view.diagnostics,
        &view.warnings,
        &view.mutation,
        &view.dictionary,
        &view.open,
    )
}

/// A checked revision: its syntax, the settled checker and its fresh published diagnostics.
struct CheckedRevision {
    source: String,
    program: crate::ast::Program,
    checker: TypeChecker,
    errors: Vec<crate::diagnostics::CompileError>,
}

impl CheckedRevision {
    /// Parse and check one revision through the production entry point.
    fn check(source: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        let errors = checker.check_test_program(&program).err().ok_or("expected refusals")?;
        let work = checker.check_work();
        assert!(
            work.stored_diagnostics >= errors.len(),
            "every refusal is a stored value"
        );
        assert_eq!(work.detached_anchors, 0, "every stored range is anchored to syntax");
        Ok(Self {
            source: source.to_owned(),
            program,
            checker,
            errors,
        })
    }

    /// Bind stored values of any revision to this revision's syntax.
    fn positions(&self) -> DiagnosticPositions<'_> {
        DiagnosticPositions::new(&self.program, self.checker.symbols.declaration_origin())
    }

    /// The settled view of the named callable's statements.
    fn body(&self, name: &str) -> Result<&CheckedBodyView, Box<dyn std::error::Error>> {
        let declaration = self
            .program
            .declarations
            .iter()
            .find(|declaration| {
                matches!(&declaration.node, crate::ast::Declaration::Function(function) if function.name == name)
            })
            .ok_or("missing declaration")?;
        Ok(self
            .checker
            .checked_body(declaration.span)
            .ok_or("missing settled body")?)
    }

    /// The `file:line:` prefix of a rendered diagnostic in this revision.
    fn line_of(&self, error: &crate::diagnostics::CompileError) -> Option<usize> {
        let rendered = crate::diagnostics::format_error("case.incn", &self.source, error);
        let (_, after) = rendered.split_once("case.incn:")?;
        after.split(':').next()?.parse().ok()
    }
}

impl TypeChecker {
    /// BE-34 on settled production storage. A comment above a refused body, or above its refused statement, leaves
    /// every stored diagnostic value equal: local refusals, an advisory with a related range, a deferred mutation
    /// decision and a dictionary decision. The earlier revision's stored values render the edited revision's fresh
    /// diagnostics, so the reported line moves. A changed or removed owner refuses the binding instead, and
    /// publishing such a value returns the compiler's own fault rather than panicking.
    pub(in crate::typechecker) fn assert_stored_diagnostics_follow_comment_edits()
    -> Result<(), Box<dyn std::error::Error>> {
        let program = |above: &str, inside: &str, value: &str| {
            format!(
                "{above}def refused() -> int:\n{inside}    return {value}\ndef touch(mut items: list[int]) -> None:\n    items.append(2)\ndef caller() -> None:\n    items = [1]\n    touch(items)\ndef dead() -> int:\n    return 1\n    println(\"never\")\n    println(\"again\")\ndef numbers() -> Generator[int]:\n    yield 1\ndef pick(streams: dict[str, Generator[int]], key: str) -> Option[Generator[int]]:\n    return streams.get(key)\n"
            )
        };
        let base = CheckedRevision::check(&program("", "", "\"wrong\""))?;
        let refused = base.body("refused")?;
        let stored = refused.diagnostics.first().ok_or("missing stored refusal")?;
        assert_eq!(base.line_of(&base.errors[0]), Some(2));
        assert!(
            !base.body("caller")?.mutation.is_empty(),
            "the caller stores its mutation decision"
        );
        assert!(
            !base.body("pick")?.dictionary.is_empty(),
            "the lookup stores its dictionary decision"
        );
        assert!(
            !base.body("dead")?.warnings.is_empty(),
            "the dead tail stores its advisory"
        );

        // ---- Comment-only edits keep every stored value ----
        let edits = [
            ("# A comment above the refused body.\n", ""),
            ("", "    # A comment above the refused statement.\n"),
        ];
        for (above, inside) in edits {
            let edited = CheckedRevision::check(&program(above, inside, "\"wrong\""))?;
            for name in ["refused", "touch", "caller", "dead", "numbers", "pick"] {
                assert_eq!(
                    stored_values(base.body(name)?),
                    stored_values(edited.body(name)?),
                    "{name}: stored diagnostic values are equal across a comment-only edit"
                );
            }
            let mut positions = edited.positions();
            let rendered = positions.render(stored).map_err(|fault| format!("{fault:?}"))?;
            assert_eq!(
                rendered, edited.errors[0],
                "the stored value renders the fresh diagnostic"
            );
            assert_eq!(
                edited.line_of(&rendered),
                Some(3),
                "the rendered line moves with the edit"
            );
            for view in edited.checker.checked_bodies.iter() {
                for (_, value) in view.mutation.iter().chain(&view.dictionary) {
                    let decision = positions.render(value).map_err(|fault| format!("{fault:?}"))?;
                    assert!(
                        edited.errors.contains(&decision),
                        "a stored decision renders a fresh refusal"
                    );
                }
                for value in &view.warnings {
                    let advisory = positions.render(value).map_err(|fault| format!("{fault:?}"))?;
                    assert!(
                        edited.checker.warnings.contains(&advisory),
                        "a stored advisory renders fresh"
                    );
                }
            }
            eprintln!(
                "be34-stored\tedit={}\tstored={}\tnode_relative={}\tdetached={}\toriginal_line=2\trendered_line=3\tstored_values_equal=true",
                if above.is_empty() { "statement" } else { "body" },
                edited.checker.check_work().stored_diagnostics,
                edited.checker.check_work().node_relative_anchors,
                edited.checker.check_work().detached_anchors
            );
        }

        // ---- Semantic edits refuse the binding ----
        let changed = CheckedRevision::check(&program("", "", "\"different\""))?;
        assert_ne!(stored_values(refused), stored_values(changed.body("refused")?));
        assert_eq!(
            changed.positions().render(stored).err(),
            Some(AnchorFault::ChangedOwner)
        );
        let renamed = CheckedRevision::check(&program("", "", "\"wrong\"").replacen("def refused", "def moved", 1))?;
        assert_eq!(
            renamed.positions().render(stored).err(),
            Some(AnchorFault::MissingOwner)
        );
        // Publication assumes the binding was established, so a value that does not bind is the compiler's own
        // fault: it returns as an internal compiler error the caller reports, not a panic.
        assert_eq!(
            renamed.positions().publish(stored).err(),
            Some(DiagnosticValueFault::Unbound(AnchorFault::MissingOwner))
        );
        Ok(())
    }
}

/// Warning and lint diagnostics preserve accepted native predecessor reads independently of other owners' failures.
/// The control is stored as the checker stores a local diagnostic, as an anchored value of the checked program.
fn assert_warning_only_inputs(
    checker: &TypeChecker,
    program: &crate::ast::Program,
    span: Span,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut warning_only = checker
        .checked_body(span)
        .ok_or("missing warning control body")?
        .clone();
    let declaration = checker
        .checked_declaration(span)
        .ok_or("missing warning control declaration")?;
    let mut positions = DiagnosticPositions::new(program, checker.symbols.declaration_origin());
    let mut warning = crate::diagnostics::CompileError::warning("warning control".to_owned(), span);
    for kind in [
        crate::diagnostics::ErrorKind::Warning,
        crate::diagnostics::ErrorKind::Lint,
    ] {
        warning.kind = kind;
        warning_only.diagnostics = vec![positions.store(warning.clone())?];
        assert!(
            !warning_only.is_refused(),
            "non-fatal diagnostics keep an accepted predecessor readable"
        );
        warning_only.reference_inputs(declaration)?;
    }
    Ok(())
}

/// Canonical nodes and binding owners survive comments and changed-length sibling edits; invalid anchors fail closed.
fn assert_canonical_node_bindings() -> Result<(), Box<dyn std::error::Error>> {
    let source = |prefix: &str, inside: &str, value: &str| {
        format!(
            "def first() -> int:\n    return {prefix}1\ndef second(value: int) -> int:\n{inside}    return {value}\ndef main() -> None:\n    println(second(2))\n"
        )
    };
    let parse = |source: &str| -> Result<crate::ast::Program, String> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    };
    let before = parse(&source("", "", "value"))?;
    let after = parse(&source("100 + ", "    # a moved return\n", "value"))?;
    let changed = parse(&source("", "", "value + 1"))?;
    let prepare = |program: &crate::ast::Program| {
        let mut checker = TypeChecker::new();
        checker.prepare_body_edit_program(program);
        checker
    };
    let checker = prepare(&before);
    let moved_checker = prepare(&after);
    let changed_checker = prepare(&changed);
    let old = SemanticNodeBindings::new(&checker, &before, before.declarations[1].span)?;
    let moved = SemanticNodeBindings::new(&moved_checker, &after, after.declarations[1].span)?;
    let changed = SemanticNodeBindings::new(&changed_checker, &changed, changed.declarations[1].span)?;
    let anchor = old.anchor(before.declarations[1].span)?;
    assert_eq!(anchor, moved.anchor(after.declarations[1].span)?);
    assert_eq!(moved.resolve(&anchor)?, after.declarations[1].span);
    assert_ne!(moved.resolve(&anchor)?, before.declarations[1].span);
    assert_eq!(changed.resolve(&anchor), Err(NodeBindingError::ChangedBody));
    let wrong = SemanticNodeBindings::new(&checker, &before, before.declarations[0].span)?;
    assert_eq!(wrong.resolve(&anchor), Err(NodeBindingError::WrongOwner));
    let mut malformed = anchor.clone();
    malformed.path.push_str("/missing");
    assert_eq!(moved.resolve(&malformed), Err(NodeBindingError::MissingNode));
    assert_eq!(
        checker.check_work().body_local_checks,
        0,
        "source owner and nodes precede body checking"
    );
    let mut checked_before = TypeChecker::new();
    let mut checked_after = TypeChecker::new();
    assert!(checked_before.check_test_program(&before).is_ok());
    assert!(checked_after.check_test_program(&after).is_ok());
    let before_bindings = checked_before
        .checked_declaration(before.declarations[1].span)
        .ok_or("missing parameter writer")?;
    let after_bindings = checked_after
        .checked_declaration(after.declarations[1].span)
        .ok_or("missing moved parameter writer")?;
    let before_ids = old.binding_identities(before_bindings.local.nested.values())?;
    let after_ids = moved.binding_identities(after_bindings.local.nested.values())?;
    assert!(!before_ids.is_empty(), "the parameter has an owner-relative identity");
    assert_eq!(
        before_ids.values().collect::<Vec<_>>(),
        after_ids.values().collect::<Vec<_>>()
    );
    Ok(())
}

/// The records of one owner read one inventory of its syntax, whichever of them asks first. The header, whose records
/// leave out the statements, has its own.
#[test]
fn records_of_one_owner_share_its_syntax_inventory() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def first(value: int) -> int:\n    return value\ndef second(value: int) -> int:\n    return value\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    assert!(checker.check_test_program(&program).is_ok());
    let [first, second] = [0, 1].map(|index| program.declarations[index].span);
    let one = SemanticNodeBindings::new(&checker, &program, first)?;
    let again = SemanticNodeBindings::new(&checker, &program, first)?;
    let header = SemanticNodeBindings::declaration(&checker, &program, first)?;
    let other = SemanticNodeBindings::new(&checker, &program, second)?;
    assert!(std::ptr::eq(one.physical_nodes(), again.physical_nodes()));
    assert!(header.physical_nodes().len() < one.physical_nodes().len());
    assert!(!std::ptr::eq(one.physical_nodes(), other.physical_nodes()));
    assert_eq!(&SemanticNodeBindings::identity(&checker, &program, first)?, one.owner());
    assert_expression_identity_publication_shares_its_payload()?;
    Ok(())
}

/// A body's immutable component identities reach the module view without a second payload allocation.
fn assert_expression_identity_publication_shares_its_payload() -> Result<(), Box<dyn std::error::Error>> {
    let program = parsed("model Item:\n    value: int\ndef keep(item: Item) -> Item:\n    return item\n")?;
    let mut checker = TypeChecker::new();
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut observed = 0;
    for body in &checker.checked_bodies {
        for (span, identities) in &body.local.expressions.expression_type_identities {
            let published = checker
                .type_info
                .expressions
                .expression_type_identities
                .get(span)
                .ok_or("the module lost an expression's component identities")?;
            assert!(
                identities
                    .values()
                    .zip(published.values())
                    .all(|(local, module)| std::ptr::eq(local, module)),
                "body publication duplicated immutable identities"
            );
            assert!(!identities.is_empty());
            assert_eq!(
                postcard::to_stdvec(identities)?,
                postcard::to_stdvec(&identities.to_map())?,
                "compact identities changed the physical-input map encoding"
            );
            observed += 1;
        }
    }
    assert!(observed > 0, "the nominal fixture must publish component identities");
    Ok(())
}

/// Native reconstruction consumes primitive fields after the original checker is gone, retaining every field.
fn assert_canonical_record_fields() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    println(\"hello\")\n";
    let moved = "# above\n\ndef main() -> None:\n    # inside\n    println(\"hello\")\n";
    for declaration in [true, false] {
        let fields = super::records::fixture_record(source, "main", declaration)?;
        let edited = super::records::fixture_record(moved, "main", declaration)?;
        assert_eq!(
            fields, edited,
            "the native primitive projection excludes every position"
        );
        super::records::verify_fixture(moved, "main", fields.clone())?;
        if !declaration {
            let mut corrupted = fields;
            let field = corrupted
                .rows
                .iter_mut()
                .find(|row| row[0] == "type" && row[2] == "expr" && row[3] == "str")
                .ok_or("missing scalar type negative control")?;
            field[3] = "int".into();
            assert!(
                matches!(
                    super::records::verify_fixture(moved, "main", corrupted),
                    Err(NodeBindingError::BaselineDifference(_))
                ),
                "the baseline compares native facts, not just their keys"
            );
        }
    }
    assert_canonical_record_controls()?;
    Ok(())
}

/// Refused and warning-only owners retain their own status, recipe fields and current rendered source positions;
/// a match's unrepresented loan-free-subject fact refuses the initial canonical profile.
fn assert_canonical_record_controls() -> Result<(), Box<dyn std::error::Error>> {
    let exact_numeric = "def preserve(value: i32) -> i32:\n    return value\n";
    for declaration in [true, false] {
        let fields = super::records::fixture_record(exact_numeric, "preserve", declaration)?;
        super::records::verify_fixture(exact_numeric, "preserve", fields)?;
    }
    let dictionary = "def preserve(values: dict[str, list[str]]) -> dict[str, list[str]]:\n    return values\n";
    for declaration in [true, false] {
        let fields = super::records::fixture_record(dictionary, "preserve", declaration)?;
        super::records::verify_fixture(dictionary, "preserve", fields)?;
    }
    let constructor = "model Box:\n    value: int\n\ndef make() -> Box:\n    return Box(value=1)\n";
    let fields = super::records::fixture_record(constructor, "make", false)?;
    super::records::verify_fixture(constructor, "make", fields)?;
    let refused = "def main() -> int:\n    return \"wrong\"\n";
    let warning = "def main() -> None:\n    println(\"hello\")\n    return\n    println(\"unreachable\")\n";
    for source in [refused, warning] {
        let moved = format!("# moved owner\n{source}");
        let fields = super::records::fixture_record(source, "main", false)?;
        let status = fields
            .rows
            .iter()
            .find(|row| row[0] == "status")
            .ok_or("missing status")?;
        assert_eq!(status[3], (source == refused).to_string());
        assert_eq!(fields, super::records::fixture_record(&moved, "main", false)?);
        let before = super::records::verify_fixture(source, "main", fields.clone())?;
        let after = super::records::verify_fixture(&moved, "main", fields.clone())?;
        assert!(!before.is_empty());
        assert_ne!(before, after, "rendering follows the current source revision");
        let mut wrong_owner = fields.clone();
        wrong_owner.rows[0][1].push_str("wrong");
        assert!(super::records::verify_fixture(source, "main", wrong_owner).is_err());
        let mut wrong_profile = fields.clone();
        wrong_profile.rows[0][3].push_str("wrong");
        assert!(super::records::verify_fixture(source, "main", wrong_profile).is_err());
        let changed = source.replace("hello", "different").replace("wrong", "different");
        assert!(super::records::verify_fixture(&changed, "main", fields.clone()).is_err());
        let mut malformed = fields;
        let field = malformed
            .rows
            .iter_mut()
            .skip(1)
            .find(|row| !row[1].is_empty())
            .ok_or("missing anchored field")?;
        field[1].push_str("/missing");
        assert!(super::records::verify_fixture(source, "main", malformed).is_err());
    }
    let matched = "def main() -> int:\n    match 1:\n        1 => return 2\n        _ => return 3\n";
    let fields = super::records::fixture_record(matched, "main", false)?;
    super::records::verify_fixture(matched, "main", fields)?;
    let field =
        "model Document:\n    value: str\n\ndef required_text(value: Document) -> str:\n    return value.value\n";
    let fields = super::records::fixture_record(field, "required_text", false)?;
    super::records::verify_fixture(field, "required_text", fields)?;
    let ordered = "def touch(mut items: list[int]) -> None:\n    pass\n\ndef caller() -> None:\n    items = [1]\n    touch(items)\n\ndef later() -> int:\n    return 1\n";
    let later = super::records::fixture_record(ordered, "later", true)?;
    super::records::verify_fixture(ordered, "later", later)?;
    Ok(())
}
