//! A generic `T.try_from(value)` closed at a type that writes its own `try_from` leaves the compiler's automatic
//! conversion and is dispatched as an ordinary trait method (#4694).

use std::sync::Arc;

use incan_mir_plan_native::source_span as plan_span;
use incan_semantics_core::body_ir::{
    ArgumentBinding, BodyIrModule, NamedCallableTarget, StringConversionContract, StringConversionSelection,
};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use crate::native_type_identity::ConstructorIndex;
use crate::program_context::synthetic_program_context;
use crate::string_conversion::string_conversion_callee;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// The standard `TryFrom` trait or its `try_from` slot, as the selected conversion contract names them.
fn convert_symbol(
    name: &str,
    kind: SemanticSourceTargetKind,
    namespace: SymbolNamespace,
    span: (usize, usize),
) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace,
        origin: SymbolOrigin::Package {
            library: incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF.into(),
            module_path: vec!["traits".into(), "convert".into()],
        },
        declaration_name: name.into(),
        kind,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(span.0, span.1),
    }
}

/// A model `Deployment` that adopts `TryFrom[str]` with its own `try_from`, so it has no automatic conversion root.
fn deployment() -> incan_semantics_core::body_ir::NominalDeclaration {
    let mut declaration = super::method_refusals::point(CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Module(vec!["app".into()]),
        declaration_name: "Deployment".into(),
        kind: SemanticSourceTargetKind::Model,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(0, 100),
    });
    declaration.name = "Deployment".into();
    declaration
}

/// The selected `TryFrom.try_from` slot, closed at `Deployment`, is not the compiler's conversion to plan.
#[test]
fn a_type_that_writes_its_own_try_from_uses_the_trait_dispatch() -> Result<(), String> {
    let method = convert_symbol(
        "try_from",
        SemanticSourceTargetKind::Method,
        SymbolNamespace::Member,
        (20, 60),
    );
    let mut module = BodyIrModule::declarations_only("main".into());
    module.string_conversion_contract = StringConversionContract::Selected(Box::new(StringConversionSelection {
        trait_identity: convert_symbol(
            "TryFrom",
            SemanticSourceTargetKind::Trait,
            SymbolNamespace::OrdinaryLexical,
            (0, 100),
        ),
        method_identity: method.clone(),
    }));
    module.nominal_declarations = vec![deployment()];
    let program = synthetic_program_context(&module, Arc::new(ConstructorIndex::default()));
    let frame = SyntheticFrame {
        locals: Vec::new(),
        parameter_count: 0,
        file: "main.incn".into(),
        module_identity: "app".into(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name: "convert".into(),
        owned: Vec::new(),
    };
    let mut builder = synthetic_builder(program, frame);
    let target = NamedCallableTarget {
        name: "try_from".into(),
        direct_call_id: None,
        builtin: None,
        type_args: Vec::new(),
        binding: ArgumentBinding::UnresolvedPositional,
        canonical: Some(method),
        receiver_type: Some(IncanType::Named("Deployment".into())),
        trait_arguments: None,
    };
    let selected = string_conversion_callee(&module, &mut builder, &target, &plan_span("main.incn", 1, 1))?;
    assert!(
        selected.is_none(),
        "an authored try_from was taken as the automatic conversion"
    );
    Ok(())
}
