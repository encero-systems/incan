//! The shared checked API description as a single independently selected Loaf signature.

use std::sync::LazyLock;

use crate::crumb_rows::{ModelField, model_description};
pub use crate::library_signature_wire::is_incan_typed as is_typed;
use crate::library_signature_wire::{CHECKED_SIGNATURE, SignatureWire};
use crate::namespace_rows::{NamespaceAtom, NamespaceField};
use crate::namespace_schema::{API_DECLARATION_STORAGE, namespace_descriptions};
use crate::plan_wire_rows::PreparedWireReader;

const ROOT: &[u8] = b"libapi\0";
const DECLARATION: &[u8] = b"decl__";

static READER: LazyLock<Result<SignatureWire, String>> = LazyLock::new(|| {
    let mut descriptions = namespace_descriptions();
    descriptions.push(model_description(
        ROOT,
        "compiler.library.checked-signature/1",
        &[ModelField::new(DECLARATION, "declaration", API_DECLARATION_STORAGE)],
    ));
    SignatureWire::prepare(
        CHECKED_SIGNATURE,
        PreparedWireReader::create(ROOT, &descriptions, "compiled Loaf declaration")?,
    )
});

/// Write one checked declaration using the same stable field identities and type authority as its editable namespace.
pub fn encode(declaration: NamespaceAtom) -> Result<Vec<u8>, String> {
    let root = NamespaceAtom::Fields(vec![NamespaceField {
        identity: declaration_field(),
        value: declaration,
    }]);
    READER.as_ref().map_err(Clone::clone)?.encode(&root)
}

/// Admit the immutable checked dictionary before returning the selected declaration's exact fields.
pub fn decode(bytes: &[u8]) -> Result<NamespaceAtom, String> {
    let root = READER.as_ref().map_err(Clone::clone)?.decode(bytes)?;
    let NamespaceAtom::Fields(fields) = root else {
        return Err("invalid compiled checked signature root".into());
    };
    let Ok([field]) = <[NamespaceField; 1]>::try_from(fields) else {
        return Err("invalid compiled checked signature field count".into());
    };
    if field.identity != declaration_field() {
        return Err("invalid compiled checked signature field identity".into());
    }
    Ok(field.value)
}

/// Derive the projection's numeric selector from the registered Crumb field identity.
fn declaration_field() -> u64 {
    u64::from_be_bytes(*b"\0\0decl__")
}
