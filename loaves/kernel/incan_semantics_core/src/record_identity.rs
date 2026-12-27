//! Compiler-owned stored-record member identities shared by checking and persisted Body IR validation.

use incan_lang::lang::conventions::RECORD_MEMBER_IDENTITY_BYTES;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::body_ir::LifecycleMetadata;

/// Fixed-width identity derived from a stored field or enum variant's earliest name.
pub type RecordMemberIdentity = [u8; RECORD_MEMBER_IDENTITY_BYTES];

const _: () = assert!(RECORD_MEMBER_IDENTITY_BYTES <= 32);

/// Why an authored model or enum has no persistent owning namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordIdentityAbsence {
    /// The source was selected as a standalone script, with no manifest.
    Script,
    /// The manifest's name lacks a package scope.
    UnscopedPackage,
    /// The manifest names no registry and the installation has no default registry ID.
    MissingRegistryId,
}

impl RecordIdentityAbsence {
    /// Explain the cause without consulting source files or a registry.
    pub fn detail(self) -> &'static str {
        match self {
            Self::Script => "a standalone script has no package manifest",
            Self::UnscopedPackage => "loaf.toml [project].name must be scoped, such as name = \"example/catalog\"",
            Self::MissingRegistryId => "the manifest does not declare registry-id and the toolchain has no default",
        }
    }
}

/// The owning package's declared persistent-record namespace, independent of compiler symbol ownership.
///
/// Absence means no persistent nominal identity can be derived. This is a declared fact, not authentication or a
/// registry response; consumers retain the producer's pair without substituting their dependency aliases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordPackageIdentity {
    /// SHA-256 identity of the declared registry root key, including its `sha256:` prefix.
    pub registry_id: String,
    /// The producer's scoped manifest name, never the consumer's import binding.
    pub scoped_name: String,
}

impl RecordPackageIdentity {
    /// Derive the declaration's six-byte identity from its earliest checked owning namespace and qualified name.
    /// Type arguments are excluded, so all instantiations of the same declaration share this identity.
    pub fn declaration_identity(
        &self,
        module_path: &[String],
        declaration_name: &str,
        rename: Option<&CheckedRename>,
    ) -> RecordMemberIdentity {
        let name = CheckedRename::earliest_name(rename, declaration_name);
        let path = qualify_rename_name(module_path, name);
        let registry = rename
            .and_then(|rename| rename.registry.as_deref())
            .unwrap_or(&self.registry_id);
        let package = rename
            .and_then(|rename| rename.package.as_deref())
            .unwrap_or(&self.scoped_name);
        let mut hasher = Sha256::new();
        for component in [registry, package, &path] {
            hasher.update(component.as_bytes());
            hasher.update(b"\x00");
        }
        let digest = hasher.finalize();
        std::array::from_fn(|index| digest[index])
    }
}

/// Checked continuity of a stored declaration or variant, independent of source spans and executable bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckedRename {
    /// Earlier source names in authored order, earliest first.
    pub names: Vec<String>,
    /// Explicit earlier package; absence selects the declaration's own package.
    pub package: Option<String>,
    /// Explicit earlier registry ID; absence selects the declaration's own registry.
    pub registry: Option<String>,
    /// Inert lifecycle labels attached to the rename.
    pub lifecycle: Option<LifecycleMetadata>,
}

impl CheckedRename {
    /// Validate the shape and spelling of a transported fact. Conflicts with live source names are checked in
    /// the producer's package, where the complete declaration history of the revision is available.
    pub fn validate(&self, declaration: bool) -> Result<(), &'static str> {
        self.validate_spelling(declaration)?;
        let mut names = std::collections::BTreeSet::new();
        if !self.names.iter().all(|name| names.insert(name)) {
            return Err("an earlier name is claimed twice");
        }
        Ok(())
    }

    /// Validate one descriptor before the checker associates its claims with declaration locations.
    pub fn validate_spelling(&self, declaration: bool) -> Result<(), &'static str> {
        if self.names.is_empty()
            || !self.names.iter().all(|name| {
                if declaration {
                    name.split('.').all(is_rename_identifier)
                } else {
                    is_rename_identifier(name)
                }
            })
        {
            return Err("rename history requires earlier identifiers");
        }
        if !declaration && (self.package.is_some() || self.registry.is_some()) {
            return Err("only a declaration can name an earlier package or registry");
        }
        if let Some(package) = &self.package {
            validate_record_scoped_name(package)?;
        }
        if let Some(registry) = &self.registry {
            validate_record_registry_id(registry)?;
        }
        Ok(())
    }

    /// Select the first name declared in the history, or the current name when no history was authored.
    pub fn earliest_name<'a>(rename: Option<&'a Self>, current_name: &'a str) -> &'a str {
        rename
            .and_then(|rename| rename.names.first())
            .map_or(current_name, String::as_str)
    }
}

/// Whether one segment is admissible as a source identifier in a rename descriptor.
pub fn is_rename_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Qualify a bare earlier name with the declaring module; explicit paths already carry their module.
pub fn qualify_rename_name(module_path: &[String], name: &str) -> String {
    if name.contains('.') || module_path.is_empty() {
        return name.to_owned();
    }
    format!("{}.{name}", module_path.join("."))
}

impl RecordPackageIdentity {
    /// Check the persisted namespace before a unit or library may derive stored declaration identities from it.
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_record_registry_id(&self.registry_id)?;
        validate_record_scoped_name(&self.scoped_name)
    }
}

/// Refuse an unscoped or noncanonical persistent package name.
pub fn validate_record_scoped_name(scoped_name: &str) -> Result<(), &'static str> {
    let Some((scope, name)) = scoped_name.split_once('/') else {
        return Err("record package identity requires a scoped package name");
    };
    for (part, underscores) in [(scope, false), (name, scope == "crates-io")] {
        if part.is_empty()
            || part.len() > 64
            || !part.as_bytes()[0].is_ascii_alphanumeric()
            || !part.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || (underscores && byte == b'_')
            })
        {
            return Err("record package identity requires a canonical scoped package name");
        }
    }
    Ok(())
}

/// Refuse noncanonical registry spellings without performing registry access or inventing a default root key.
pub fn validate_record_registry_id(identity: &str) -> Result<(), &'static str> {
    let Some(hex) = identity.strip_prefix("sha256:") else {
        return Err("registry-id must be sha256: followed by 64 lowercase hexadecimal digits");
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("registry-id must be sha256: followed by 64 lowercase hexadecimal digits");
    }
    Ok(())
}

/// Compute the RFC 165 member identity from the UTF-8 bytes of its earliest name.
pub fn record_member_identity(earliest_name: &str) -> RecordMemberIdentity {
    let digest = Sha256::digest(earliest_name.as_bytes());
    let mut identity = [0; RECORD_MEMBER_IDENTITY_BYTES];
    identity.copy_from_slice(&digest[..RECORD_MEMBER_IDENTITY_BYTES]);
    identity
}

#[cfg(test)]
mod tests {
    use super::{CheckedRename, RecordPackageIdentity, record_member_identity, validate_record_registry_id};

    /// Keep member hashes fixed while admitting only canonical persistent package namespaces.
    #[test]
    fn record_member_identities_use_the_registered_sha256_width() {
        let registry = "sha256:3d7781b11f6b80f950bab17238cffa7c1f77b5e1f0e0dbbaa656149d9ffbffb0";
        assert!(validate_record_registry_id(registry).is_ok());
        for invalid in [
            "sha256:00".to_owned(),
            registry.to_uppercase(),
            format!("{registry}0"),
            registry[7..].to_owned(),
        ] {
            assert!(validate_record_registry_id(&invalid).is_err());
        }
        for scoped_name in ["example/catalog", "crates-io/rust_library"] {
            assert!(
                RecordPackageIdentity {
                    registry_id: registry.to_owned(),
                    scoped_name: scoped_name.to_owned()
                }
                .validate()
                .is_ok()
            );
        }
        for scoped_name in [
            "catalog",
            "example/",
            "/catalog",
            "example/catalog/more",
            "Example/catalog",
            "example/cat\0alog",
        ] {
            assert!(
                RecordPackageIdentity {
                    registry_id: registry.to_owned(),
                    scoped_name: scoped_name.to_owned()
                }
                .validate()
                .is_err()
            );
        }
        assert_eq!(hex::encode(record_member_identity("email")), "82244417f956");
        assert_eq!(hex::encode(record_member_identity("customer")), "b6c45863875e");
        assert_eq!(
            record_member_identity("fieldbbea15ef9eff"),
            record_member_identity("field3d4624c2d3a2")
        );
    }

    /// A renamed variant selects the same stored identity as the original variant.
    #[test]
    fn renamed_variant_has_its_earliest_stored_identity() -> Result<(), &'static str> {
        let (canonical, declaration) =
            crate::body_ir::native_enum_variant("native::Status", "Enabled").ok_or("missing fixture identity")?;
        let mut variant = crate::body_ir::EnumVariantDeclaration {
            direct_declaration_id: declaration,
            canonical,
            name: "Enabled".into(),
            renamed_from: None,
            fields: Vec::new(),
        };
        let original = variant.record_identity();
        variant.name = "Active".into();
        assert_ne!(variant.record_identity(), original);
        variant.renamed_from = Some(CheckedRename {
            names: vec!["Enabled".into(), "Visible".into()],
            package: None,
            registry: None,
            lifecycle: None,
        });
        assert_eq!(variant.record_identity(), original);
        Ok(())
    }
}
