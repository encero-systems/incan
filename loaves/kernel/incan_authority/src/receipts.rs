//! RFC 104 operation receipts.
//!
//! An operation receipt is the typed record of one checked operation's authority decision in a reporting mode
//! (`observe` or `governed`). It is made where the decision is made, from the decision itself, so it names the same
//! checked capability identity a grant names and cannot disagree with the decision about mode, outcome or reason.
//! `permissive` never has one. The record holds the decision's facts and the operation's requested scope; it never
//! holds an operation's input or result values. A scope value is kept in the clear only where its dimension is public
//! (see [`ScopeSensitivity`]) and the launcher's plan names that exact value for that capability and dimension
//! (see [`PlanValues`]); every other value is withheld, whatever the program got it from. The same rule renders a grant
//! as text ([`grant_text`]).

use incan_lang::lang::stdlib::HostCapability;

use crate::authority::{ScopeMatch, ScopedGrant, capability_policy_path, host_capability};
use crate::environment_names::same_environment_name;
use crate::{AuthorityDecision, AuthorityDenialReason, AuthorityMode, CanonicalSymbolId};

/// What the decision allowed for one operation, as a reporting mode records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReceiptStatus {
    /// `observe` let the operation run.
    Observed,
    /// `governed` granted the operation.
    Allowed,
    /// The operation was refused before it acted, in either reporting mode.
    Denied,
}

impl ReceiptStatus {
    /// Every status, in the order a list of them is shown.
    pub const ALL: [Self; 3] = [Self::Observed, Self::Allowed, Self::Denied];

    /// The stable spelling of this status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Allowed => "allowed",
            Self::Denied => "denied",
        }
    }

    /// The status a stored spelling names, or `None` for a spelling no status has.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == name)
    }

    /// The only status a decision with this mode and denial reason can have, or `None` in `permissive`.
    pub const fn of(mode: AuthorityMode, reason: Option<AuthorityDenialReason>) -> Option<Self> {
        match (mode, reason) {
            (AuthorityMode::Permissive, _) => None,
            (_, Some(_)) => Some(Self::Denied),
            (AuthorityMode::Observe, None) => Some(Self::Observed),
            (AuthorityMode::Governed, None) => Some(Self::Allowed),
        }
    }
}

/// How sensitive one recorded scope value is.
///
/// Only [`Self::Public`] keeps its value. `Internal` and `Secret` keep the dimension and drop the value, so a reader
/// can tell a withheld value from one that was never requested; an explicit reveal policy, which RFC 104 reserves,
/// would be the only way to keep one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScopeSensitivity {
    /// Safe to record as written.
    Public,
    /// Withheld until an explicit reveal policy permits otherwise.
    Internal,
    /// Never recorded in the clear.
    Secret,
}

impl ScopeSensitivity {
    /// Every sensitivity, in the order a list of them is shown.
    pub const ALL: [Self; 3] = [Self::Public, Self::Internal, Self::Secret];

    /// The stable spelling of this sensitivity.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Secret => "secret",
        }
    }

    /// The sensitivity a stored spelling names, or `None` for a spelling no sensitivity has.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sensitivity| sensitivity.as_str() == name)
    }

    /// The sensitivity of `capability`'s `dimension`: an environment variable's name and an HTTP method may be public;
    /// every other scope value (paths, hosts, executables, addresses, model and tool names, every package capability's
    /// scope) is withheld. A value in a public dimension is shown only where the launcher's plan names it
    /// ([`PlanValues`]), because a program can put any value it holds there, a secret included.
    pub fn of(capability: &CanonicalSymbolId, dimension: &str) -> Self {
        match (host_capability(capability), dimension) {
            (Some(HostCapability::EnvironmentRead), "key") | (Some(HostCapability::HttpRequest), "method") => {
                Self::Public
            }
            _ => Self::Internal,
        }
    }
}

/// One requested scope dimension of a receipt: its name, its value when public, and its sensitivity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeValue {
    dimension: String,
    value: Option<String>,
    sensitivity: ScopeSensitivity,
}

impl ScopeValue {
    /// Keep `value` only when `sensitivity` is public. A withheld value is dropped here, before anything is stored.
    pub fn classified(dimension: String, value: String, sensitivity: ScopeSensitivity) -> Self {
        let value = (sensitivity == ScopeSensitivity::Public).then_some(value);
        Self {
            dimension,
            value,
            sensitivity,
        }
    }

    /// Restore a stored dimension, refusing a non-public one that holds a value.
    pub fn restore(
        dimension: String,
        value: Option<String>,
        sensitivity: ScopeSensitivity,
    ) -> Result<Self, ReceiptContractViolation> {
        let restored = Self {
            dimension,
            value,
            sensitivity,
        };
        restored.validate()?;
        Ok(restored)
    }

    /// The dimension's name, such as `key` or `path`.
    pub fn dimension(&self) -> &str {
        &self.dimension
    }

    /// The value, when the dimension is public.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// The sensitivity kept whether or not the value is.
    pub const fn sensitivity(&self) -> ScopeSensitivity {
        self.sensitivity
    }

    /// Whether the value was withheld.
    pub const fn is_withheld(&self) -> bool {
        self.value.is_none()
    }

    /// The value and sensitivity a reader shows under the launcher's `plan`: a kept value is shown only when the plan
    /// names it for `capability`, and is otherwise withheld as an internal one, as the program's own recording would
    /// have done. What a program sent never widens what is shown.
    pub fn under_plan(&self, capability: &str, plan: &PlanValues) -> (Option<&str>, ScopeSensitivity) {
        match self.value() {
            Some(value) if plan.names(capability, &self.dimension, value) => (Some(value), self.sensitivity),
            Some(_) => (None, ScopeSensitivity::Internal),
            None => (None, self.sensitivity),
        }
    }

    /// This dimension as a reader keeps it under the launcher's `plan`, by the rule of [`Self::under_plan`]: a value
    /// that is not shown is dropped.
    pub fn shown_under(mut self, capability: &str, plan: &PlanValues) -> Self {
        let (shown, sensitivity) = self.under_plan(capability, plan);
        if shown.is_none() {
            self.value = None;
        }
        Self { sensitivity, ..self }
    }

    /// The dimension's name and its value, moved out.
    pub fn into_parts(self) -> (String, Option<String>) {
        (self.dimension, self.value)
    }

    /// Refuse cleartext a sensitivity forbids.
    fn validate(&self) -> Result<(), ReceiptContractViolation> {
        if self.value.is_some() && self.sensitivity != ScopeSensitivity::Public {
            return Err(ReceiptContractViolation::CleartextSensitiveScope {
                dimension: self.dimension.clone(),
                sensitivity: self.sensitivity,
            });
        }
        Ok(())
    }
}

/// Ways a receipt can contradict its own contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptContractViolation {
    /// `permissive` has no receipts.
    PermissiveReceipt,
    /// The status is not the one the receipt's mode and denial reason select.
    StatusContradictsDecision {
        /// The status the receipt claims.
        status: ReceiptStatus,
        /// The mode it was decided under.
        mode: AuthorityMode,
        /// Whether the decision refused the operation.
        denied: bool,
    },
    /// A non-public scope value was kept in the clear.
    CleartextSensitiveScope {
        /// The offending dimension.
        dimension: String,
        /// The sensitivity that withholds it.
        sensitivity: ScopeSensitivity,
    },
}

impl std::fmt::Display for ReceiptContractViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PermissiveReceipt => f.write_str("permissive mode records no operation receipt"),
            Self::StatusContradictsDecision { status, mode, denied } => write!(
                f,
                "receipt status `{}` contradicts a {} decision that {}",
                status.as_str(),
                mode.as_str(),
                if *denied { "refused the operation" } else { "allowed it" },
            ),
            Self::CleartextSensitiveScope { dimension, sensitivity } => write!(
                f,
                "receipt scope `{dimension}` keeps a value despite {} sensitivity",
                sensitivity.as_str()
            ),
        }
    }
}

/// The typed record of one checked operation in a reporting mode.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationReceipt {
    sequence: u64,
    capability: String,
    operation: String,
    mode: AuthorityMode,
    status: ReceiptStatus,
    reason: Option<AuthorityDenialReason>,
    span: (u64, u64),
    ceiling: bool,
    scope: Vec<ScopeValue>,
}

/// The facts of a stored receipt, in field order, before its contract is checked.
pub struct ReceiptFacts {
    /// Position among the process's receipts, from 1.
    pub sequence: u64,
    /// The checked capability identity, as a grant names it.
    pub capability: String,
    /// The declaration path of the operation that asked.
    pub operation: String,
    /// The reporting mode of the decision.
    pub mode: AuthorityMode,
    /// What the decision allowed.
    pub status: ReceiptStatus,
    /// Why the operation was refused, when it was.
    pub reason: Option<AuthorityDenialReason>,
    /// The request's source span, as start and end byte offsets.
    pub span: (u64, u64),
    /// Whether a host ceiling bounded the decision.
    pub ceiling: bool,
    /// The requested scope dimensions.
    pub scope: Vec<ScopeValue>,
}

impl OperationReceipt {
    /// Record `decision` as the receipt at `sequence`, consuming it: its scope values move into the receipt, and a
    /// withheld one is dropped before the receipt exists. A value is kept only in a public dimension and only when
    /// `plan` names it. A `permissive` decision has no receipt.
    pub fn from_decision(
        sequence: u64,
        decision: AuthorityDecision,
        plan: &PlanValues,
    ) -> Result<Self, ReceiptContractViolation> {
        let reason = decision.denial_reason();
        let status = ReceiptStatus::of(decision.mode, reason).ok_or(ReceiptContractViolation::PermissiveReceipt)?;
        let span = decision.provenance.request_span;
        let capability = capability_policy_path(&decision.capability);
        let scope = decision
            .grant
            .requested_scope
            .into_iter()
            .map(|(dimension, value)| {
                let mut sensitivity = ScopeSensitivity::of(&decision.capability, &dimension);
                if sensitivity == ScopeSensitivity::Public && !plan.names(&capability, &dimension, &value) {
                    sensitivity = ScopeSensitivity::Internal;
                }
                ScopeValue::classified(dimension, value, sensitivity)
            })
            .collect();
        Ok(Self {
            sequence,
            capability,
            operation: decision.provenance.operation.declaration_path(),
            mode: decision.mode,
            status,
            reason,
            span: (offset(span.start), offset(span.end)),
            ceiling: decision.grant.ceiling.is_some(),
            scope,
        })
    }

    /// Restore a stored receipt, refusing one that contradicts its contract.
    pub fn restore(facts: ReceiptFacts) -> Result<Self, ReceiptContractViolation> {
        let receipt = Self {
            sequence: facts.sequence,
            capability: facts.capability,
            operation: facts.operation,
            mode: facts.mode,
            status: facts.status,
            reason: facts.reason,
            span: facts.span,
            ceiling: facts.ceiling,
            scope: facts.scope,
        };
        receipt.validate()?;
        Ok(receipt)
    }

    /// Give up the receipt's facts, for an encoder that moves them into a record.
    pub fn into_facts(self) -> ReceiptFacts {
        ReceiptFacts {
            sequence: self.sequence,
            capability: self.capability,
            operation: self.operation,
            mode: self.mode,
            status: self.status,
            reason: self.reason,
            span: self.span,
            ceiling: self.ceiling,
            scope: self.scope,
        }
    }

    /// The receipt's position among its process's receipts, from 1.
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The checked capability identity, as a grant names it.
    pub fn capability(&self) -> &str {
        &self.capability
    }

    /// The declaration path of the operation that asked.
    pub fn operation(&self) -> &str {
        &self.operation
    }

    /// The reporting mode the decision was made under.
    pub const fn mode(&self) -> AuthorityMode {
        self.mode
    }

    /// What the decision allowed.
    pub const fn status(&self) -> ReceiptStatus {
        self.status
    }

    /// Why the operation was refused, when it was.
    pub const fn reason(&self) -> Option<AuthorityDenialReason> {
        self.reason
    }

    /// The request's source span, as start and end byte offsets.
    pub const fn span(&self) -> (u64, u64) {
        self.span
    }

    /// Whether a host ceiling bounded the decision.
    pub const fn ceiling(&self) -> bool {
        self.ceiling
    }

    /// The requested scope dimensions, public or withheld.
    pub fn scope(&self) -> &[ScopeValue] {
        &self.scope
    }

    /// Check that the receipt agrees with its own decision facts and keeps no withheld value.
    pub fn validate(&self) -> Result<(), ReceiptContractViolation> {
        let expected = ReceiptStatus::of(self.mode, self.reason).ok_or(ReceiptContractViolation::PermissiveReceipt)?;
        if expected != self.status {
            return Err(ReceiptContractViolation::StatusContradictsDecision {
                status: self.status,
                mode: self.mode,
                denied: self.reason.is_some(),
            });
        }
        self.scope.iter().try_for_each(ScopeValue::validate)
    }
}

/// The public scope values a launcher's plan names: each grant's exact value in a public dimension, by capability.
/// A receipt shows a requested value only when it is one of these; a value the plan does not name is the program's
/// own data, and is withheld.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanValues {
    named: Vec<(String, String, String)>,
}

impl PlanValues {
    /// The public values `grants` name, read once when the program binds its policy.
    pub fn of<'a>(grants: impl IntoIterator<Item = &'a ScopedGrant>) -> Self {
        let mut named = Vec::new();
        for grant in grants {
            for constraint in &grant.scope {
                let public = ScopeSensitivity::of(&grant.capability, &constraint.dimension) == ScopeSensitivity::Public;
                if let (true, ScopeMatch::Exact(value)) = (public, &constraint.matcher) {
                    named.push((
                        capability_policy_path(&grant.capability),
                        constraint.dimension.clone(),
                        value.clone(),
                    ));
                }
            }
        }
        Self::from_entries(named)
    }

    /// The values a launcher recorded, each `(capability, dimension, value)`.
    pub fn from_entries(mut named: Vec<(String, String, String)>) -> Self {
        named.sort();
        named.dedup();
        Self { named }
    }

    /// Each named value as `(capability, dimension, value)`.
    pub fn entries(&self) -> &[(String, String, String)] {
        &self.named
    }

    /// Whether the plan names `value` for `capability`'s `dimension`; an environment variable's name compares as the
    /// host finds variables.
    pub fn names(&self, capability: &str, dimension: &str, value: &str) -> bool {
        self.named.iter().any(|(named_capability, named_dimension, named)| {
            named_capability == capability
                && named_dimension == dimension
                && if dimension == "key" {
                    same_environment_name(named, value)
                } else {
                    named == value
                }
        })
    }
}

/// A grant as the run report shows it: the capability's policy path, then `:` and each dimension, with its value only
/// where the dimension is public. A path, host, executable or any other withheld dimension shows its name alone.
pub fn grant_text(grant: &ScopedGrant) -> String {
    let capability = capability_policy_path(&grant.capability);
    if grant.scope.is_empty() {
        return capability;
    }
    let dimensions = grant
        .scope
        .iter()
        .map(|constraint| {
            let public = ScopeSensitivity::of(&grant.capability, &constraint.dimension) == ScopeSensitivity::Public;
            match (public, &constraint.matcher) {
                (true, ScopeMatch::Exact(value)) => format!("{}={value}", constraint.dimension),
                _ => constraint.dimension.clone(),
            }
        })
        .collect::<Vec<_>>();
    format!("{capability}:{}", dimensions.join(","))
}

/// A byte offset as a stored unsigned integer, without truncation on any host.
fn offset(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[path = "receipts/tests.rs"]
pub(crate) mod tests;
