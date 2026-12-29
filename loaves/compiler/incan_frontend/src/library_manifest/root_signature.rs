//! Checked exported root signatures, independent of the scoped API and their authored positional overlays.

use internal_models_native::library_declaration_rows::LibraryDeclarationKind as Kind;
use internal_models_native::library_fact_values::{Metadata, canonical_field_bytes, project, restore};
use internal_models_native::library_root_signature;
use internal_models_native::library_signature_positions::{self, MemberPosition};
use serde::Serialize;

use crate::typechecker::{CheckedCellProjection, NamespaceCell, to_atom, to_cell};

use super::checked_signature;
use super::model::{
    AliasExport, ClassExport, ConstExport, EnumExport, FunctionExport, MadePrivateTypeExport, ModelExport,
    NewtypeExport, PartialExport, StaticExport, TraitExport, TypeAliasExport,
};

/// Write the checked export and move its authored coordinates to their independent typed receipt.
pub(super) fn split(
    kind: Kind,
    signature: &impl CheckedCellProjection,
    capture: bool,
) -> Result<(Vec<u8>, Vec<MemberPosition>), String> {
    let mut cell = signature.project();
    let positions = if capture {
        checked_signature::vacate(&mut cell)?
    } else {
        Vec::new()
    };
    Ok((library_root_signature::encode(kind, to_atom(cell))?, positions))
}

/// Recover the selected root export, binding its authored member coordinates before its consumer reads them.
pub(super) fn read<T: serde::de::DeserializeOwned>(
    kind: Kind,
    encoded: &[u8],
    positions: Option<&[u8]>,
    identity: &str,
) -> Result<T, String> {
    let mut cell = projection(kind, encoded)?;
    if let Some(positions) = positions {
        let positions = library_signature_positions::decode(positions, identity)?;
        checked_signature::apply(&mut cell, positions)?;
    }
    restore(metadata(kind, cell)?)
}

/// Recover the established canonical facts without reading any authored positions.
pub(super) fn canonical_signature(kind: Kind, signature: &[u8]) -> Result<Vec<u8>, String> {
    let mut value = metadata(kind, projection(kind, signature)?)?;
    super::signature_positions::strip(&mut value);
    canonical_field_bytes(&value)
}

/// Select the canonical projection using the already authenticated declaration address.
pub(super) fn canonical_record(kind: Kind, address: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let (_, ordinal, _) = internal_models_native::library_fact_archive::split_address(address)?;
    if ordinal >= super::compiler_records::REACHABLE_DECLARATION_ORDINAL as u64 {
        super::checked_signature::canonical_signature(bytes)
    } else {
        canonical_signature(kind, bytes)
    }
}

/// Restore only the projection selected by this exported kind and its registered dictionary.
fn projection(kind: Kind, bytes: &[u8]) -> Result<NamespaceCell, String> {
    to_cell(library_root_signature::decode(kind, bytes)?).map_err(|error| error.to_string())
}

/// Record consumers use the same checked types and spellings regardless of the signature's transport.
fn metadata(kind: Kind, value: NamespaceCell) -> Result<Metadata, String> {
    match kind {
        Kind::Alias => restore_export::<AliasExport>(value),
        Kind::Partial => restore_export::<PartialExport>(value),
        Kind::Model => restore_export::<ModelExport>(value),
        Kind::Class => restore_export::<ClassExport>(value),
        Kind::Function => restore_export::<FunctionExport>(value),
        Kind::Trait => restore_export::<TraitExport>(value),
        Kind::Enum => restore_export::<EnumExport>(value),
        Kind::TypeAlias => restore_export::<TypeAliasExport>(value),
        Kind::Newtype => restore_export::<NewtypeExport>(value),
        Kind::Const => restore_export::<ConstExport>(value),
        Kind::Static => restore_export::<StaticExport>(value),
        Kind::MadePrivateType => restore_export::<MadePrivateTypeExport>(value),
        Kind::TraitImplementation => Err("a trait implementation is not an Incan root export".into()),
    }
}

/// Restore the checked root record before projecting its established semantic fields.
fn restore_export<T: CheckedCellProjection + Serialize>(value: NamespaceCell) -> Result<Metadata, String> {
    project(&T::restore(value)?)
}
