//! An open frame keeps the bounds of the runtime entries its lowering selected.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{ListLeaf, OpenBound, OpenParameter, PlanType, source_span};

use super::{CLONE_BOUND, OpenLayouts, retain_runtime_predicates};
use crate::enumeration::Enumeration;

/// Open binders `T` and `V`, without bounds.
fn binders() -> Vec<OpenParameter> {
    ["T", "V"]
        .into_iter()
        .map(|name| OpenParameter {
            name: name.into(),
            bounds: Vec::new(),
        })
        .collect()
}

/// Whether the binder carries the plain `Clone` bound.
fn cloned(parameter: &OpenParameter) -> bool {
    parameter.bounds.contains(&OpenBound::plain(CLONE_BOUND))
}

/// Enumerating a list, a set or a dictionary copies each item or key out of the borrowed source, so the open frame
/// requires `Clone` of that type parameter; a dictionary's values are never copied and keep no bound.
#[test]
fn an_enumerated_open_item_requires_clone() -> Result<(), String> {
    let span = source_span("runtime_predicates.incn", 1, 1);
    let layouts = OpenLayouts {
        paths: Arc::new(BTreeMap::new()),
        positions: Arc::new(BTreeMap::new()),
        clone_binders: BTreeMap::new(),
    };
    let item = ListLeaf::Parameter(0, "T".into());
    let value = ListLeaf::Parameter(1, "V".into());
    let sources = [
        Enumeration::List(item.clone(), 1),
        Enumeration::Hashed(PlanType::Set(item.clone())),
        Enumeration::Hashed(PlanType::Dict(item, value)),
    ];
    for source in sources {
        let declaration = source.declare(&span)?;
        let mut parameters = binders();
        retain_runtime_predicates(&mut parameters, &layouts, &declaration);
        assert!(
            cloned(&parameters[0]),
            "{} keeps no Clone of its item",
            declaration.path
        );
        assert!(
            !cloned(&parameters[1]),
            "{} bounds the dictionary value",
            declaration.path
        );
    }
    Ok(())
}
