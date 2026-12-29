//! The modes and grants a run's launches had, for the whole run and for each selected workspace member.

use std::collections::BTreeSet;
use std::rc::Rc;

use serde::{Serialize, Serializer};

use crate::AuthorityMode;
use crate::run_evidence::LaunchRecord;

/// What the launches of one run, or of one member of it, requested and were granted.
#[derive(Clone, Default)]
pub(super) struct LaunchGrants {
    modes: BTreeSet<AuthorityMode>,
    pub(super) requested: BTreeSet<String>,
    pub(super) granted: BTreeSet<String>,
    pub(super) ceiling: Option<BTreeSet<String>>,
    programs: usize,
}

impl LaunchGrants {
    /// Add one launch.
    pub(super) fn add(&mut self, launch: LaunchRecord) {
        self.modes.insert(launch.mode);
        self.requested.extend(launch.requested);
        self.granted.extend(launch.granted);
        if let Some(ceiling) = launch.ceiling {
            self.ceiling.get_or_insert_with(BTreeSet::new).extend(ceiling);
        }
        self.programs += 1;
    }

    /// The grants of all of `parts` together.
    pub(super) fn of_all(parts: &[Self]) -> Self {
        let mut all = Self::default();
        for part in parts {
            all.modes.extend(&part.modes);
            all.requested.extend(part.requested.iter().cloned());
            all.granted.extend(part.granted.iter().cloned());
            if let Some(ceiling) = &part.ceiling {
                all.ceiling
                    .get_or_insert_with(BTreeSet::new)
                    .extend(ceiling.iter().cloned());
            }
            all.programs += part.programs;
        }
        all
    }

    /// The launches' mode, `mixed` when they had several, or `None` without a launch.
    pub(super) fn mode(&self) -> Option<&'static str> {
        let mut modes = self.modes.iter().map(|mode| mode.as_str());
        match (modes.next(), modes.next()) {
            (first, None) => first,
            _ => Some("mixed"),
        }
    }

    /// Whether every launch ran in `permissive`, which records nothing.
    pub(super) fn disabled(&self) -> bool {
        !self.modes.is_empty() && self.modes.iter().all(|mode| *mode == AuthorityMode::Permissive)
    }
}

/// A selected workspace member's name, shared by its programs' entries.
#[derive(Clone)]
pub(super) struct MemberName(Rc<str>);

impl MemberName {
    /// The member named `name`.
    pub(super) fn of(name: &str) -> Self {
        Self(Rc::from(name))
    }
}

impl Serialize for MemberName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// One selected workspace member as the report lists it, its fields in the order they print.
#[derive(Serialize)]
pub(super) struct ListedMember {
    #[serde(skip_serializing_if = "Option::is_none")]
    ceiling: Option<BTreeSet<String>>,
    complete: bool,
    granted_capabilities: BTreeSet<String>,
    member: MemberName,
    mode: Option<&'static str>,
    programs: usize,
    requested_capabilities: BTreeSet<String>,
}

impl ListedMember {
    /// The member named `member` with its launches' `grants`; `complete` says its evidence is.
    pub(super) fn of(member: MemberName, grants: LaunchGrants, complete: bool) -> Self {
        Self {
            mode: grants.mode(),
            ceiling: grants.ceiling,
            complete,
            granted_capabilities: grants.granted,
            member,
            programs: grants.programs,
            requested_capabilities: grants.requested,
        }
    }
}
