//! The shared checked API description as a single independently selected Loaf signature.

use std::sync::LazyLock;

use crate::crumb_rows::{ModelField, model_description};
pub use crate::library_signature_wire::is_incan_typed as is_typed;
use crate::library_signature_wire::{CHECKED_SIGNATURE, SignatureWire};
use crate::namespace_rows::{NamespaceAtom, NamespaceField};
use crate::namespace_schema::{API_DECLARATION_STORAGE, library_signature_descriptions};
use crate::plan_wire_rows::PreparedWireReader;

const ROOT: &[u8] = b"libapi\0";
const DECLARATION: &[u8] = b"decl__";

static READERS: [LazyLock<Result<SignatureWire, String>>; 2] =
    [LazyLock::new(|| prepare(false)), LazyLock::new(|| prepare(true))];

/// Prepare each current declaration profile once, with property fields only when its value carries them.
fn prepare(properties: bool) -> Result<SignatureWire, String> {
    let mut descriptions = library_signature_descriptions(properties);
    descriptions.push(model_description(
        ROOT,
        "compiler.library.checked-signature/1",
        &[ModelField::new(DECLARATION, "declaration", API_DECLARATION_STORAGE)],
    ));
    SignatureWire::prepare(
        CHECKED_SIGNATURE,
        PreparedWireReader::create(ROOT, &descriptions, "compiled Loaf declaration")?,
    )
}

/// Write one checked declaration using the same stable field identities and type authority as its editable namespace.
pub fn encode(mut declaration: NamespaceAtom) -> Result<Vec<u8>, String> {
    let properties = crate::property_signature_projection::extended(&declaration);
    crate::property_signature_projection::project(&mut declaration, properties)?;
    let root = NamespaceAtom::Fields(vec![NamespaceField {
        identity: declaration_field(),
        value: declaration,
    }]);
    READERS[usize::from(properties)]
        .as_ref()
        .map_err(Clone::clone)?
        .encode(&root)
}

/// Admit the immutable checked dictionary before returning the selected declaration's exact fields.
pub fn decode(bytes: &[u8]) -> Result<NamespaceAtom, String> {
    let (properties, reader) = selected(bytes)?;
    let root = reader.decode(bytes)?;
    let NamespaceAtom::Fields(fields) = root else {
        return Err("invalid compiled checked signature root".into());
    };
    let Ok([field]) = <[NamespaceField; 1]>::try_from(fields) else {
        return Err("invalid compiled checked signature field count".into());
    };
    if field.identity != declaration_field() {
        return Err("invalid compiled checked signature field identity".into());
    }
    let mut declaration = field.value;
    crate::property_signature_projection::restore(&mut declaration, properties)?;
    Ok(declaration)
}

/// Hash the current typed signature by its declared canonical fields, leaving documentation and positions out.
pub(crate) fn canonical_digest(bytes: &[u8]) -> Result<Vec<u8>, String> {
    selected(bytes)?.1.canonical_digest(bytes)
}

/// Dispatch by the declared model identity, never by a failed parse or a reconstructed signature.
fn selected(bytes: &[u8]) -> Result<(bool, &'static SignatureWire), String> {
    for properties in [false, true] {
        let reader = READERS[usize::from(properties)].as_ref().map_err(Clone::clone)?;
        if reader.matches(bytes) {
            return Ok((properties, reader));
        }
    }
    let expected = [false, true]
        .into_iter()
        .map(|properties| {
            READERS[usize::from(properties)]
                .as_ref()
                .map(SignatureWire::form)
                .map_err(Clone::clone)
        })
        .collect::<Result<Vec<_>, String>>()?;
    Err(format!(
        "selected checked signature has form {}; expected {}",
        SignatureWire::observed(bytes),
        expected.join(" or "),
    ))
}

/// Derive the projection's numeric selector from the registered Crumb field identity.
fn declaration_field() -> u64 {
    u64::from_be_bytes(*b"\0\0decl__")
}
