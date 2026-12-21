//! Read compiled alias targets from the declaring Loaf's authenticated surface.

use super::{
    BTreeMap, BTreeSet, CanonicalSymbolId, DeclarationCoverage, ExecutableDeclaration, ExecutableResolutionError,
    LoafIndex, ResolvedExecutableModules, SymbolOrigin, admit_catalog_surface, catalog, demand_package,
};

/// Read the exact native symbols of checked public callable targets without following their executable closure.
/// A producer without a compiled callable fragment supplies no native facade for that declaration.
pub fn resolve_loaf_native_symbols(
    loaves: &LoafIndex,
    requested: &BTreeSet<CanonicalSymbolId>,
) -> Result<BTreeMap<CanonicalSymbolId, String>, ExecutableResolutionError> {
    if requested.is_empty() {
        return Ok(BTreeMap::new());
    }
    let catalog = catalog(loaves)?;
    let mut packages = BTreeMap::new();
    let mut opened = BTreeMap::new();
    let mut resolved = ResolvedExecutableModules::default();
    let mut symbols = BTreeMap::new();
    for identity in requested {
        let SymbolOrigin::Package { library, .. } = &identity.origin else {
            continue;
        };
        let package = demand_package(loaves, &catalog, &mut packages, library, identity, &BTreeMap::new())?;
        let surface = admit_catalog_surface(loaves, library, package, identity, &mut opened, &mut resolved)?;
        let coverage = surface
            .index
            .coverage(identity)
            .map_err(|error| package.unusable(error))?;
        let DeclarationCoverage::Covered { offset, length, .. } = coverage else {
            continue;
        };
        let declaration = surface.read_selected(package, identity, (*offset, *length), None, &mut resolved)?;
        if let ExecutableDeclaration::CompiledCallableFrame {
            native_symbol: Some(symbol),
            ..
        } = declaration
        {
            symbols.insert(identity.clone(), symbol);
        }
    }
    loaves.validate_demands()?;
    Ok(symbols)
}
