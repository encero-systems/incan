//! A reference to a declaration travels as its canonical identity and the declaration's source-local id beside it. A
//! package declaration's canonical identity is named by its path in place of its span, so its id is too: the id keeps
//! its kind and only the module it is declared in, and a read rebuilds it from the span the path resolved to. A
//! library edit that moves or grows the declaration then leaves the stored reference as it was, and the read agrees
//! with the declaration the library collects now. No id beside a path-named identity is stored by its span: an id that
//! keeps its span is stored whole only beside an identity that keeps its span too. Either id is stored in the one shape
//! the executable schema gives every compiler node id, its kind and its path.

use incan_semantics_core::body_ir::{
    ConstructorTarget, FieldlessEnumVariantTarget, NominalPatternTarget, ValueEnumVariantTarget,
};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};

use super::super::{Cell, Project, package_rows, read_fields};

/// What a declaration id's path ends with in place of its span when the declaration is named by its package path.
const BY_PACKAGE_PATH: &str = "#decl";

/// Project `id`, which addresses the declaration `canonical` names. When `canonical` is written by its path, the id's
/// path keeps only its module: the declaration it addresses is the one the path names, wherever the library has it
/// now.
fn project_declaration_id(id: &CompilerNodeId, canonical: &CanonicalSymbolId) -> Cell {
    let by_path = package_rows::stored_row(&package_rows::stored_span(canonical)).is_some();
    if by_path && let Some((module, _)) = id.path().rsplit_once("#decl.") {
        return CompilerNodeId::new(id.kind(), format!("{module}{BY_PACKAGE_PATH}")).project();
    }
    id.project()
}

/// Restore an id projected beside `canonical`, which is restored already: an id whose path keeps only its module
/// addresses the declaration at the span `canonical` has now, and must be of the kind such an id has; any other id is
/// as it was stored.
fn restore_declaration_id(value: Cell, canonical: &CanonicalSymbolId) -> Result<CompilerNodeId, String> {
    let stored = CompilerNodeId::restore(value)?;
    let Some(module) = stored.path().strip_suffix(BY_PACKAGE_PATH) else {
        return Ok(stored);
    };
    let current = CompilerNodeId::declaration_at(module, canonical.declaration_span);
    if current.kind() != stored.kind() {
        return Err("a declaration id named by its package path is not a declaration's".into());
    }
    Ok(current)
}

impl Project for ConstructorTarget {
    /// Project the constructor; the declaration id goes by the canonical identity's path when that does.
    fn project(&self) -> Cell {
        let Self {
            name,
            canonical,
            direct_declaration_id,
            canonical_field_layout,
            binding,
        } = self;
        let direct = match (direct_declaration_id, canonical) {
            (Some(id), Some(canonical)) => Cell::Some(Box::new(project_declaration_id(id, canonical))),
            (id, _) => id.project(),
        };
        Cell::Record(vec![
            (0x82a3537ff0db, name.project()),
            (0x0deeb8fa1dbb, canonical.project()),
            (0xa6b05d0bcaad, direct),
            (0xe8d470c4444a, canonical_field_layout.project()),
            (0x80f70afeef3c, binding.project()),
        ])
    }

    /// Restore the constructor, its declaration id at the canonical identity's current span.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("expected namespace model ConstructorTarget".into());
        };
        let [name, canonical, direct, layout, binding] = read_fields(
            fields,
            [
                0x82a3537ff0db,
                0x0deeb8fa1dbb,
                0xa6b05d0bcaad,
                0xe8d470c4444a,
                0x80f70afeef3c,
            ],
        )?;
        let canonical = Option::<CanonicalSymbolId>::restore(canonical)?;
        let direct_declaration_id = match (direct, &canonical) {
            (Cell::Some(id), Some(canonical)) => Some(restore_declaration_id(*id, canonical)?),
            (direct, _) => Project::restore(direct)?,
        };
        Ok(Self {
            name: Project::restore(name)?,
            canonical,
            direct_declaration_id,
            canonical_field_layout: Project::restore(layout)?,
            binding: Project::restore(binding)?,
        })
    }
}

impl Project for NominalPatternTarget {
    /// Project the pattern's model; its declaration id goes by the canonical identity's path when that does.
    fn project(&self) -> Cell {
        Cell::Record(vec![
            (
                0xa6b05d0bcaad,
                project_declaration_id(&self.direct_declaration_id, &self.canonical),
            ),
            (0x0deeb8fa1dbb, self.canonical.project()),
            (0x82a3537ff0db, self.name.project()),
        ])
    }

    /// Restore the pattern's model, its declaration id at the canonical identity's current span.
    fn restore(value: Cell) -> Result<Self, String> {
        let Cell::Record(fields) = value else {
            return Err("expected namespace model NominalPatternTarget".into());
        };
        let [direct, canonical, name] = read_fields(fields, [0xa6b05d0bcaad, 0x0deeb8fa1dbb, 0x82a3537ff0db])?;
        let canonical = CanonicalSymbolId::restore(canonical)?;
        Ok(Self {
            direct_declaration_id: restore_declaration_id(direct, &canonical)?,
            canonical,
            name: Project::restore(name)?,
        })
    }
}

/// The member identities of an enum member reference: owner id and identity, member id and identity, and spellings.
const VARIANT_FIELDS: [u64; 6] = [
    0xd44af7ffba27,
    0xf0003214c967,
    0xe0e343d940a0,
    0x147e39df0083,
    0xda34c190c141,
    0xee46be2f00b8,
];

/// Implement [`Project`] for an enum member reference, whose owner and member ids each go by their identity's path.
macro_rules! variant_target {
    ($ty:ident) => {
        impl Project for $ty {
            /// Project the member reference; each declaration id goes by its identity's path when that does.
            fn project(&self) -> Cell {
                let [owner_id, owner, member_id, member, owner_name, member_name] = VARIANT_FIELDS;
                Cell::Record(vec![
                    (
                        owner_id,
                        project_declaration_id(&self.enum_declaration_id, &self.enum_canonical),
                    ),
                    (owner, self.enum_canonical.project()),
                    (
                        member_id,
                        project_declaration_id(&self.variant_declaration_id, &self.variant_canonical),
                    ),
                    (member, self.variant_canonical.project()),
                    (owner_name, self.enum_name.project()),
                    (member_name, self.variant_name.project()),
                ])
            }

            /// Restore the member reference, each declaration id at its identity's current span.
            fn restore(value: Cell) -> Result<Self, String> {
                let Cell::Record(fields) = value else {
                    return Err(concat!("expected namespace model ", stringify!($ty)).into());
                };
                let [owner_id, owner, member_id, member, owner_name, member_name] =
                    read_fields(fields, VARIANT_FIELDS)?;
                let enum_canonical = CanonicalSymbolId::restore(owner)?;
                let variant_canonical = CanonicalSymbolId::restore(member)?;
                Ok(Self {
                    enum_declaration_id: restore_declaration_id(owner_id, &enum_canonical)?,
                    variant_declaration_id: restore_declaration_id(member_id, &variant_canonical)?,
                    enum_canonical,
                    variant_canonical,
                    enum_name: Project::restore(owner_name)?,
                    variant_name: Project::restore(member_name)?,
                })
            }
        }
    };
}

variant_target!(FieldlessEnumVariantTarget);
variant_target!(ValueEnumVariantTarget);

#[cfg(test)]
#[path = "declaration_ids_tests.rs"]
mod tests;
