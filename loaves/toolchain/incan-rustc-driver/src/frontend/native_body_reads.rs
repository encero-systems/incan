//! Request-owned body observations for native compilation; checker activations never construct this collector.

use std::collections::BTreeMap;
use std::sync::Mutex;

use incan_frontend::loaf_index::LoafIndex;
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};
use internal_models_native::library_declaration_rows::LibraryDeclarationKind;
use internal_models_native::native_body_reads::NativeBodyArchive;
use internal_models_native::native_body_reads::{NativeBodyRead, NativeBodyReads};

/// One provider's authenticated directory, public binding names and request-local selected values.
#[derive(Debug)]
struct Provider {
    archive: NativeBodyArchive,
    aliases: BTreeMap<CanonicalSymbolId, (String, String)>,
}

/// Immutable declaration addresses and a bounded mutable read set, released with this compile request.
#[derive(Debug, Default)]
pub(super) struct BodyReads {
    providers: Mutex<BTreeMap<String, Provider>>,
    reads: Mutex<BTreeMap<CanonicalSymbolId, NativeBodyRead>>,
}

impl BodyReads {
    /// Observe one actual body selection, including a product-key lookup that restores without opening its body.
    pub(super) fn record(&self, loaves: &LoafIndex, canonical: &CanonicalSymbolId) -> Result<(), String> {
        let SymbolOrigin::Package { library, .. } = &canonical.origin else {
            return Ok(());
        };
        // The compiler identity already binds the native runtime's complete source closure.
        if library == "incan_native_runtime" {
            return Ok(());
        }
        let mut reads = self.reads.lock().map_err(|error| error.to_string())?;
        if reads.contains_key(canonical) {
            return Ok(());
        }
        let mut providers = self.providers.lock().map_err(|error| error.to_string())?;
        if !providers.contains_key(library) {
            let keys = loaves.package_keys(library);
            let selected = keys
                .first()
                .ok_or_else(|| format!("native body provider {library} is absent"))?;
            let entry = loaves
                .demand(selected)
                .map_err(|error| error.to_string())?
                .ok_or("native body provider is absent")?;
            for alias in &keys[1..] {
                if loaves.package_identity(alias).map_err(|why| why.to_string())? != Some(&entry.artifact.identity) {
                    return Err(format!("ambiguous native body provider {library}"));
                }
            }
            let manifest = entry
                .artifact
                .dir
                .join(format!("{}.incnlib", incan_loaf_names::artifact_stem(library)));
            let archive = NativeBodyArchive::open(
                manifest.to_str().ok_or("native body manifest path is not UTF-8")?,
                &entry.artifact.identity.digest,
            )?;
            let aliases = entry
                .artifact
                .manifest
                .contract_metadata
                .identity_graph
                .exports
                .iter()
                .filter_map(|export| {
                    let canonical = export.canonical.as_ref()?.hydrate()?;
                    let identity =
                        StableDeclarationId::from_canonical(&canonical, export.source_signature.clone(), None)?;
                    Some((canonical, (identity.render_compact(), export.public_name.clone())))
                })
                .collect();
            providers.insert(library.clone(), Provider { archive, aliases });
        }
        let provider = providers.get_mut(library).ok_or("native body provider disappeared")?;
        let fallback = StableDeclarationId::from_canonical(canonical, None, None)
            .ok_or("native body has no stable declaration identity")?
            .render_compact();
        let (identity, selector) = match provider.aliases.get(canonical) {
            Some((identity, selector)) => (identity, selector),
            None => (&fallback, &canonical.declaration_name),
        };
        let digest = provider
            .archive
            .body(LibraryDeclarationKind::Function.name(), identity, selector)?
            .ok_or_else(|| format!("native body has no producer meaning: {identity}"))?;
        reads.insert(
            canonical.clone(),
            NativeBodyRead {
                library: library.clone(),
                kind: LibraryDeclarationKind::Function.name().into(),
                identity: identity.clone(),
                selector: selector.clone(),
                digest,
            },
        );
        Ok(())
    }

    /// Snapshot the small unique read set only once, when writing the compiler's staging companion.
    pub(super) fn certificate(&self) -> Result<NativeBodyReads, String> {
        let reads = self.reads.lock().map_err(|error| error.to_string())?;
        let mut values: Vec<_> = reads.values().cloned().collect();
        values.sort();
        values.dedup();
        Ok(NativeBodyReads {
            base: String::new(),
            reads: values,
        })
    }
}
