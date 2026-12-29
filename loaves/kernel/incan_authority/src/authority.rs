//! The compiler-to-runtime seam for RFC 104 authority decisions.
//!
//! The `facts` module defines what an authority decision *is*. This module defines how a consumer *obtains* one, and it
//! exists so that no consumer has to define grant semantics of its own. A provider-operation plan, a runtime
//! entrypoint, and a test harness all ask the same question through [`AuthorityDecisionSource`] and all receive the
//! same [`AuthorityDecision`].
//!
//! The seam is deliberately narrow. A consumer supplies an [`AuthorityRequest`] — which capability, which operation
//! asked, where it asked, and with what scope — and receives a decision. It never inspects a grant set, never
//! intersects a ceiling, and never decides what a mode means; those belong to whoever implements this trait.

mod grants;
mod invocation;
mod launch;
mod policy;

use std::collections::BTreeSet;

use incan_lang::lang::stdlib::HostCapability;

pub use grants::{AuthorityGrantSet, AuthorityRestrictions, ScopeConstraint, ScopeMatch, ScopedGrant};
pub use invocation::{
    AUTHORITY_CATALOG_SUFFIX, AUTHORITY_CEILING_FILE, INVOCATION_AUTHORITY_CHANNEL, InvocationAuthority,
    LAUNCHER_RESERVED_ENVIRONMENT, PRIVATE_DIRECTORY_VARIABLE, PRIVATE_DIRECTORY_VARIABLES, RECEIPT_DESCRIPTOR_CHANNEL,
    RUN_EVIDENCE_CHANNEL, ReceiptDescriptor, TEST_CASES_CHANNEL, launcher_reserved, private_directory_variables,
    private_directory_variables_on,
};
pub use launch::{LaunchAuthority, prepare_launch_authority};
pub use policy::{
    CapabilityGrantDeclaration, GrantCatalog, GrantPolicyError, ScopeValueKind, UNQUALIFIED_CAPABILITY_CODE,
    capability_policy_path, host_capability, resolve_restriction,
};

use crate::{
    AuthorityDecision, AuthorityDenialReason, AuthorityGrantContext, AuthorityMode, AuthorityProvenance,
    CanonicalSymbolId,
};

/// One operation's request for a capability's authority.
///
/// The requesting operation is identified canonically rather than by name so a decision stays reportable without a
/// consumer re-reading source, and so the same request shape works for a stdlib call, a package-defined domain
/// operation, and a provider operation alike.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct AuthorityRequest {
    /// The capability whose authority is being requested.
    pub capability: CanonicalSymbolId,
    /// The operation making the request.
    pub operation: CanonicalSymbolId,
    /// The use site, which is where a denial is reported.
    pub request_span: crate::HirSourceSpan,
    /// Scope dimensions the operation is requesting, as `(dimension, value)`.
    pub requested_scope: Vec<(String, String)>,
    /// The grant spelling to suggest if this request is denied, such as `host.http.request`.
    pub suggested_grant: String,
}

impl AuthorityRequest {
    /// Build the provenance a decision about this request carries.
    fn provenance(&self, invocation: Option<String>) -> AuthorityProvenance {
        AuthorityProvenance {
            operation: self.operation.clone(),
            request_span: self.request_span,
            suggested_grant: self.suggested_grant.clone(),
            invocation,
        }
    }

    /// Build the grant context a decision about this request carries.
    fn grant_context(
        &self,
        effective_grants: Vec<CanonicalSymbolId>,
        ceiling: Option<Vec<CanonicalSymbolId>>,
    ) -> AuthorityGrantContext {
        AuthorityGrantContext {
            requested_scope: self.requested_scope.clone(),
            effective_grants,
            ceiling,
        }
    }
}

/// Whatever decides RFC 104 authority for a run.
///
/// This is the one seam between the compiler's canonical facts and a runtime's policy. Implementors own mode
/// semantics, grant resolution, and ceiling intersection; consumers own none of it. Keeping the trait object-safe is
/// deliberate: a consumer holds `&dyn AuthorityDecisionSource` so a governed host, a permissive local run, and a test
/// double are interchangeable without the consumer knowing which it has.
pub trait AuthorityDecisionSource {
    /// Decide whether one operation may exercise one capability's authority.
    fn decide(&self, request: &AuthorityRequest) -> AuthorityDecision;
}

/// How a runtime operation settles authorization, with an evidence fact only in reporting modes.
#[derive(Debug)]
pub enum OperationAuthority {
    /// The operation may proceed. Observe and governed retain the decision; permissive has no fact.
    Allowed(Option<AuthorityDecision>),
    /// The operation must return or surface this refusal before taking effect.
    Denied {
        /// The ordinary error reason used by the provider's caller.
        reason: AuthorityDenialReason,
        /// The decision recorded by reporting modes even when the caller handles the refusal.
        decision: Option<AuthorityDecision>,
    },
}

impl OperationAuthority {
    /// Return the refusal reason regardless of whether the mode retains an evidence fact.
    pub const fn denial_reason(&self) -> Option<AuthorityDenialReason> {
        match self {
            Self::Allowed(_) => None,
            Self::Denied { reason, .. } => Some(*reason),
        }
    }
}

/// A run's fixed authority mode, configured grants and optional host ceiling.
///
/// This immutable policy can be shared by every task in a run. Use [`Self::within`] to decide an operation under
/// the restrictions active in its task.
#[derive(Debug, Clone)]
pub struct StaticAuthority {
    mode: AuthorityMode,
    granted: AuthorityGrantSet,
    ceiling: Option<AuthorityGrantSet>,
    invocation: Option<String>,
}

impl StaticAuthority {
    /// Build an authority source for `mode` granting exactly these canonical capability identities, with no host
    /// ceiling.
    ///
    /// A grant is the compiler-resolved capability identity, never its rendered diagnostic spelling. That keeps a
    /// request for one package or module capability from acquiring authority through another capability that happens
    /// to render to the same text.
    pub fn new(mode: AuthorityMode, granted: impl IntoIterator<Item = CanonicalSymbolId>) -> Self {
        Self::with_grants(mode, granted.into_iter().map(ScopedGrant::unscoped).collect())
    }

    /// Select the run's mode and resolved grants. Independent grants for the same capability are alternatives.
    pub fn with_grants(mode: AuthorityMode, granted: AuthorityGrantSet) -> Self {
        Self {
            mode,
            granted,
            ceiling: None,
            invocation: None,
        }
    }

    /// Bound this source by a host-supplied ceiling.
    ///
    /// RFC 104 makes the ceiling a grant source distinct from the invocation's own request, combined by
    /// **intersection and never union**: an invocation can only ever receive less than its ceiling allows, however
    /// much it asks for. A grant outside the ceiling is therefore denied even though it was requested.
    pub fn with_ceiling(mut self, ceiling: impl IntoIterator<Item = CanonicalSymbolId>) -> Self {
        self.ceiling = Some(ceiling.into_iter().map(ScopedGrant::unscoped).collect());
        self
    }

    /// Bound the invocation with a separately resolved, possibly scoped host policy.
    pub fn with_scoped_ceiling(mut self, ceiling: AuthorityGrantSet) -> Self {
        self.ceiling = Some(ceiling);
        self
    }

    /// The capability identities common to the invocation and its host ceiling, before matching operation scope.
    pub fn effective_grants(&self) -> BTreeSet<CanonicalSymbolId> {
        self.granted
            .identities()
            .filter(|identity| self.ceiling.as_ref().is_none_or(|ceiling| ceiling.contains(identity)))
            .cloned()
            .collect()
    }

    /// Project the run's complete scoped grant for host containment, before any task-local restrictions apply.
    ///
    /// A platform projects this result into the restrictions it can enforce. Incompatible scopes yield no grant.
    pub fn effective_scoped_grants(&self) -> impl Iterator<Item = ScopedGrant> + '_ {
        self.granted.intersect(self.ceiling.as_ref())
    }

    /// Borrow the active restriction chain for the task making the next decision.
    pub fn within<'a>(&'a self, restrictions: &'a AuthorityRestrictions) -> impl AuthorityDecisionSource + 'a {
        RestrictedAuthority {
            run: self,
            restrictions,
        }
    }

    /// Whether this policy and the task's `restrictions` admit `request`. It decides as [`Self::authorize`] does but
    /// builds and records nothing, so a standard library boundary can ask on a program's behalf, as when it selects
    /// what a child process may receive, without the question becoming one of the program's decisions.
    pub fn permits(&self, request: &AuthorityRequest, restrictions: &AuthorityRestrictions) -> bool {
        let within_grants = self.granted.allows(request);
        if self.mode == AuthorityMode::Permissive {
            return self
                .limit_refusal(request, restrictions, self.ceiling.is_none() || within_grants)
                .is_none();
        }
        self.limit_refusal(request, restrictions, within_grants).is_none()
            && (self.mode != AuthorityMode::Governed || within_grants)
    }

    /// The identity of a bundled host capability as this policy's grants or ceiling name it, if either does.
    pub fn host_identity(&self, capability: HostCapability) -> Option<&CanonicalSymbolId> {
        let ceiling = self.ceiling.iter().flat_map(AuthorityGrantSet::identities);
        self.granted
            .identities()
            .chain(ceiling)
            .find(|identity| host_capability(identity) == Some(capability))
    }

    /// Check the current task's limits and run policy without constructing a fact in permissive mode.
    pub fn authorize(&self, request: &AuthorityRequest, restrictions: &AuthorityRestrictions) -> OperationAuthority {
        if self.mode == AuthorityMode::Permissive {
            let within_grants = self.ceiling.is_none() || self.granted.allows(request);
            return match self.limit_refusal(request, restrictions, within_grants) {
                None => OperationAuthority::Allowed(None),
                Some(reason) => OperationAuthority::Denied { reason, decision: None },
            };
        }
        let decision = self.decide_with(request, restrictions);
        match decision.denial_reason() {
            None => OperationAuthority::Allowed(Some(decision)),
            Some(reason) => OperationAuthority::Denied {
                reason,
                decision: Some(decision),
            },
        }
    }

    /// Honor explicit host and task ceilings regardless of whether the mode requires a grant for ordinary use.
    fn limit_refusal(
        &self,
        request: &AuthorityRequest,
        restrictions: &AuthorityRestrictions,
        within_grants: bool,
    ) -> Option<AuthorityDenialReason> {
        if !restrictions.allows(request) {
            return Some(AuthorityDenialReason::OutsideRestriction);
        }
        let ceiling = self.ceiling.as_ref()?;
        if !ceiling.allows(request) {
            return Some(AuthorityDenialReason::OutsideCeiling);
        }
        (!within_grants).then(|| self.ungranted_reason(request))
    }

    /// Explain whether a requested capability is missing entirely or has a different scope.
    fn ungranted_reason(&self, request: &AuthorityRequest) -> AuthorityDenialReason {
        if self.granted.contains(&request.capability) {
            AuthorityDenialReason::OutOfScope
        } else {
            AuthorityDenialReason::NotGranted
        }
    }

    /// Decide a request after intersecting its scope with each applicable source of authority.
    fn decide_with(&self, request: &AuthorityRequest, restrictions: &AuthorityRestrictions) -> AuthorityDecision {
        let within_grants = self.granted.allows(request);
        let limits = self.limit_refusal(request, restrictions, within_grants);
        let reason = limits.or_else(|| {
            (self.mode == AuthorityMode::Governed && !within_grants).then(|| self.ungranted_reason(request))
        });

        let effective = if within_grants && limits.is_none() {
            vec![request.capability.clone()]
        } else {
            Vec::new()
        };
        let grant = request.grant_context(
            effective,
            self.ceiling
                .as_ref()
                .map(|ceiling| ceiling.identities().cloned().collect()),
        );
        let provenance = request.provenance(self.invocation.clone());
        match reason {
            Some(reason) => AuthorityDecision::denied(request.capability.clone(), self.mode, reason, grant, provenance),
            None => AuthorityDecision::allowed(request.capability.clone(), self.mode, grant, provenance),
        }
    }
}

impl Default for StaticAuthority {
    /// Build the default observe-mode authority source with no explicit grants or ceiling.
    fn default() -> Self {
        Self::new(AuthorityMode::default(), Vec::new())
    }
}

impl AuthorityDecisionSource for StaticAuthority {
    /// Decide an operation at the run boundary, where no task restriction has been applied yet.
    fn decide(&self, request: &AuthorityRequest) -> AuthorityDecision {
        self.decide_with(request, &AuthorityRestrictions::default())
    }
}

/// One operation's borrowed view of the run and its task restrictions.
struct RestrictedAuthority<'a> {
    run: &'a StaticAuthority,
    restrictions: &'a AuthorityRestrictions,
}

impl AuthorityDecisionSource for RestrictedAuthority<'_> {
    /// Use the same decision rule as the run boundary with the task's additional restrictions.
    fn decide(&self, request: &AuthorityRequest) -> AuthorityDecision {
        self.run.decide_with(request, self.restrictions)
    }
}

#[cfg(test)]
mod tests;
