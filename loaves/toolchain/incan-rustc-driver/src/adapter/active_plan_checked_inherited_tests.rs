//! A class that extends a dependency's class lowers the inherited method from the retained receiver template.

use super::{CheckedUnitSpool, check_fixture_for};
use incan_lowering::{PreparedOrdinaryFrames, RecordedLayouts, SourceInputs};
use std::sync::Arc;

const SOURCE: &str = "class Parent:\n    pub value: int\n\n    pub def read(self) -> int:\n        return self.hook() + 10\n\n    pub def hook(self) -> int:\n        return self.value\n\nclass Child extends Parent:\n    pub tag: int\n\n    pub def hook(self) -> int:\n        return self.value + self.tag\n";

/// Retain `Parent.read` the way a dependency's receiver template arrives: beside the unit's bodies, never spooled.
#[test]
fn inherited_dependency_templates_have_a_checked_input() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let mut module = check_fixture_for(SOURCE, Some("proof"))?;
    let template = module
        .bodies
        .iter()
        .position(|body| body.name == "read")
        .ok_or("fixture has no inherited template")?;
    let template = module.bodies.remove(template);
    module.inherited_receiver_bodies.push(Arc::new(template));
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("inheritance fixture had no checked spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let file = directory.join("lease.incn");
    let inputs = SourceInputs {
        sources: vec![SOURCE.into()],
        files: vec![file.to_str().ok_or("invalid inheritance fixture path")?.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let (prepared, _) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    let owners = prepared.owners().map(str::to_owned).collect::<Vec<_>>();
    let adopter = owners
        .iter()
        .position(|owner| owner.contains("_adopter") && owner.contains("_method_4_114_101_97_100"))
        .ok_or_else(|| format!("no inherited read frame among {owners:?}"))?;
    assert!(prepared.body_inputs()?[adopter].is_some(), "{}", owners[adopter]);
    Ok(())
}
