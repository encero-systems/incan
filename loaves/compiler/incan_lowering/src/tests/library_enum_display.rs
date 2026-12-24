//! A source enum compiled in another Loaf displays as its source declares, not through a native Display: its carrier
//! implements none. Only a Rust enum uses its own Display implementation.

use std::sync::Arc;

use incan_mir_plan_native::{CalleeKind, Local, Place, PlanType, Projection, TerminatorKind, source_span};
use incan_semantics_core::body_ir::{
    BodyIrModule, Constant, EnumDeclaration, ValueEnumBacking, ValueEnumDeclaration, ValueEnumVariantDeclaration,
};
use incan_semantics_core::{CompilerNodeId, SymbolOrigin};

use super::enum_layouts::source_enum;
use crate::enum_display::display_enum_place;
use crate::program_context::synthetic_program_context;
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// `pub enum Level(str)` with one variant, published as the item `kinds::Level` by the Loaf or Rust crate `origin`
/// names.
pub(super) fn published(origin: SymbolOrigin, derives: &[&str]) -> EnumDeclaration {
    let mut declaration = source_enum("Level", &[], Vec::new());
    declaration.canonical.origin = origin;
    declaration.native_item = "kinds::Level".into();
    declaration.public = true;
    declaration.derives = derives.iter().map(|derive| (*derive).to_owned()).collect();
    declaration
}

/// The value table entry of the published `Level`: its one variant's raw value is `"high"`.
fn level_values(layout: &EnumDeclaration) -> ValueEnumDeclaration {
    ValueEnumDeclaration {
        direct_declaration_id: CompilerNodeId::declaration_span("kinds", 0, 10),
        canonical: layout.canonical.clone(),
        name: layout.name.clone(),
        backing: ValueEnumBacking::Str,
        variants: vec![ValueEnumVariantDeclaration {
            direct_declaration_id: CompilerNodeId::declaration_span("kinds", 11, 20),
            canonical: layout.variants[0].canonical.clone(),
            name: layout.variants[0].name.clone(),
            raw_value: Constant::Str("high".into()),
        }],
    }
}

/// The native formatting calls `display_enum_place` emits for one owned `Level` local, as their Debug flags; `None`
/// when it leaves the value to its caller's value-enum route.
fn native_formats(module: &BodyIrModule) -> Result<Option<Vec<bool>>, String> {
    let span = source_span("library_enum_display.incn", 3, 7);
    let mut builder = synthetic_builder(
        synthetic_program_context(module, Arc::default()),
        SyntheticFrame {
            locals: vec![Local {
                ty: PlanType::Enum(0, "Level".into()),
                span: span.clone(),
            }],
            parameter_count: 0,
            file: "library_enum_display.incn".into(),
            module_identity: "app".into(),
            unions: Vec::new(),
            intrinsics: Vec::new(),
            name: "show".into(),
            owned: Vec::new(),
        },
    );
    let entry = builder.new_block(&span);
    builder.select(entry);
    let source = Place {
        local: 0,
        projection: Projection::Whole,
        span: span.clone(),
    };
    let Some(_) = display_enum_place(&mut builder, &source, 0, "Level", &span)? else {
        return Ok(None);
    };
    let formats = builder
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::FormatValue(_, debug) => Some(*debug),
                _ => None,
            },
            _ => None,
        })
        .collect();
    Ok(Some(formats))
}

pub(super) fn package() -> SymbolOrigin {
    SymbolOrigin::Package {
        library: "kinds".into(),
        module_path: vec!["kinds".into()],
    }
}

#[test]
fn a_value_enum_from_another_loaf_leaves_its_display_to_the_value_route() -> Result<(), String> {
    for derives in [&["Debug"][..], &["Debug", "Display"][..]] {
        let layout = published(package(), derives);
        let mut module = BodyIrModule::declarations_only("app".into());
        module.value_enum_declarations.push(level_values(&layout));
        module.enum_declarations.push(layout);
        assert_eq!(native_formats(&module)?, None, "a value enum deriving {derives:?}");
    }
    Ok(())
}

#[test]
fn a_derived_display_enum_from_another_loaf_displays_through_its_debug() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    module
        .enum_declarations
        .push(published(package(), &["Debug", "Display"]));
    assert_eq!(native_formats(&module)?, Some(vec![true]));
    Ok(())
}

#[test]
fn a_rust_enum_displays_through_its_own_display() -> Result<(), String> {
    let mut module = BodyIrModule::declarations_only("app".into());
    module
        .enum_declarations
        .push(published(SymbolOrigin::RustCrate(vec!["kinds".into()]), &[]));
    assert_eq!(native_formats(&module)?, Some(vec![false]));
    Ok(())
}
