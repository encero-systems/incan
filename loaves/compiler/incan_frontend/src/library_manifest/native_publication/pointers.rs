//! Pointers into other sets: a re-export's row names its definition, and the reader follows it into the set that
//! holds that definition, by the defining library's admitted set and with its crate id checked.

use super::*;

/// How a set answers another set's pointer into it.
pub(super) enum Follow<'a> {
    /// By the row of the pointer's definition key.
    Key,
    /// By the path the pointer was recorded with.
    Path(&'a str),
    /// Not at all: the set holds neither.
    Dangling,
}

/// The re-export a path was reached through: its row, the library that exports it, and, for the path's own row, its
/// visibility. A member of a re-exported type is reached through the type's row and keeps its own visibility.
pub(super) struct Reexport<'a> {
    pub(super) alias: &'a LibraryDeclarationKey,
    pub(super) library: &'a str,
    pub(super) exported: Option<bool>,
}

impl NativeLibraryReader {
    /// The set that holds `library`'s definitions: this one, when it holds them itself or embeds them, or the set
    /// the unit admitted for that library, when that set describes the build this set was compiled against. `None`
    /// when the unit admitted no set for it.
    pub(super) fn owner<'a>(
        &'a self,
        library: &str,
        sets: &'a dyn RustFactSets,
    ) -> Result<Option<&'a NativeLibraryReader>, LibraryManifestError> {
        let physical = if self.paths.embedded_owners.iter().any(|owner| owner == library) {
            self.paths.embedded_home.as_deref().unwrap_or(&self.name)
        } else {
            library
        };
        if physical == self.name {
            return Ok(Some(self));
        }
        self.admitted(physical, sets)
    }

    /// The set that holds the definition `key`: this one when it holds the row, as a set holds the rows of other
    /// crates its own definitions need, else the set that holds its library's definitions.
    pub(super) fn owner_of<'a>(
        &'a self,
        key: &LibraryDeclarationKey,
        sets: &'a dyn RustFactSets,
    ) -> Result<Option<&'a NativeLibraryReader>, LibraryManifestError> {
        let library = defining_library(key)?;
        if !self.linked.contains_key(library) {
            return self.owner(library, sets);
        }
        if self.holds(key)? {
            Ok(Some(self))
        } else {
            self.admitted(library, sets)
        }
    }

    /// How this set answers a pointer of `pointing` to the definition `key`: by the key's row, by the path the pointer
    /// was recorded with when the set describes that path instead (as an extraction of named paths does), or not at
    /// all. A pointer it cannot answer leaves the library's other names readable.
    pub(super) fn follow<'b>(
        &self,
        pointing: &NativeLibraryReader,
        key: &LibraryDeclarationKey,
        binding: Option<&'b NativeAliasBinding>,
    ) -> Result<Follow<'b>, LibraryManifestError> {
        if std::ptr::eq(self, pointing) || self.holds(key)? {
            return Ok(Follow::Key);
        }
        Ok(binding
            .and_then(|binding| binding.definition_path.as_deref())
            .filter(|path| self.contains(path))
            .map_or(Follow::Dangling, Follow::Path))
    }

    /// Read `there` in this set under the path `path` that re-exports it. The re-export's row, when it is one, still
    /// names the exporting library and the visibility, as the row of a pointer followed by its key does.
    pub(super) fn get_reexported(
        &self,
        path: &str,
        there: &str,
        through: Reexport<'_>,
        project: Option<&dyn Fn(&str) -> Option<String>>,
        view: RustSignatureView<'_>,
        sets: &dyn RustFactSets,
    ) -> Result<Option<NativeLookup>, LibraryManifestError> {
        Ok(self.get(there, project, view, sets)?.map(|mut found| {
            found.item.canonical_path = path.to_owned();
            // The consumer's spelling of the definition, as the key route projects it.
            found.item.definition_path = Some(
                project
                    .and_then(|project| project(there))
                    .unwrap_or_else(|| there.to_owned()),
            );
            if let Some(declaration) = found.declaration.as_mut() {
                declaration.exporting_library = Some(through.library.to_owned());
                if through.exported.is_some() {
                    declaration.alias = Some(through.alias.clone());
                }
            }
            if let Some(exported) = through.exported {
                found.item.visibility = if exported {
                    RustVisibility::Public
                } else {
                    RustVisibility::Restricted
                };
            }
            found
        }))
    }

    /// A member of a re-exported type, read in the set that holds the type: the set points to the type once, and the
    /// type's members are that set's, under the type's path there.
    pub(super) fn get_member(
        &self,
        path: &str,
        project: Option<&dyn Fn(&str) -> Option<String>>,
        view: RustSignatureView<'_>,
        sets: &dyn RustFactSets,
    ) -> Result<Option<NativeLookup>, LibraryManifestError> {
        let Some((owner_path, member)) = path.rsplit_once("::") else {
            return Ok(None);
        };
        let Some(alias) = self
            .paths
            .declarations
            .get(owner_path)
            .filter(|key| key.kind == LibraryDeclarationKind::Alias)
        else {
            return Ok(None);
        };
        let binding = self.read_alias(alias)?;
        let Some(type_path) =
            internal_models_native::library_native_binding::decode(binding.signature).map_err(invalid)?
        else {
            return Ok(None);
        };
        let target = alias_target(binding.references)?;
        let Some(owner) = self.owner_of(&target, sets)? else {
            return Ok(None);
        };
        if std::ptr::eq(owner, self) {
            return Ok(None);
        }
        // The pointer names the type as the re-exporter sees it; a crate that re-exports another's module (std's
        // `task` is core's) holds the member under its own root, so that spelling is read where the first is absent.
        let library = defining_library(&target)?;
        let there = [format!("{type_path}::{member}")]
            .into_iter()
            .chain(
                type_path
                    .split_once("::")
                    .filter(|(root, _)| *root != library)
                    .map(|(_, rest)| format!("{library}::{rest}::{member}")),
            )
            .find(|there| owner.contains(there));
        match there {
            Some(there) => {
                let through = Reexport {
                    alias,
                    library: &binding.library,
                    exported: None,
                };
                owner.get_reexported(path, &there, through, project, view, sets)
            }
            None => Ok(None),
        }
    }

    /// Whether this set holds the row of the definition `key`.
    pub(super) fn holds(&self, key: &LibraryDeclarationKey) -> Result<bool, LibraryManifestError> {
        let address = record_address(
            declaration_family(key.kind)?,
            REACHABLE_DECLARATION_ORDINAL,
            &key.identity,
        );
        Ok(self
            .records()?
            .selected_slot(&address, None)
            .map_err(|error| invalid(error.to_string()))?
            .is_some())
    }

    /// The set the unit admitted for `physical`, when it describes the build this set was compiled against. A set that
    /// names no build of `physical`, as an extraction of named paths does, or an admitted set that holds no crate id
    /// for it, is read without that check: such a set was written for the unit that reads it, against the crates it
    /// links.
    pub(super) fn admitted<'a>(
        &'a self,
        physical: &str,
        sets: &'a dyn RustFactSets,
    ) -> Result<Option<&'a NativeLibraryReader>, LibraryManifestError> {
        let Some(target) = sets.set_of(physical).map(crate::rust_abi_cache::RustAbiCache::reader) else {
            return Ok(None);
        };
        if let Some(expected) = self.linked.get(physical)
            && let Some(found) = target.crate_id(physical)
            && found != expected
        {
            return Err(invalid(format!(
                "the Rust facts of `{name}` were compiled against `{physical}` with stable crate id {expected}, but the \
                 admitted Rust facts of `{physical}` describe crate id {found}; rebuild `{name}` against the `{physical}` \
                 this unit links, so that both describe one build of `{physical}`",
                name = self.name
            )));
        }
        Ok(Some(target))
    }

    /// Read one definition this set holds, and verify that the selected row names its exact key and owner.
    pub(super) fn read_held(
        &self,
        library: &str,
        key: &LibraryDeclarationKey,
    ) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let address = record_address(
            declaration_family(key.kind)?,
            REACHABLE_DECLARATION_ORDINAL,
            &key.identity,
        );
        let value = self.read_native_value(&mut *self.records()?, &address)?;
        let row = decode_library_declaration(key, &value).map_err(invalid)?;
        if row.library != library || row.language != "rust" {
            return Err(invalid(format!(
                "native record `{}` has another defining library or language",
                key.identity
            )));
        }
        Ok(row)
    }

    /// Read one definition in the set that holds it. Its owner's set must be admitted: a signature is never restored
    /// in part.
    pub(super) fn read_definition(
        &self,
        key: &LibraryDeclarationKey,
        sets: &dyn RustFactSets,
    ) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let library = defining_library(key)?;
        self.owner_of(key, sets)?
            .ok_or_else(|| unadmitted(library))?
            .read_held(library, key)
    }
}
