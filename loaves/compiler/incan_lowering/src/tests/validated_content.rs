//! A generated validating constructor records its selected contract and the defaults it actually evaluates.

use std::sync::Arc;

use incan_mir_plan_native::{Local, PlanType, source_span};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BodyIrModule, CallableParam, CallableParamDefault, Constant, DefaultComputation,
    FieldMetadata, LocalDecl, LocalId, LocalOrigin, MethodPartialDefaults, NamedCallableTarget, Operand, ScopeId,
    ValidatedConstructor,
};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanCallableParamKind, IncanInputAccess, IncanPrimitiveType, IncanType,
    SemanticSourceTargetKind,
};

use super::bodies::empty_body;
use super::model_types::nominal;
use crate::declared_content::DeclaredContent;
use crate::declared_content_records::{self, ContentRecord};
use crate::function_frames::FrameRequests;
use crate::program_context::{ProgramContext, synthetic_program_context};
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::validated_constructors::lower_validated_constructor;

/// Mint stable checked identities for this small production-boundary fixture.
fn identity(name: &str, kind: SemanticSourceTargetKind) -> CanonicalSymbolId {
    CanonicalSymbolId::module_declaration(vec!["app".into()], name, kind, HirSourceSpan::new(0, 10))
}

/// One checked integer field default; all payload ownership stays in its declaring frame.
fn parameter(slot: u32, value: i64) -> CallableParam {
    CallableParam {
        local: LocalId(slot),
        name: format!("field{slot}"),
        ty: IncanType::Primitive(IncanPrimitiveType::Int),
        kind: IncanCallableParamKind::Normal,
        span: HirSourceSpan::new(0, 10),
        default: CallableParamDefault::Source(Box::new(DefaultComputation {
            span: HirSourceSpan::new(0, 10),
            stmts: Vec::new(),
            result: Operand::Constant(Constant::Int(value)),
        })),
        mutable: false,
        native_owned: false,
        native_vector: false,
        input_access: IncanInputAccess::Inferred,
    }
}

/// Retain the checked local carrier and receiver provenance for each parameter.
fn locals(parameters: &[CallableParam]) -> Vec<LocalDecl> {
    parameters
        .iter()
        .map(|parameter| LocalDecl {
            id: parameter.local,
            name: Some(parameter.name.clone()),
            identity: None,
            ty: parameter.ty.clone(),
            inferred_loan: false,
            origin: if parameter.name == "self" {
                LocalOrigin::Receiver { mutable: false }
            } else {
                LocalOrigin::Parameter
            },
            scope: ScopeId(0),
            span: parameter.span,
        })
        .collect()
}

/// The required receiver of a retained method or partial; its local's provenance supplies native shared borrowing.
fn receiver() -> CallableParam {
    let mut receiver = parameter(0, 0);
    receiver.name = "self".into();
    receiver.default = CallableParamDefault::Required;
    receiver.ty = IncanType::Named("Conf".into());
    receiver
}

/// A model with a supplied first field, an omitted second field and an unrelated method preset.
fn module(selected: i64, unused: i64, preset: i64, description: &str, required: Vec<usize>) -> BodyIrModule {
    let mut module = BodyIrModule::declarations_only("app".into());
    let owner = identity("Conf", SemanticSourceTargetKind::Model);
    let mut declaration = nominal(owner.clone(), "Conf", &[]);
    declaration.fields = vec!["first".into(), "second".into()];
    declaration.field_types = vec![IncanType::Primitive(IncanPrimitiveType::Int); 2];
    declaration.field_identities = ["first", "second"]
        .iter()
        .map(|name| identity(name, SemanticSourceTargetKind::Field))
        .collect();
    let mut defaults = empty_body("Conf");
    defaults.canonical = Some(owner);
    let mut supplied = parameter(0, 0);
    supplied.default = CallableParamDefault::Required;
    defaults.params = if required == [1] {
        let mut second = parameter(1, 0);
        second.default = CallableParamDefault::Required;
        vec![parameter(0, selected), second]
    } else {
        vec![supplied, parameter(1, selected)]
    };
    defaults.locals = locals(&defaults.params);
    declaration.has_field_defaults = true;
    declaration.field_default_body = Some(Box::new(defaults));
    declaration.reflection_metadata = Some(vec![
        FieldMetadata {
            name: "first".into(),
            record_identity: vec![1],
            record_canonical: true,
            renamed_from: Vec::new(),
            renamed_from_lifecycle: None,
            position: 0,
            default_is_empty: false,
            alias: None,
            description: Some(description.into()),
            type_name: "int".into(),
            has_default: required != [0],
        },
        FieldMetadata {
            name: "second".into(),
            record_identity: vec![2],
            record_canonical: true,
            renamed_from: Vec::new(),
            renamed_from_lifecycle: None,
            position: 1,
            default_is_empty: false,
            alias: None,
            description: None,
            type_name: "int".into(),
            has_default: required != [1],
        },
    ]);
    declaration.validated_constructor = Some(ValidatedConstructor {
        constructor: identity("new", SemanticSourceTargetKind::Method),
        validator: identity("validate", SemanticSourceTargetKind::Method),
        required_fields: required,
    });
    let mut partial = empty_body("raised");
    partial.canonical = Some(identity("raised", SemanticSourceTargetKind::Method));
    partial.params = vec![receiver(), parameter(1, unused), parameter(2, preset)];
    partial.locals = locals(&partial.params);
    declaration.method_partial_defaults.push(MethodPartialDefaults {
        name: "preset".into(),
        target: identity("raised", SemanticSourceTargetKind::Method),
        span: HirSourceSpan::new(0, 10),
        frame: Box::new(partial),
    });
    // The test observes constructor expansion before native execution; the selected validator has a trivial unit
    // carrier, so unrelated Result layout setup cannot hide the required-field and default-taking boundary.
    let mut validator = empty_body("validate");
    validator.canonical = Some(identity("validate", SemanticSourceTargetKind::Method));
    validator.params = vec![receiver()];
    validator.locals = locals(&validator.params);
    validator.param_locals = vec![LocalId(0)];
    module.nominal_declarations.push(declaration);
    module.bodies.push(validator);
    module
}

/// Lower the production constructor and retain its typed product requests plus the native content input.
fn lowered(module: &BodyIrModule) -> Result<(ProgramContext, Vec<Vec<u8>>, Option<String>), String> {
    let constructors = crate::native_type_identity::constructor_index(&module.nominal_declarations);
    let mut program = synthetic_program_context(module, Arc::new(constructors));
    program.body_indices = crate::body_index::body_index(module);
    let span = source_span("constructor.incn", 1, 1);
    let mut builder = synthetic_builder(
        program.lowering_frame(),
        SyntheticFrame {
            locals: vec![Local {
                ty: PlanType::Unit,
                span: span.clone(),
            }],
            parameter_count: 0,
            file: "constructor.incn".into(),
            module_identity: "app".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "construct".into(),
            owned: Vec::new(),
        },
    );
    builder.new_block(&span);
    let target = NamedCallableTarget {
        name: "new".into(),
        direct_call_id: None,
        builtin: None,
        canonical: Some(identity("new", SemanticSourceTargetKind::Method)),
        receiver_type: Some(IncanType::Named("Conf".into())),
        type_args: Vec::new(),
        trait_arguments: None,
        binding: ArgumentBinding::UnresolvedPositional,
    };
    let required = module.nominal_declarations[0]
        .validated_constructor
        .as_ref()
        .ok_or("test constructor contract missing")?
        .required_fields
        .len();
    let args = vec![ArgumentElement::One(Operand::Constant(Constant::Int(9))); required];
    assert!(lower_validated_constructor(
        module,
        &mut builder,
        &target,
        &args,
        &None,
        &span
    )?);
    let requests = FrameRequests {
        taken: DeclaredContent::settle(module, &builder.program)?,
        ..FrameRequests::default()
    };
    let encoded = requests.encode(module, &program)?;
    assert_eq!(
        encoded.len(),
        3,
        "constructor must record its contract, evaluated default and native input"
    );
    let kinds = encoded
        .iter()
        .map(|bytes| declared_content_records::decode(bytes))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter_map(|row| match row {
            ContentRecord::Supplier(row) => Some(row.kind),
            ContentRecord::Native(_) => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(kinds, vec!["default".to_owned(), "validated-constructor".to_owned()]);
    Ok((program, encoded, requests.taken.input()?))
}

/// Extend the existing declaration-content case with real constructor lowering and negative invalidation controls.
pub(super) fn constructors_record_only_their_consumed_contract() -> Result<(), String> {
    let first = module(1, 7, 8, "first description", vec![0]);
    let (_, encoded, input) = lowered(&first)?;
    for value in [2, 3, 1] {
        let edited = module(value, 7, 8, "first description", vec![0]);
        let (program, _, current) = lowered(&edited)?;
        assert_eq!(
            FrameRequests::restore(&encoded, &edited, &program).is_some(),
            value == 1
        );
        assert_eq!(current == input, value == 1);
    }
    for edited in [
        module(1, 7, 8, "edited metadata", vec![0]),
        module(1, 40, 8, "first description", vec![0]),
        module(1, 7, 40, "first description", vec![0]),
    ] {
        let (program, _, current) = lowered(&edited)?;
        assert!(
            FrameRequests::restore(&encoded, &edited, &program).is_some(),
            "unused metadata, method defaults and unrelated presets must preserve admission"
        );
        assert_eq!(
            current, input,
            "unused facts changed the constructor native content input"
        );
    }
    let edited = module(1, 7, 8, "first description", vec![1]);
    let (program, _, current) = lowered(&edited)?;
    assert!(FrameRequests::restore(&encoded, &edited, &program).is_none());
    assert_ne!(
        current, input,
        "required-field selection must change the constructor input"
    );
    let mut edited = module(1, 7, 8, "first description", vec![0]);
    let validator = identity("revalidate", SemanticSourceTargetKind::Method);
    edited.nominal_declarations[0]
        .validated_constructor
        .as_mut()
        .ok_or("test constructor contract missing")?
        .validator = validator.clone();
    edited.bodies[0].canonical = Some(validator);
    edited.bodies[0].name = "revalidate".into();
    let (program, _, current) = lowered(&edited)?;
    assert!(FrameRequests::restore(&encoded, &edited, &program).is_none());
    assert_ne!(
        current, input,
        "the selected validator must change the constructor input"
    );
    Ok(())
}
