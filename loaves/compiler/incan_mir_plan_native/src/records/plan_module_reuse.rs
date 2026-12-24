//! The checked contribution of one positioned module to the joined native Plan.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::wire_schema::PLAN_REUSE_SCHEMA;
use crate::wire::{read_wire, write_wire};
use crate::{EnumDeclaration, EventReference, ExternalFunction};

pub(super) mod wire;

/// Compiler-authored attachment to a Plan module. The selected page digest authenticates this attachment together
/// with the executable products; the context binds it to the checked program and native layout used to produce it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanModuleReuse {
    /// Checked namespace, exact callable witnesses, linked runtime and joined layout context.
    pub context: String,
    /// The positive ordinary frame contributions in execution order.
    pub members: Vec<PlanModuleReuseMember>,
    /// Runtime signatures in first demand order.
    pub externals: Vec<ExternalFunction>,
    /// Checked generic requests in first demand order, in their existing producer encoding.
    pub requests: Vec<Vec<u8>>,
    /// Intrinsic carriers introduced in lowering order after the context's exact carrier prefix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carriers: Vec<EnumDeclaration>,
}

/// A checked function's contribution beside its independently stored positioned product.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanModuleReuseMember {
    /// The native function, also named in the module directory.
    pub function: String,
    /// Source line used to place the product's relative coordinates in this positioned module.
    pub line: i64,
    /// Compiler-generated helper frames carried by this product, in their insertion order.
    pub helpers: Vec<String>,
    /// The exact nominal references at the ordinary lowering positions before the final carrier fold.
    pub references: Vec<PlanModuleReference>,
}

/// A nominal declaration used by a member of the admission, at the exact position the joined Plan used.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanModuleReference {
    kind: String,
    index: i64,
    name: String,
}

impl From<&EventReference> for PlanModuleReference {
    /// Borrow the product's already checked nominal position.
    fn from(reference: &EventReference) -> Self {
        Self {
            kind: reference.kind.clone(),
            index: reference.index,
            name: reference.name.clone(),
        }
    }
}

impl From<&PlanModuleReference> for EventReference {
    /// Restore the same nominal position for established publication consumers.
    fn from(reference: &PlanModuleReference) -> Self {
        Self {
            kind: reference.kind.clone(),
            index: reference.index,
            name: reference.name.clone(),
        }
    }
}

impl PlanModuleReuse {
    /// Require a context digest and one unambiguous directory of functions and helper frames.
    fn validate(&self) -> Result<(), String> {
        let context = self.context.strip_prefix("sha256:").unwrap_or("").as_bytes();
        if context.len() != 64 || !context.iter().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
            return Err("invalid Plan module context digest".into());
        }
        let mut names = BTreeSet::new();
        if self.members.is_empty() || self.members.len() > 65_536 {
            return Err("invalid Plan module member count".into());
        }
        if self.carriers.len() > 65_536 {
            return Err("invalid Plan module carrier count".into());
        }
        for member in &self.members {
            if member.line < 1 {
                return Err("invalid Plan module source line".into());
            }
            for name in std::iter::once(&member.function).chain(&member.helpers) {
                if name.is_empty() || !names.insert(name) {
                    return Err("Plan module reuse repeats or omits a native function name".into());
                }
            }
            if member
                .references
                .iter()
                .any(|reference| !matches!(reference.kind.as_str(), "model" | "enum" | "static") || reference.index < 0)
            {
                return Err("invalid Plan module nominal position".into());
            }
        }
        Ok(())
    }

    /// Write the bounded module attachment. It contains no executable function bodies.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        write_wire(wire::REUSE.selector, &PLAN_REUSE_SCHEMA, wire::project(self)?)
    }

    /// Decode the compiler-authored attachment from the exact selected page.
    pub fn decode(encoded: &[u8]) -> Result<Self, String> {
        if encoded.starts_with(b"CRMB") {
            return Self::decode_typed(encoded);
        }
        Self::decode_legacy(encoded)
    }

    /// Require the typed exchange selector, even when the bytes are an attachment of another record.
    pub(super) fn decode_typed(encoded: &[u8]) -> Result<Self, String> {
        wire::restore(&read_wire(encoded, wire::REUSE.selector, &PLAN_REUSE_SCHEMA)?)
    }

    /// Decode the legacy JSON attachment only under a legacy page selector or standalone exchange.
    pub(super) fn decode_legacy(encoded: &[u8]) -> Result<Self, String> {
        let summary: Self = serde_json::from_slice(encoded).map_err(|error| error.to_string())?;
        summary.validate()?;
        Ok(summary)
    }
}
