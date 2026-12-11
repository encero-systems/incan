//! Task-local authority reductions for standard runtime dispatch boundaries (RFC 104, #3535).

use std::future::Future;

use incan_authority::authority::{
    AuthorityRequest, AuthorityRestrictions, OperationAuthority, ScopedGrant, StaticAuthority,
};

tokio::task_local! {
    static RESTRICTIONS: AuthorityRestrictions;
}

/// A checked capability with the scoped grant a dispatcher may apply as a ceiling for one call.
pub struct Restriction(ScopedGrant);

impl Restriction {
    /// Carry one resolved grant into a call boundary. The grant's identity and scope are supplied by the checker.
    pub fn from_checked_grant(grant: ScopedGrant) -> Self {
        Self(grant)
    }

    /// Apply this ceiling only while the dispatched future is polled, including across suspension.
    pub async fn during<T>(self, call: impl Future<Output = T>) -> T {
        inherit(self.apply(), call).await
    }

    /// Apply this ceiling for the duration of a synchronous call and restore its parent on return or unwind.
    pub fn during_blocking<T>(self, call: impl FnOnce() -> T) -> T {
        inherit_blocking(self.apply(), call)
    }

    /// Extend the current chain with this restriction, sharing the parent's immutable frames.
    fn apply(self) -> AuthorityRestrictions {
        active_restrictions()
            .unwrap_or_default()
            .restrict(std::iter::once(self.0).collect())
    }
}

/// Decide a host operation under the run policy and the limits inherited by the current task.
pub fn authorize(authority: &StaticAuthority, request: &AuthorityRequest) -> OperationAuthority {
    match RESTRICTIONS.try_with(|limits| authority.authorize(request, limits)) {
        Ok(authority) => authority,
        Err(_) => authority.authorize(request, &AuthorityRestrictions::default()),
    }
}

/// Capture the current restriction chain at spawn, before the child can run independently.
pub(crate) fn active_restrictions() -> Option<AuthorityRestrictions> {
    RESTRICTIONS.try_with(AuthorityRestrictions::clone).ok()
}

/// Run a dispatched future with its already selected limits across every poll and cancellation.
pub(crate) async fn inherit<T>(restrictions: AuthorityRestrictions, task: impl Future<Output = T>) -> T {
    RESTRICTIONS.scope(restrictions, task).await
}

/// Run a blocking task with the limits captured by the dispatcher that started it.
pub(crate) fn inherit_blocking<T>(restrictions: AuthorityRestrictions, task: impl FnOnce() -> T) -> T {
    RESTRICTIONS.sync_scope(restrictions, task)
}

#[cfg(test)]
mod tests;
