//! Identities for helpers synthesized at checked Body IR sites.

use std::fmt::Write as _;

use internal_models_native::namespace_nominal_records::{ClosureBranch, ClosureRegion};

use crate::computed_statics::static_binding_suffix;
use crate::frame::Builder;

/// A checked position within the frame or enclosing statement. Indices address the original checked lists,
/// including entries lowering skips. Each nested list has a separate role.
#[derive(Clone, Copy)]
pub(crate) enum HelperSite {
    Statement(usize),
    Then,
    Else,
    MatchArm(usize),
    RaceArm(usize),
    MatchGuard,
    Input(usize),
    Default(usize),
    Variant(usize),
}

impl HelperSite {
    /// Encode the typed path component as part of a native identifier.
    fn append(self, name: &mut String) {
        let _ = match self {
            Self::Statement(index) => write!(name, "_s{index}"),
            Self::Then => write!(name, "_then"),
            Self::Else => write!(name, "_else"),
            Self::MatchArm(index) => write!(name, "_m{index}"),
            Self::RaceArm(index) => write!(name, "_r{index}"),
            Self::MatchGuard => write!(name, "_guard"),
            Self::Input(index) => write!(name, "_a{index}"),
            Self::Default(index) => write!(name, "_d{index}"),
            Self::Variant(index) => write!(name, "_v{index}"),
        };
    }

    /// Name a checked literal closure through the same lexical path used by native emission.
    pub(crate) fn closure_suffix(branches: &[ClosureBranch], position: usize) -> String {
        let mut suffix = String::new();
        for branch in branches {
            Self::Statement(branch.statement).append(&mut suffix);
            match branch.region {
                ClosureRegion::Then => Self::Then.append(&mut suffix),
                ClosureRegion::Else => Self::Else.append(&mut suffix),
                ClosureRegion::Block => {}
                ClosureRegion::Match { arm, body } => {
                    Self::MatchArm(arm).append(&mut suffix);
                    if !body {
                        Self::MatchGuard.append(&mut suffix);
                    }
                }
            }
        }
        Self::Statement(position).append(&mut suffix);
        suffix
    }

    /// Name a helper belonging to one direct statement, before its enclosing frame emits native storage.
    pub(crate) fn suffix(self) -> String {
        let mut suffix = String::new();
        self.append(&mut suffix);
        suffix
    }
}

impl Builder {
    /// Associate a nested computation with its checked position, restoring the enclosing position on refusal as well.
    pub(crate) fn at_helper_site<T>(
        &mut self,
        site: HelperSite,
        emit: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.helper_sites.push(site);
        let result = emit(self);
        self.helper_sites.pop();
        result
    }

    /// Name a helper by its owner, role and checked position. Native block or local allocation and the order in which
    /// other helpers are requested cannot change the name. An empty path denotes a synthetic frame's own operation.
    pub(crate) fn helper_site_suffix(&self) -> String {
        let mut suffix = String::new();
        for site in &self.helper_sites {
            site.append(&mut suffix);
        }
        if suffix.is_empty() {
            suffix.push_str("_entry");
        }
        suffix
    }

    /// Identify a static helper's checked target independently of the unit's joined cell index.
    pub(crate) fn static_helper_suffix(&self, slot: usize) -> String {
        let storage = &self.program.statics[slot];
        format!(
            "{}{}",
            static_binding_suffix(storage, &self.program.decorated_bindings),
            self.helper_site_suffix()
        )
    }
}
