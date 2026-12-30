//! A narrowed field and receiver retain the same union owner, through both owned storage and a shared loan.

use incan_mir_plan_native::{Local, PlanType, carrier_index, source_span};
use incan_semantics_core::body_ir::{BodyIrModule, LocalId, Place, PlaceElem};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, generic,
};

use super::model_types::nominal;
use crate::frame::place_type;
use crate::layout_types::native_source_type;
use crate::models::{PlaceTables, model_place};
use crate::native_type_identity::constructor_index;
use crate::unions::lower_union_declaration;

/// The backend consumes an explicit checked member projection; neither field nor receiver may read the whole union.
#[test]
fn narrowed_fields_and_receivers_project_without_another_owner() -> Result<(), String> {
    let span = source_span("union_views.incn", 1, 1);
    let owner = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "Failure",
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 20),
    );
    let field = CanonicalSymbolId::module_declaration(
        vec!["app".into()],
        "detail",
        SemanticSourceTargetKind::Field,
        HirSourceSpan::new(1, 10),
    );
    let mut declaration = nominal(owner, "Failure", &[]);
    declaration.fields = vec!["detail".into()];
    declaration.field_identities = vec![field.clone()];
    declaration.field_types = vec![IncanType::Primitive(IncanPrimitiveType::Str)];
    declaration.field_public = vec![true];
    let mut module = BodyIrModule::declarations_only("app".into());
    module.nominal_declarations.push(declaration);
    let constructors = constructor_index(&module.nominal_declarations);
    let member = IncanType::Named("Failure".into());
    let union = generic(
        "Union".into(),
        vec![member.clone(), IncanType::Primitive(IncanPrimitiveType::Int)],
    );
    let intrinsics = [lower_union_declaration(
        &constructors,
        &module,
        &union,
        &span.file,
        &[],
    )?];
    let native_union = PlanType::Enum(carrier_index(0), intrinsics[0].name.clone());
    let unions = [union];
    let tables = PlaceTables {
        constructors: &constructors,
        declarations: &module.nominal_declarations,
        enums: &[],
        unions: &unions,
        intrinsics: &intrinsics,
    };
    let native_member = native_source_type(
        &constructors,
        &module.nominal_declarations,
        &[],
        &unions,
        &member,
        &intrinsics,
        &span.file,
    )?;
    for storage in [native_union.clone(), PlanType::ScalarRef(vec![native_union])] {
        let locals = [
            Local {
                ty: PlanType::Unit,
                span: span.clone(),
            },
            Local {
                ty: storage,
                span: span.clone(),
            },
        ];
        let mut source = Place::from_local(LocalId(0));
        source.projection.push(PlaceElem::UnionMember { ty: member.clone() });
        let receiver = model_place(tables, &locals, &source, &span, 0)?;
        assert_eq!(receiver.local, 1);
        assert_eq!(place_type(&locals, &receiver), native_member);
        source.projection.push(PlaceElem::field("detail", Some(field.clone())));
        let selected = model_place(tables, &locals, &source, &span, 0)?;
        assert_eq!(selected.local, receiver.local);
        assert_eq!(place_type(&locals, &selected), PlanType::String);
        source.projection.remove(0);
        assert!(
            model_place(tables, &locals, &source, &span, 0).is_err(),
            "an unprojected union has no detail field"
        );
    }
    Ok(())
}
