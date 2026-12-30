//! Inspect one published checked callable through the same authenticated ranges its consumers select.

use std::collections::BTreeSet;
use std::path::Path;

use incan_frontend::executable_resolution::resolve_loaf_declarations;
use incan_frontend::library_manifest::executable_surface::ExecutableSurface;
use incan_frontend::library_manifest::fact_set::PublishedFactSet;
use incan_frontend::loaf_index::LoafIndex;

/// Report a named public callable's retained checked facts without checking source or opening unrelated bodies.
pub(crate) fn report(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, name] = arguments else {
        return Err("usage: incan-rustc-driver --library-body-report MANIFEST DECLARATION".into());
    };
    let path = Path::new(path);

    // ---- Publication: admit the manifest selected by the report's explicit path. ----
    let directory = path
        .parent()
        .ok_or("library body report has no publication directory; name its manifest")?;
    let (_, marker) = PublishedFactSet::from_publication(path)?;
    let loaves = LoafIndex::deferred([(marker.name.clone(), marker.name.clone(), directory.to_owned(), false)])?;
    let manifest = loaves
        .execution_manifest(&marker.name)?
        .ok_or("library body report lost its admitted manifest; rebuild the Loaf")?;
    let mut identities = ExecutableSurface::of(&manifest)
        .public_identities
        .into_iter()
        .filter(|identity| identity.declaration_name == *name);
    let identity = identities.next().ok_or_else(|| {
        format!(
            "library {} has no public callable named {name}; select a published declaration",
            marker.name
        )
    })?;
    if identities.next().is_some() {
        return Err(format!(
            "library {} has ambiguous declaration {name}; select one checked identity",
            marker.name
        )
        .into());
    }

    // ---- Selection: use the consumer resolver and require its separately authenticated checked implementation. ----
    let mut resolved = resolve_loaf_declarations(&loaves, &BTreeSet::from([identity.clone()]), &BTreeSet::new())?;
    let lease = resolved
        .checked_callables
        .take(&identity)
        .ok_or("selected library declaration has no checked implementation; rebuild the Loaf with this toolchain")?;
    let body = resolved
        .modules
        .iter()
        .flat_map(|module| &module.bodies)
        .find(|body| body.canonical.as_ref() == Some(&identity))
        .ok_or("selected library implementation has no matching checked body; rebuild the Loaf")?;

    // ---- Report: expose checked facts and existing read costs without writing another compiler record. ----
    println!(
        "checked-body\t{}\t{}\t{}\t{}\t{}\t{}",
        body.name,
        body.type_parameters.len(),
        body.params.len(),
        hex::encode(lease.identity().1),
        resolved.decoded_declarations,
        resolved.payload_bytes_read,
    );
    Ok(())
}
