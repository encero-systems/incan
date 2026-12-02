//! Exact roster and global parser/checker contribution facts of an installed standard package scope (#2946).
use super::{LibraryManifest, LibraryManifestError};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// These global registrations affect units even when their source never imports the owning package.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct Contributions {
    pub vocabulary: bool,
    pub provider_operations: bool,
}

/// Values carried by the generation-matched Incan Crumb codec in internal_models.
#[derive(Debug, Default)]
pub struct Contributors {
    pub profile: String,
    pub scope: String,
    pub vocabulary: Vec<String>,
    pub operations: Vec<String>,
}

pub type Encoder = fn(Contributors) -> Result<Vec<u8>, String>;
pub type Decoder = fn(&[u8]) -> Result<Contributors, String>;
static CODEC: OnceLock<(Encoder, Decoder)> = OnceLock::new();
/// Installs the driver's Crumb encoder and decoder for contributor records. Only the first call takes effect.
pub fn install_codec(encode: Encoder, decode: Decoder) {
    let _ = CODEC.set((encode, decode));
}

/// Why installed packages' contribution facts cannot be cataloged or encoded.
#[derive(Debug, thiserror::Error)]
pub enum CapabilityCatalogError {
    /// A package's compiler metadata record does not decode.
    #[error("cannot decode the capability metadata of {package}: {source}")]
    Record {
        /// The package the record was read for.
        package: String,
        /// Why the record does not decode.
        source: LibraryManifestError,
    },
    /// A package's compiler metadata record names another package.
    #[error("global compiler facts name {published} instead of {expected}")]
    WrongPackage {
        /// The package the record names.
        published: String,
        /// The package it was read for.
        expected: String,
    },
    /// The package is already in the catalog.
    #[error("duplicated installed package {0}")]
    DuplicatePackage(String),
    /// No driver installed the contributor record codec.
    #[error("compiler contributors Crumb codec not installed")]
    CodecNotInstalled,
    /// The installed codec refused the contributor record.
    #[error("{0}")]
    Codec(String),
}

#[derive(Default)]
pub struct CapabilityCatalog(BTreeMap<String, Contributions>);

impl CapabilityCatalog {
    /// Records one installed package's published contribution facts, decoded from its compiler record. Refuses a record
    /// that names another package, or a package already in the catalog.
    pub fn insert(&mut self, name: &str, bytes: &[u8]) -> Result<(), CapabilityCatalogError> {
        #[derive(Deserialize)]
        struct Metadata {
            name: String,
            vocabulary: bool,
            provider_operations: bool,
        }
        let published: Metadata =
            LibraryManifest::decode_compiler_record_value(bytes).map_err(|source| CapabilityCatalogError::Record {
                package: name.to_owned(),
                source,
            })?;
        if published.name != name {
            return Err(CapabilityCatalogError::WrongPackage {
                published: published.name,
                expected: name.to_owned(),
            });
        }
        let facts = Contributions {
            vocabulary: published.vocabulary,
            provider_operations: published.provider_operations,
        };
        if self.0.insert(name.to_owned(), facts).is_some() {
            return Err(CapabilityCatalogError::DuplicatePackage(name.to_owned()));
        }
        Ok(())
    }

    /// Splits the catalog into the storage key and contributor record for `profile`: the roster's scope digest, and the
    /// packages that contribute vocabulary or provider operations, in name order.
    pub(crate) fn contributors(self, profile: &str) -> (String, Contributors) {
        let names = self.0.keys().cloned().collect();
        let mut facts = Contributors {
            profile: profile.into(),
            scope: scope(&names),
            ..Default::default()
        };
        for (name, row) in self.0 {
            if row.vocabulary {
                facts.vocabulary.push(name.clone());
            }
            if row.provider_operations {
                facts.operations.push(name.clone());
            }
        }
        (key(profile, &names), facts)
    }

    /// Encodes the catalog's contributor record for `profile` with the installed codec, returning it with its storage
    /// key. Fails when no codec is installed.
    pub fn encode(self, profile: &str) -> Result<(String, Vec<u8>), CapabilityCatalogError> {
        let (key, facts) = self.contributors(profile);
        let (encode, _) = CODEC.get().ok_or(CapabilityCatalogError::CodecNotInstalled)?;
        Ok((key, encode(facts).map_err(CapabilityCatalogError::Codec)?))
    }
}

/// Decodes a contributor record with the installed codec and selects the facts of the `names` roster from it.
pub(crate) fn decode(
    bytes: &[u8],
    profile: &str,
    names: &BTreeSet<String>,
) -> Result<BTreeMap<String, Contributions>, String> {
    let (_, decode) = CODEC.get().ok_or("compiler contributors Crumb codec not installed")?;
    let value = decode(bytes)?;
    select(value, profile, names)
}

/// Admits the facts of exactly the `names` roster. Refuses a record made for another profile or roster, or one that
/// names a contributor outside it; a package the record leaves out contributes nothing.
pub(crate) fn select(
    value: Contributors,
    profile: &str,
    names: &BTreeSet<String>,
) -> Result<BTreeMap<String, Contributions>, String> {
    if value.profile != profile || value.scope != scope(names) {
        return Err("compiler contributor record differs from requested package roster".into());
    }
    let mut admitted: BTreeMap<_, _> = names.iter().map(|n| (n.clone(), Contributions::default())).collect();
    for (vocabulary, members) in [(true, value.vocabulary), (false, value.operations)] {
        for name in members {
            let facts = admitted
                .get_mut(&name)
                .ok_or("compiler contributor outside selected package roster")?;
            if vocabulary {
                facts.vocabulary = true;
            } else {
                facts.provider_operations = true;
            }
        }
    }
    Ok(admitted)
}

/// Digests the sorted package roster, one name per line, as lowercase SHA-256 hex.
fn scope(names: &BTreeSet<String>) -> String {
    let text = names.iter().map(String::as_str).collect::<Vec<_>>().join("\n");
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
/// Returns the key prefix every capability record of `profile` is stored under.
pub fn prefix(profile: &str) -> String {
    format!("loaf/{profile}/@compiler/capabilities/")
}
/// Returns the storage key of the capability record for `profile` and the `names` roster.
pub fn key(profile: &str, names: &BTreeSet<String>) -> String {
    format!("{}00000000/{}", prefix(profile), scope(names))
}
