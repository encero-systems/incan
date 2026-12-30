//! A value enum's raw value is selected by the tag of the enum itself, whether the frame holds it or borrows it.

use std::sync::Arc;

use incan_mir_plan_native::{Local, Place, PlanType, Projection, RvalueKind, StatementKind, source_span};
use incan_semantics_core::body_ir::{
    BodyIrModule, Constant, ValueEnumBacking, ValueEnumDeclaration, ValueEnumVariantDeclaration,
};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, HirSourceSpan, SemanticSourceTargetKind};

use crate::frame::{place_type, temporary};
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::value_enum_methods::select_value_enum_raw;

/// `enum Status(int)` with `Active = 1` and `Closed = 2`.
fn status() -> ValueEnumDeclaration {
    let identity = |name: &str, kind| {
        CanonicalSymbolId::module_declaration(vec!["app".into()], name, kind, HirSourceSpan::new(0, 10))
    };
    let variant = |name: &str, raw| ValueEnumVariantDeclaration {
        direct_declaration_id: CompilerNodeId::declaration_span("app", 11, 20),
        canonical: identity(name, SemanticSourceTargetKind::Variant),
        name: name.into(),
        raw_value: Constant::Int(raw),
    };
    ValueEnumDeclaration {
        direct_declaration_id: CompilerNodeId::declaration_span("app", 0, 10),
        canonical: identity("Status", SemanticSourceTargetKind::Enum),
        name: "Status".into(),
        backing: ValueEnumBacking::Int,
        variants: vec![variant("Active", 1), variant("Closed", 2)],
    }
}

#[test]
fn a_borrowed_value_enum_selects_its_raw_value_by_the_tag_behind_the_loan() -> Result<(), String> {
    let span = source_span("value_enum_tags.incn", 3, 7);
    let mut module = BodyIrModule::declarations_only("app".into());
    module.value_enum_declarations.push(status());
    let owned = PlanType::Enum(0, "Status".into());
    for stored in [
        owned.clone(),
        PlanType::EnumRef(0, "Status".into()),
        PlanType::EnumMutRef(0, "Status".into()),
    ] {
        let mut builder = synthetic_builder(
            synthetic_program_context(&module, Arc::default()).lowering_frame(),
            SyntheticFrame {
                locals: vec![Local {
                    ty: stored.clone(),
                    span: span.clone(),
                }],
                parameter_count: 0,
                file: "value_enum_tags.incn".into(),
                module_identity: "app".into(),
                unions: Vec::new(),
                intrinsics: Vec::new(),
                name: "read_status".into(),
                owned: Vec::new(),
            },
        );
        let entry = builder.new_block(&span);
        builder.select(entry);
        let output = temporary(&mut builder, PlanType::Int, &span);
        let source = Place {
            local: 0,
            projection: Projection::Whole,
            span: span.clone(),
        };
        select_value_enum_raw(&mut builder, 0, source, output, &span)?;
        let tagged = builder
            .blocks
            .iter()
            .flat_map(|block| &block.statements)
            .filter_map(|statement| match &statement.kind {
                StatementKind::Assign(_, value) => match &value.kind {
                    RvalueKind::Discriminant(place) => Some(place_type(&builder.locals, place)),
                    _ => None,
                },
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(tagged, [owned.clone()], "a frame storing {stored:?}");
    }
    Ok(())
}
