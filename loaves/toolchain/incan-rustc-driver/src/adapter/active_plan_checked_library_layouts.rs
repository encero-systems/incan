//! What a library publishes: native layouts of its generic models, and names for the static operations it exports.

use super::{check_fixture_for, eager_fixture_plan_for, issue_fixture_module, prepare_frames};
use crate::plan::{GenericLayoutType, Plan};

/// A public generic model with a dictionary and a set field publishes a layout whose fields name the standard hashed
/// collections over its own parameter, so a consumer closes the layout with its key type.
#[test]
fn checked_library_publishes_hashed_collection_fields() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "pub model Indexed[T with (Clone, Eq, Hash)]:\n",
        "    pub items: list[T]\n",
        "    pub positions: dict[T, int]\n",
        "    pub seen: set[T]\n\n",
        "pub def answer(value: int) -> int:\n    return value\n",
    );
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let check = || check_fixture_for(source, Some("probe"));
    issue_fixture_module(directory, source, check()?)?;
    let (plan, _, _) = prepare_frames(directory, "library", &[])?;
    let eager = eager_fixture_plan_for(directory, source, "library", &[], check()?)?;
    assert_eq!(plan.generic_models, eager.generic_models);
    let model = plan
        .generic_models
        .iter()
        .find(|model| model.source_name == "Indexed")
        .ok_or("the library did not publish its generic model")?;
    let field = |name: &str| {
        model
            .fields
            .iter()
            .find(|field| field.name == name)
            .map(|field| &field.ty)
            .ok_or(format!("the published layout has no {name} field"))
    };
    let parameter = GenericLayoutType::Parameter("T".into());
    assert!(matches!(
        field("positions")?,
        GenericLayoutType::Applied(path, arguments)
            if path == "std::collections::HashMap"
                && arguments.first() == Some(&parameter)
                && arguments.len() == 2
    ));
    assert_eq!(
        field("seen")?,
        &GenericLayoutType::Applied("std::collections::HashSet".into(), vec![parameter])
    );
    Ok(())
}

/// Name a static export by its static and operation, any other by its local item, so drift says what changed.
pub(super) fn exported_static_operation(plan: &Plan, path: &str) -> String {
    let local = path.trim_start_matches("crate::");
    let hex = |owner: &str| hex::decode(owner.rsplit('_').next().unwrap_or_default()).unwrap_or_default();
    let name = |owner: &str| String::from_utf8_lossy(&hex(owner)).into_owned();
    if let Some(owner) = local.strip_suffix("__read_guard") {
        return format!("{} read_guard", name(owner));
    }
    if local.starts_with("__incan_cell_body_") {
        return "scalar cell body".into();
    }
    let slot = |rest: &str| {
        let (operation, slot) = rest.rsplit_once('_')?;
        let cell = plan.statics.iter().find(|cell| slot.parse() == Ok(cell.slot))?;
        Some(format!("{} {operation}", name(&cell.initializer)))
    };
    local
        .strip_prefix("__incan_static_")
        .and_then(slot)
        .unwrap_or_else(|| local.to_owned())
}
