//! Task-local authority reductions for standard runtime dispatch boundaries (RFC 104, #3535).

use std::future::Future;
use std::path::Path;
use std::sync::OnceLock;

use incan_authority::authority::{
    AuthorityRequest, AuthorityRestrictions, INVOCATION_AUTHORITY_CHANNEL, InvocationAuthority, OperationAuthority,
    ScopedGrant, StaticAuthority, launcher_reserved, resolve_restriction,
};
use incan_lang::errors::ErrorKind;

use crate::directory::program_current_dir;

mod lexical;

pub use lexical::{enter_capability_scope, poll_with_capability_scope};

tokio::task_local! {
    static RESTRICTIONS: AuthorityRestrictions;
}

static INVOCATION: OnceLock<Invocation> = OnceLock::new();

/// The run's authority source and, for a contained launch, the policy value the launcher handed it.
struct Invocation {
    source: StaticAuthority,
    contained: Option<String>,
}

/// Bind the launcher policy once, before the executable enters authored code.
pub fn initialize_invocation() {
    invocation();
}

/// Read the launcher's immutable authority source, or use ordinary observe mode for a standalone executable.
fn invocation() -> &'static StaticAuthority {
    &selected_invocation().source
}

/// Decode the launcher's channel once. A launch is contained under governed mode or a host ceiling.
fn selected_invocation() -> &'static Invocation {
    INVOCATION.get_or_init(|| match std::env::var(INVOCATION_AUTHORITY_CHANNEL) {
        Ok(encoded) => match serde_json::from_str::<InvocationAuthority>(&encoded) {
            Ok(policy) => {
                let contained = policy.contained();
                Invocation {
                    source: policy.into_source(Some(InvocationAuthority::decision_link(&encoded))),
                    contained: contained.then_some(encoded),
                }
            }
            Err(error) => panic!("invalid launcher authority: {error}"),
        },
        Err(std::env::VarError::NotPresent) => Invocation {
            source: StaticAuthority::default(),
            contained: None,
        },
        Err(error) => panic!("cannot read launcher authority: {error}"),
    })
}

/// The environment entry a contained program hands every child it starts: the launcher's channel with this program's
/// own policy value, unchanged, so a child that is an Incan program runs under exactly the parent's policy. `None`
/// outside a contained launch, where a child's environment is the platform's ordinary inheritance.
pub fn contained_child_policy() -> Option<(String, String)> {
    let policy = selected_invocation().contained.as_ref()?;
    Some((INVOCATION_AUTHORITY_CHANNEL.to_owned(), policy.clone()))
}

/// Whether a launcher or test runner sets the environment name `name` for its own use, so no program hands it on.
pub fn launcher_reserved_name(name: &str) -> bool {
    launcher_reserved(name)
}

/// Decide a compiler-projected provider invocation before its code runs. An empty reason denotes acceptance.
pub fn provider_refusal(encoded: &str, scope: &[&str]) -> String {
    let mut request: AuthorityRequest = match serde_json::from_str(encoded) {
        Ok(request) => request,
        Err(error) => panic!("invalid checked provider request: {error}"),
    };
    request.requested_scope.extend(
        scope
            .chunks_exact(2)
            .map(|pair| (pair[0].to_owned(), pair[1].to_owned())),
    );
    authorize(invocation(), &request)
        .denial_reason()
        .map_or_else(String::new, |reason| reason.as_str().to_owned())
}

/// Borrow the exact string carrier native scope projections already hold without moving the provider's input.
pub fn authority_scope_text(value: &String) -> &str {
    value.as_str()
}

/// Bind evaluated source scopes to a checked capability for a standard dispatch boundary.
pub fn restriction_specification(declaration: &str, values: &[&str]) -> String {
    let selected = boundary_restriction(declaration, values);
    match serde_json::to_string(&selected) {
        Ok(value) => value,
        Err(error) => panic!("cannot encode checked capability restriction: {error}"),
    }
}

/// Resolve a restriction at a dispatch boundary. The boundary observes the working directory and hands it to the
/// authority model, so value and lexical limits resolve relative physical scopes from the same observation. A working
/// directory the program cannot observe raises `ValueError`, as a scope that does not resolve does.
fn boundary_restriction(declaration: &str, values: &[&str]) -> ScopedGrant {
    match program_current_dir() {
        Ok(directory) => checked_restriction(declaration, values, &directory),
        Err(error) => invalid_restriction(&error),
    }
}

/// Use the same typed declaration and physical-scope resolution for value and lexical limits, resolving relative
/// physical scopes from the given `directory` only. The declaration is the checker's encoding, so failing to decode it
/// is a compiler fault; a scope value that does not resolve, such as a path that does not exist, raises `ValueError`.
fn checked_restriction(declaration: &str, values: &[&str], directory: &Path) -> ScopedGrant {
    let declaration = match serde_json::from_str(declaration) {
        Ok(declaration) => declaration,
        Err(error) => panic!("invalid checked capability restriction: {error}"),
    };
    match resolve_restriction(declaration, values, directory) {
        Ok(grant) => grant,
        Err(error) => invalid_restriction(&error),
    }
}

/// Raise the language's `ValueError` for a restriction the program cannot resolve, so a caller boundary reports a
/// runtime failure of the program rather than a foreign panic.
#[cold]
#[track_caller]
fn invalid_restriction(error: &dyn std::fmt::Display) -> ! {
    crate::errors::raise_kind_fmt(
        ErrorKind::ValueError,
        format_args!("invalid capability restriction: {error}"),
    )
}

/// A checked capability with the scoped grant a dispatcher may apply as a ceiling for one call.
pub struct Restriction(ScopedGrant);

impl Restriction {
    /// Decode the checked specification carried by the source restriction value.
    pub(crate) fn from_specification(specification: &str) -> Self {
        match serde_json::from_str(specification) {
            Ok(grant) => Self::from_checked_grant(grant),
            Err(error) => panic!("invalid capability restriction: {error}"),
        }
    }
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
    authority.authorize(request, &active_restrictions().unwrap_or_default())
}

/// Capture the current restriction chain at spawn, before the child can run independently.
pub(crate) fn active_restrictions() -> Option<AuthorityRestrictions> {
    lexical::extend(RESTRICTIONS.try_with(AuthorityRestrictions::clone).ok())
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
