//! Installed dependencies of the native callable fixture.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use incan_driver::unit::UnitDescription;
use incan_frontend::loaf_index::LoafIndex;
use incan_lang::lang::callables::PACKAGE;

/// Return the fixture's Oven and the published Callable declaration selected for its release unit.
pub(super) fn inputs(source: &Path) -> Result<(PathBuf, Arc<LoafIndex>), Box<dyn std::error::Error>> {
    let oven = fixture_oven()?;
    let output = Command::new(&oven)
        .arg("describe-unit")
        .arg(source)
        .args(["--profile", "release"])
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "could not describe callable fixture: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let unit = UnitDescription::parse(&output.stdout, source).map_err(|error| error.message)?;
    let primitives = unit
        .loaves
        .iter()
        .find(|loaf| loaf.standard && loaf.name == PACKAGE)
        .ok_or("callable fixture unit has no standard Callable package")?;
    let loaves = LoafIndex::new([LoafIndex::standard(PACKAGE, &primitives.dir)?])?;
    Ok((oven, Arc::new(loaves)))
}

/// Use the same Oven for the unit description and the fixture's native build.
fn fixture_oven() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let selected_path = |variable| {
        std::env::var_os(variable)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    if let Some(engine) = selected_path("OVEN_ENGINE_BINARY") {
        return Ok(engine.with_file_name("oven"));
    }
    let home = selected_path("INCAN_HOME")
        .or_else(|| {
            ["HOME", "USERPROFILE"]
                .into_iter()
                .find_map(selected_path)
                .map(|home| home.join(".incan"))
        })
        .ok_or("no Incan home for the callable fixture")?;
    Ok(home.join("bin").join("oven"))
}
