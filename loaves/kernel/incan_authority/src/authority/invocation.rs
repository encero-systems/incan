//! The authority selection the launcher carries into the selected executable.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{ScopedGrant, StaticAuthority};
use crate::AuthorityMode;

/// Companion suffix for the checked capability catalog of a linked executable.
pub const AUTHORITY_CATALOG_SUFFIX: &str = ".authority.json";
/// The reserved launcher channel carrying the selected policy before source code starts.
pub const INVOCATION_AUTHORITY_CHANNEL: &str = "INCAN_PROGRAM_AUTHORITY";
/// Path of the host-owned ceiling file, set by the invoking host.
pub const AUTHORITY_CEILING_FILE: &str = "INCAN_AUTHORITY_CEILING_FILE";
/// The test runner's channel naming the cases one launch of a test executable runs.
pub const TEST_CASES_CHANNEL: &str = "INCAN_TEST_CASES";
/// The environment names a launcher or test runner sets for its own use. A program never hands one to a child: the
/// runtime writes its own policy for a child it starts, and the other names belong to the launch alone.
pub const LAUNCHER_RESERVED_ENVIRONMENT: [&str; 3] =
    [INVOCATION_AUTHORITY_CHANNEL, AUTHORITY_CEILING_FILE, TEST_CASES_CHANNEL];

/// Whether `name` is one of the launcher's reserved environment names.
///
/// Windows finds a variable under any spelling of its name's case and keeps the spelling it had first, so there every
/// spelling is reserved: a launcher that sets a name its caller already spelled otherwise leaves the caller's spelling.
pub fn launcher_reserved(name: &str) -> bool {
    LAUNCHER_RESERVED_ENVIRONMENT.iter().any(|reserved| {
        if cfg!(windows) {
            reserved.eq_ignore_ascii_case(name)
        } else {
            *reserved == name
        }
    })
}

/// A resolved invocation policy bound to the executable payload selected by Oven.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvocationAuthority {
    /// The admitted executable payload digest, independent of policy and mode.
    pub executable_digest: String,
    /// The selected run mode.
    pub mode: AuthorityMode,
    /// The canonical grants requested by the invocation.
    pub grants: Vec<ScopedGrant>,
    /// The independent host ceiling, including the distinction between absent and empty.
    pub ceiling: Option<Vec<ScopedGrant>>,
}

impl InvocationAuthority {
    /// Whether the launch runs inside OS containment: under governed mode or a host ceiling.
    pub fn contained(&self) -> bool {
        self.mode == AuthorityMode::Governed || self.ceiling.is_some()
    }

    /// Identify the exact wire policy a launcher bound to the executable's admitted payload.
    pub fn decision_link(encoded: &str) -> String {
        hex::encode(Sha256::digest(encoded.as_bytes()))
    }

    /// Consume the selection into the same authority source used by runtime dispatch and host projection.
    pub fn into_source(self, invocation: Option<String>) -> StaticAuthority {
        let mut source = StaticAuthority::with_grants(self.mode, self.grants.into_iter().collect());
        source.invocation = invocation;
        match self.ceiling {
            Some(ceiling) => source.with_scoped_ceiling(ceiling.into_iter().collect()),
            None => source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LAUNCHER_RESERVED_ENVIRONMENT, launcher_reserved};

    /// Each reserved name is recognized, in another case only on a host that ignores it, and a longer name never is.
    #[test]
    fn a_reserved_name_is_recognized_as_the_host_finds_it() {
        for name in LAUNCHER_RESERVED_ENVIRONMENT {
            assert!(launcher_reserved(name));
            assert_eq!(launcher_reserved(&name.to_lowercase()), cfg!(windows), "{name}");
            assert!(!launcher_reserved(&format!("{name}_2")));
        }
    }
}
