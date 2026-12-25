//! Seed an executable of the host-authority package, compiled from its own sources, with the modules that declare the
//! host capabilities.

use std::path::PathBuf;

use incan_frontend::module::{canonicalize_source_module_segments, resolve_standard_source_module};
use incan_lang::lang::stdlib::{HOST_AUTHORITY_PACKAGE, STDLIB_NAMESPACES, STDLIB_RUNTIME};

use crate::session::CompilationSession;
use crate::unit::UnitKind;

/// The submodule of the runtime namespace that holds the host capability declarations, and the prefix of its own
/// submodules.
const HOST_MODULE: &str = "host";

/// The collection seeds of the host capability declaration modules, when `session` compiles an executable of the
/// host-authority package from that package's own sources; no seeds otherwise.
///
/// Every other executable reaches the host declarations through the installed package's Loaf, whose manifest lists
/// them all, so its authority catalog names every host capability. An executable of the package itself (its tests)
/// compiles the package's modules from source and would otherwise check only the ones its imports reach: its catalog
/// would lack the declarations of the sources it was compiled from. Seeding them checks exactly those sources, so an
/// edited or added declaration in the checkout is the one in force. Each lookup's absent paths go to `probes`.
pub(super) fn host_declaration_seeds(
    session: &CompilationSession,
    probes: &mut Vec<PathBuf>,
) -> std::io::Result<Vec<(String, String, Vec<String>)>> {
    let unit = session.unit();
    let own_host_package = session
        .own_standard_package()
        .is_some_and(|policy| policy.package_name == HOST_AUTHORITY_PACKAGE);
    if unit.kind == UnitKind::Library || !own_host_package {
        return Ok(Vec::new());
    }
    let Some(runtime) = STDLIB_NAMESPACES
        .iter()
        .find(|namespace| namespace.name == STDLIB_RUNTIME)
    else {
        return Ok(Vec::new());
    };
    let host_modules = runtime.submodules.iter().filter(|submodule| {
        **submodule == HOST_MODULE
            || submodule
                .strip_prefix(HOST_MODULE)
                .is_some_and(|rest| rest.starts_with('.'))
    });
    let mut seeds = Vec::new();
    for submodule in host_modules {
        let mut segments = vec![STDLIB_RUNTIME.to_owned()];
        segments.extend(submodule.split('.').map(str::to_owned));
        let Some(found) = resolve_standard_source_module(&session.source_root, &segments, probes) else {
            continue;
        };
        let module = found?;
        let path_segments = canonicalize_source_module_segments(&module.path_segments);
        seeds.push((
            module.file_path.to_string_lossy().into_owned(),
            path_segments.join("_"),
            path_segments,
        ));
    }
    Ok(seeds)
}
