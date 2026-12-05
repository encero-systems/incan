//! Checked inheritance edges and their canonical layout in the native executable seed.

use super::checked_seed;
use incan_semantics_core::SemanticSourceTargetKind;

/// The forward parent's field retains its original identity and its getter occupies a dispatch slot.
#[test]
fn forward_class_keeps_the_parent_field_and_getter() -> Result<(), Box<dyn std::error::Error>> {
    let source = include_str!(
        "../../../../../../workspaces/contracts/fixtures/behavior/regressions/class_inheritance_members.incn"
    );
    let (_, facts, module) = checked_seed(source)?;
    let declaration = |name| {
        module
            .nominal_declarations
            .iter()
            .find(|declaration| declaration.name == name)
    };
    let child = declaration("Forward").ok_or("missing child")?;
    let parent = declaration("Later").ok_or("missing parent")?;
    let forward = facts
        .declarations
        .body_ir_class_inheritance
        .get("Forward")
        .ok_or("missing checked forward edge")?;
    assert_eq!(forward.inheritance.parent, parent.canonical);
    assert_eq!(child.fields, ["value", "tag"]);
    assert_eq!(child.field_identities.first(), parent.field_identities.first());

    let grandchild = declaration("Grandchild").ok_or("missing grandchild")?;
    let inheritance = grandchild.class_inheritance.as_ref().ok_or("missing grandchild edge")?;
    assert!(inheritance.methods.iter().any(|entry| {
        entry.method.kind == SemanticSourceTargetKind::Property && entry.method != entry.implementation
    }));
    assert!(
        inheritance
            .methods
            .iter()
            .all(|entry| entry.method.declaration_name != "increment")
    );
    Ok(())
}
