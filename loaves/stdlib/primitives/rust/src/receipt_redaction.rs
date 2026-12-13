//! Produce commitments before protected values cross the receipt boundary.

use std::fmt::Write;
use std::random::{Rng, SystemRng};
use std::sync::OnceLock;

use hmac::{Hmac, Mac};
use incan_authority::receipts::{AttributeSensitivity, ReceiptAttribute, RedactionCommitment};
use sha2::Sha256;

/// Launcher-provided hexadecimal audit key. This reserved environment value always stays out of receipts.
pub const RECEIPT_AUDIT_KEY: &str = "INCAN_RECEIPT_AUDIT_KEY";

static AUDIT: OnceLock<AuditKey> = OnceLock::new();

/// One selected audit key shared by the process's protected receipt attributes.
struct AuditKey {
    material: [u8; 32],
    id: String,
}

impl AuditKey {
    /// Load the owner's explicit key, or use an invocation-local random key.
    fn select() -> Self {
        let material = match std::env::var(RECEIPT_AUDIT_KEY) {
            Ok(encoded) => parse_key(&encoded),
            Err(std::env::VarError::NotPresent) => {
                let mut material = [0; 32];
                SystemRng::default().fill_bytes(&mut material);
                material
            }
            Err(_) => panic!("invalid receipt audit key"),
        };
        let id = tag(&material, &[b"incan-receipt-audit-key-v1"]);
        Self { material, id }
    }

    /// Bind one protected attribute to its purpose and occurrence without storing the value.
    fn commit(&self, sequence: i64, key: &str, value: &[u8]) -> RedactionCommitment {
        let tag = tag(
            &self.material,
            &[
                b"incan-receipt-attribute-v1",
                &sequence.to_be_bytes(),
                key.as_bytes(),
                value,
            ],
        );
        RedactionCommitment {
            algorithm: "hmac-sha256/receipt-attribute-v1".into(),
            key_id: self.id.clone(),
            tag,
        }
    }
}

/// Decode the documented fixed-length key without copying it into any error text.
fn parse_key(encoded: &str) -> [u8; 32] {
    assert!(
        encoded.len() == 64 && encoded.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid receipt audit key"
    );
    let mut key = [0; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        let start = 2 * index;
        match u8::from_str_radix(&encoded[start..start + 2], 16) {
            Ok(value) => *byte = value,
            Err(_) => panic!("invalid receipt audit key"),
        }
    }
    key
}

/// Hash length-prefixed components so a reviewer can reconstruct exactly the same commitment.
fn tag(key: &[u8; 32], components: &[&[u8]]) -> String {
    let mut mac = match Hmac::<Sha256>::new_from_slice(key) {
        Ok(mac) => mac,
        Err(_) => panic!("invalid receipt audit key length"),
    };
    for part in components {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    let bytes = mac.finalize().into_bytes();
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

/// Produce the public projection of a protected value directly from its borrowed bytes.
pub(crate) fn protected(sequence: i64, key: &str, value: &[u8], sensitivity: AttributeSensitivity) -> ReceiptAttribute {
    let audit = AUDIT.get_or_init(AuditKey::select);
    ReceiptAttribute::committed(key, sensitivity, audit.commit(sequence, key, value))
}
