//! The authority selection the launcher carries into the selected executable.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{AuthorityRestrictions, ScopedGrant, StaticAuthority};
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

/// The variable that names a test launch's private directory. It is not reserved: a program may set it for a child of
/// its own, and the launcher replaces it only in a launch it gives a private directory, with that directory.
pub const PRIVATE_DIRECTORY_VARIABLE: &str = "TMPDIR";

/// Whether `name` is one of the launcher's reserved environment names. Windows finds a variable under any case of its
/// name, so there every case of a reserved name is reserved.
pub fn launcher_reserved(name: &str) -> bool {
    LAUNCHER_RESERVED_ENVIRONMENT
        .iter()
        .any(|reserved| *reserved == name || cfg!(windows) && reserved.eq_ignore_ascii_case(name))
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
    /// This policy narrowed by `restrictions`, for a child process started while they are in force: RFC 104's limits
    /// apply in every mode and follow the task, so the child runs within them. The mode and the digest stay the
    /// parent's.
    ///
    /// Where the mode already decides by grants, under `governed` or a host ceiling, the grants and the ceiling are
    /// each narrowed. In `observe` or `permissive` without a ceiling, grants decide nothing, so what the
    /// restrictions admit becomes both the child's grants and its ceiling: an operation runs exactly when the
    /// restrictions admit it, as in the parent at the call.
    pub fn narrowed(&self, restrictions: &AuthorityRestrictions) -> Self {
        let Some(limit) = restrictions.limit() else {
            return self.clone();
        };
        let (grants, ceiling) = match &self.ceiling {
            None if self.mode != AuthorityMode::Governed => (limit.clone(), Some(limit)),
            _ => (
                restrictions.narrow(self.grants.clone()),
                self.ceiling.clone().map(|ceiling| restrictions.narrow(ceiling)),
            ),
        };
        Self {
            executable_digest: self.executable_digest.clone(),
            mode: self.mode,
            grants,
            ceiling,
        }
    }

    /// The policy of a program that no launcher selected one for: `observe`, with no grant and no ceiling.
    pub fn standalone() -> Self {
        Self {
            executable_digest: String::new(),
            mode: AuthorityMode::Observe,
            grants: Vec::new(),
            ceiling: None,
        }
    }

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

    /// A reserved name is reserved in every spelling that finds the same variable on this host, and in no other.
    #[test]
    fn a_reserved_name_is_reserved_in_every_spelling_that_finds_it() {
        for name in LAUNCHER_RESERVED_ENVIRONMENT {
            assert!(launcher_reserved(name));
            assert_eq!(launcher_reserved(&name.to_ascii_lowercase()), cfg!(windows), "{name}");
            assert!(!launcher_reserved(&format!("{name}S")));
        }
        assert!(!launcher_reserved(""));
    }
}
