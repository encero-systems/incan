//! Typed publication capsules nested in checked namespace frames, sharing their validity and lifetime.

use std::sync::LazyLock;

use crate::library_signature_wire::SignatureWire;
use crate::namespace_rows::NamespaceAtom;
use crate::plan_wire_rows::PreparedWireReader;

const ROOT: &[u8] = b"\xc5\x7c\x07\x8a\x0a\x5c\x00";

static WIRE: LazyLock<Result<SignatureWire, String>> = LazyLock::new(|| {
    SignatureWire::prepare(
        b"INCPUB01",
        PreparedWireReader::create(
            ROOT,
            &crate::namespace_schema::publication_descriptions(),
            "namespace publication",
        )?,
    )
});

/// Write the complete checked contribution under its field identities; no generic metadata enters the frame.
pub fn encode(value: NamespaceAtom) -> Result<Vec<u8>, String> {
    WIRE.as_ref()
        .map_err(|why| format!("publication dictionary: {why}"))?
        .encode(&value)
        .map_err(|why| format!("publication fields: {why}"))
}

/// Admit the capsule's dictionary and values before the library publisher observes any declaration facts.
pub fn decode(bytes: &[u8]) -> Result<NamespaceAtom, String> {
    WIRE.as_ref().map_err(Clone::clone)?.decode(bytes)
}
