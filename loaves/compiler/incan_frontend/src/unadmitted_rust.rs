//! Local Rust crates whose facts checked metadata may not read. Checked metadata starts no native work: it reads the
//! facts a build of the project admitted, and a crate has none when its library was never built there or when what it
//! was built from has changed since. An import of such a crate's item is refused, saying which and what to do.

use serde::{Deserialize, Serialize};

/// One local Rust crate without admitted facts, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnadmittedRustCrate {
    /// The crate name `rust::` imports use.
    #[serde(rename = "crate")]
    pub crate_name: String,
    /// Why its facts are not admitted.
    pub reason: UnadmittedRustReason,
    /// For a stale crate, each kind of input that no longer matches its build, in `RustInputKind` order.
    pub changed: Vec<RustInputKind>,
    /// From the imported crate's first dependency to the library whose proof is missing or stale.
    #[serde(default)]
    pub linked: Vec<String>,
}

/// Why a crate's facts are not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnadmittedRustReason {
    /// No build of the project admitted facts for the crate.
    Missing,
    /// A build admitted facts, but an input of the crate's library changed since.
    Stale,
}

/// A kind of input a local Rust library is built from, as its build records them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RustInputKind {
    /// The Rust compiler.
    Compiler,
    /// The compile command and its arguments.
    Command,
    /// The crate's sources.
    Sources,
    /// The libraries the crate links.
    Artifacts,
    /// The build environment.
    Environment,
}

impl RustInputKind {
    /// How a refusal names this kind of input.
    pub fn described(self) -> &'static str {
        match self {
            Self::Compiler => "the Rust compiler",
            Self::Command => "the compile command",
            Self::Sources => "the crate's sources",
            Self::Artifacts => "the libraries the crate links",
            Self::Environment => "the build environment",
        }
    }
}

impl UnadmittedRustCrate {
    /// A crate no build admitted facts for.
    pub fn missing(crate_name: &str) -> Self {
        Self {
            crate_name: crate_name.to_string(),
            reason: UnadmittedRustReason::Missing,
            changed: Vec::new(),
            linked: Vec::new(),
        }
    }

    /// What no longer matches a stale crate's build, in words; empty for a missing crate.
    pub fn changed_inputs(&self) -> String {
        let named = self.changed.iter().map(|kind| kind.described()).collect::<Vec<_>>();
        match named.as_slice() {
            [] => String::new(),
            [only] => (*only).to_string(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RustInputKind, UnadmittedRustCrate, UnadmittedRustReason};

    /// A stale crate names each changed kind of input in order, joined as a sentence would.
    #[test]
    fn a_stale_crate_names_what_changed() {
        let stale = UnadmittedRustCrate {
            crate_name: "leafy".to_string(),
            reason: UnadmittedRustReason::Stale,
            changed: vec![RustInputKind::Sources, RustInputKind::Environment],
            linked: Vec::new(),
        };
        assert_eq!(stale.changed_inputs(), "the crate's sources and the build environment");
        assert_eq!(UnadmittedRustCrate::missing("leafy").changed_inputs(), "");
    }

    /// The description spells reasons and kinds in kebab case under the field name `crate`.
    #[test]
    fn the_description_spelling_is_stable() -> Result<(), serde_json::Error> {
        let stale = UnadmittedRustCrate {
            crate_name: "leafy".to_string(),
            reason: UnadmittedRustReason::Stale,
            changed: vec![RustInputKind::Sources],
            linked: vec!["middle".to_string(), "leaf".to_string()],
        };
        let text = serde_json::to_string(&stale)?;
        assert_eq!(
            text,
            r#"{"crate":"leafy","reason":"stale","changed":["sources"],"linked":["middle","leaf"]}"#
        );
        assert_eq!(serde_json::from_str::<UnadmittedRustCrate>(&text)?, stale);
        Ok(())
    }
}
