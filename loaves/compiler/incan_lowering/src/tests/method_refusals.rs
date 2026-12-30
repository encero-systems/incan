//! A method call whose selected implementation has no matching receiver frame refuses with the reference's text.

use std::sync::Arc;

use incan_mir_plan_native::PlanType;
use incan_semantics_core::body_ir::{
    ArgumentBinding, BodyIrModule, LocalDecl, LocalId, LocalOrigin, MethodTarget, NewtypeDeserialize,
    NewtypeStringConversion, NominalDeclaration, ScopeId,
};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    SymbolNamespace, SymbolOrigin,
};

use super::bodies::empty_body;
use crate::body_index::body_index;
use crate::method_calls::owner_method_index;
use crate::native_type_identity::ConstructorIndex;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// Mint complete source identities for the selected method and its owner.
fn app_symbol(
    name: &str,
    kind: SemanticSourceTargetKind,
    namespace: SymbolNamespace,
    span: (usize, usize),
) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace,
        origin: SymbolOrigin::Module(vec!["app".into()]),
        declaration_name: name.into(),
        kind,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(span.0, span.1),
    }
}

/// Describe the test's fieldless owner without granting it extra implementation facts.
pub(super) fn point(canonical: CanonicalSymbolId) -> NominalDeclaration {
    NominalDeclaration {
        linked_layout_witness: None,
        record_package_identity: None,
        record_identity_absence: None,
        renamed_from: None,
        trait_adoptions: Vec::new(),
        native_item: String::new(),
        class_inheritance: None,
        native_type_arguments: Vec::new(),
        direct_declaration_id: CompilerNodeId::declaration_span("app", 0, 100),
        canonical,
        name: "Point".into(),
        fields: Vec::new(),
        field_identities: Vec::new(),
        field_aliases: Vec::new(),
        field_types: Vec::new(),
        owned_callable_fields: Vec::new(),
        field_public: Vec::new(),
        reflection_fields: None,
        display_method: None,
        newtype_deserialize: NewtypeDeserialize::Unselected,
        newtype_predicates: None,
        newtype_string_conversion: NewtypeStringConversion::Unselected,
        reflection_metadata: None,
        comparison_equality: None,
        public: true,
        has_field_defaults: false,
        field_default_body: None,
        validated_constructor: None,
        method_partial_defaults: Vec::new(),
        derives: Vec::new(),
        named_type_identities: Default::default(),
        type_parameters: Vec::new(),
        type_parameter_count: 0,
    }
}

/// A body named `render` under the implementation identity, with the given locals and no parameters.
fn candidate(implementation: &CanonicalSymbolId, locals: Vec<LocalDecl>) -> incan_semantics_core::body_ir::Body {
    let mut body = empty_body("render");
    body.canonical = Some(implementation.clone());
    body.locals = locals;
    body
}

/// Missing receiver candidates refuse, while an exact declaration projection may accompany its executable.
#[test]
fn a_method_without_a_receiver_frame_names_the_method() {
    let owner_identity = app_symbol(
        "Point",
        SemanticSourceTargetKind::Model,
        SymbolNamespace::OrdinaryLexical,
        (0, 100),
    );
    let implementation = app_symbol(
        "render",
        SemanticSourceTargetKind::Method,
        SymbolNamespace::Member,
        (10, 20),
    );
    let integer = LocalDecl {
        id: LocalId(0),
        name: Some("value".into()),
        identity: None,
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        inferred_loan: false,
        origin: LocalOrigin::UserBinding,
        scope: ScopeId(0),
        span: HirSourceSpan::new(12, 14),
    };
    let mut module = BodyIrModule::declarations_only("main".into());
    module.nominal_declarations = vec![point(owner_identity.clone())];
    module.bodies = vec![
        candidate(&implementation, Vec::new()),
        candidate(&implementation, vec![integer]),
        empty_body("other"),
    ];
    let mut program = synthetic_program_context(&module, Arc::new(ConstructorIndex::default()));
    program.body_indices = body_index(&module);
    let frame = SyntheticFrame {
        locals: Vec::new(),
        parameter_count: 0,
        file: "main.incn".into(),
        module_identity: "app".into(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name: "main".into(),
        owned: Vec::new(),
    };
    let builder = synthetic_builder(program, frame);
    let target = MethodTarget {
        name: "render".into(),
        intrinsic_carrier: None,
        operation: None,
        loaf_trait: None,
        trait_arguments: None,
        canonical: Some(implementation.clone()),
        type_args: Vec::new(),
        native_trait_delegation: None,
        binding: ArgumentBinding::UnresolvedPositional,
    };
    let owner = PlanType::Model(0, "Point".into());
    let refusal = owner_method_index(&module, &target, &owner, &builder).expect_err("no candidate has a receiver");
    assert_eq!(
        refusal,
        "cannot execute method `render`: no executable body matches its checked receiver",
    );
    let mut executable = empty_body("render");
    Arc::make_mut(&mut executable.block)
        .stmts
        .push(incan_semantics_core::body_ir::Statement {
            span: executable.span,
            kind: incan_semantics_core::body_ir::StatementKind::Return { value: None },
        });
    let declaration = executable.declaration_view();
    assert_eq!(
        crate::method_calls::prefer_method_body(&declaration, &executable),
        Ok(true)
    );
    assert_eq!(
        crate::method_calls::prefer_method_body(&executable, &declaration),
        Ok(false)
    );
    assert_eq!(
        crate::method_calls::prefer_method_body(&executable, &executable),
        Ok(false)
    );
    let mut conflicting = executable.clone();
    Arc::make_mut(&mut conflicting.block).stmts.clear();
    conflicting.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
    assert!(crate::method_calls::prefer_method_body(&declaration, &conflicting).is_err());
    Arc::make_mut(&mut conflicting.block).stmts = executable.block.stmts.clone();
    assert!(crate::method_calls::prefer_method_body(&executable, &conflicting).is_err());
}

/// A producer-recorded coverage reason is used when the call needs an unavailable implementation.
#[test]
fn unavailable_loaf_method_uses_its_recorded_coverage_reason() -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeMap;

    use incan_mir_plan_native::source_span;
    use incan_semantics_core::executable_representation::{CoverageReason, ExecutableDiagnosticFacts};

    let mut identity = app_symbol(
        "pick",
        SemanticSourceTargetKind::Method,
        SymbolNamespace::Member,
        (14, 33),
    );
    identity.origin = SymbolOrigin::Package {
        library: "provider".into(),
        module_path: vec!["lib".into()],
    };
    let module = BodyIrModule::declarations_only("consumer".into());
    let mut constructors = ConstructorIndex::default();
    constructors.package_versions.insert("provider".into(), "1.2.3".into());
    let mut program = synthetic_program_context(&module, Arc::new(constructors));
    program.dependency_diagnostics = Arc::new(ExecutableDiagnosticFacts {
        uncovered: BTreeMap::from([(identity.clone(), CoverageReason::RequiredDeclarationUnavailable)]),
        ..Default::default()
    });
    let reason = crate::method_refusals::missing_loaf_callable(&program, &identity)
        .ok_or("expected a refusal for the selected package")?;
    let refusal = crate::method_refusals::FrameRefusal::at(
        reason,
        HirSourceSpan::new(40, 50),
        source_span("src/main.incn", 5, 9),
    )
    .in_frame("main", "src/main.incn")
    .to_string();
    assert!(refusal.contains("error[INCAN-N0102]: Loaf `provider` version 1.2.3 cannot execute `pick`"));
    assert!(refusal.contains("its body requires another unpublished declaration"));
    assert!(refusal.contains("src/main.incn:5:9: needs this declaration"));
    assert!(refusal.ends_with("Rebuild the Loaf with this declaration available or change this call."));
    Ok(())
}

/// Diagnose a synthetic instance refusal at its Loaf form and at the exact planned call that needed it.
#[test]
fn refused_loaf_instance_names_both_sites() -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::BTreeMap;

    use incan_mir_plan_native::{Callee, CalleeKind, Function, TerminatorKind, Unwind, block, place, source_span};
    use incan_semantics_core::executable_representation::{ExecutableDiagnosticFacts, PublishedSource};

    let mut identity = app_symbol(
        "first_or",
        SemanticSourceTargetKind::Function,
        SymbolNamespace::OrdinaryLexical,
        (14, 33),
    );
    identity.origin = SymbolOrigin::Package {
        library: "provider".into(),
        module_path: vec!["lib".into()],
    };
    let module = BodyIrModule::declarations_only("consumer".into());
    let mut constructors = ConstructorIndex::default();
    constructors.package_versions.insert("provider".into(), "1.2.3".into());
    let mut program = synthetic_program_context(&module, Arc::new(constructors));
    let source = PublishedSource {
        file: "src/lib.incn".into(),
        index: Arc::new(
            incan_semantics_core::executable_representation::PublishedFile::from_source(
                &incan_semantics_core::executable_representation::PublicationSource {
                    file: "src/lib.incn",
                    text: "012345678\n012345678\n01234567890123",
                    positions: &Default::default(),
                },
            )?,
        ),
    };
    program.dependency_diagnostics = Arc::new(ExecutableDiagnosticFacts {
        sources: BTreeMap::from([(identity.clone(), source)]),
        ..Default::default()
    });
    let consumer = source_span("src/main.incn", 5, 13);
    let instance = "first_or_3_105_110_116";
    let callee = Callee {
        kind: CalleeKind::Planned(instance.into()),
        span: consumer.clone(),
    };
    let caller = Function::new(
        "main".into(),
        Vec::new(),
        PlanType::Unit,
        Vec::new(),
        vec![block(
            Vec::new(),
            TerminatorKind::Call(callee, Vec::new(), place(0, &consumer), 1, Unwind::Continue),
            &consumer,
        )],
        consumer,
    );
    let refusal = crate::method_refusals::FrameRefusal::at(
        "unsupported Body IR test-only refusal".into(),
        HirSourceSpan::new(24, 31),
        source_span("pub::provider::lib", 2, 1),
    );
    let message = crate::method_refusals::instance_refusal(&program, &identity, instance, &[caller.into()], &refusal)
        .ok_or("expected a refusal for the imported instance")?
        .to_string();
    assert!(message.contains("error[INCAN-N0103]: Loaf `provider` version 1.2.3 could not compile `first_or`"));
    assert!(message.contains("src/lib.incn:3:5: form refused in the Loaf"));
    assert!(message.contains("src/main.incn:5:13: this call needs the declaration"));
    assert!(!message.contains(instance));
    Ok(())
}
