//! Task-local authority reductions for standard runtime dispatch boundaries (RFC 104, #3535).

use std::ffi::OsString;
use std::future::Future;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use incan_authority::CanonicalSymbolId;
use incan_authority::authority::{
    AuthorityRequest, AuthorityRestrictions, INVOCATION_AUTHORITY_CHANNEL, InvocationAuthority, OperationAuthority,
    ScopedGrant, StaticAuthority, launcher_reserved, resolve_restriction,
};
use incan_lang::errors::ErrorKind;
use incan_lang::lang::stdlib::HostCapability;

use crate::directory::program_current_dir;

mod lexical;
mod receipts;

pub use incan_authority::authority::{RECEIPT_DESCRIPTOR_CHANNEL, RUN_EVIDENCE_CHANNEL, ReceiptDescriptor};
pub use lexical::{enter_capability_scope, poll_with_capability_scope};

tokio::task_local! {
    static RESTRICTIONS: AuthorityRestrictions;
}

static INVOCATION: OnceLock<Invocation> = OnceLock::new();

/// The run's authority source, the policy it decides by with the exact value the launcher handed it, if one did, and
/// whether the launch is contained.
struct Invocation {
    source: StaticAuthority,
    policy: InvocationAuthority,
    encoded: Option<String>,
    contained: bool,
}

/// Bind the launcher policy once, before the executable enters authored code.
pub fn initialize_invocation() {
    invocation();
}

/// Read the launcher's immutable authority source, or use ordinary observe mode for a standalone executable.
fn invocation() -> &'static StaticAuthority {
    &selected_invocation().source
}

/// Decode the launcher's channel once, and adopt the receipt pipe the launcher handed, if any. A launch is
/// contained under governed mode or a host ceiling.
fn selected_invocation() -> &'static Invocation {
    INVOCATION.get_or_init(|| {
        let selected = launcher_invocation();
        receipts::adopt(&selected.source);
        selected
    })
}

/// The invocation the launcher's channel names, or a standalone one when there is none.
fn launcher_invocation() -> Invocation {
    match std::env::var(INVOCATION_AUTHORITY_CHANNEL) {
        Ok(encoded) => match InvocationAuthority::decode(&encoded) {
            Ok(policy) => Invocation {
                source: policy
                    .clone()
                    .into_source(Some(InvocationAuthority::decision_link(&encoded))),
                contained: policy.contained(),
                policy,
                encoded: Some(encoded),
            },
            Err(error) => panic!("{error}"),
        },
        Err(std::env::VarError::NotPresent) => Invocation {
            source: StaticAuthority::default(),
            policy: InvocationAuthority::standalone(),
            encoded: None,
            contained: false,
        },
        Err(error) => panic!("cannot read launcher authority: {error}"),
    }
}

/// Give `command` the environment a child of this program receives, and report whether it did. Outside a contained
/// launch and with no restriction in force it does nothing, and the child's environment is the platform's ordinary
/// inheritance.
///
/// Otherwise the child starts from an empty environment and receives this program's variables that its policy and the
/// restrictions in force let it read, without the names the launcher reserves, and the launcher's channel with this
/// program's policy narrowed by those restrictions: unchanged, byte for byte, when none is in force. A child that is an
/// Incan program therefore runs within exactly what its parent may do at the call, in every mode, as RFC 104's limits
/// do. The policy is asked without recording a decision, so selecting the child's variables is none of the program's
/// decisions. Names and values are the host's own strings: a name that is not Unicode passes only under a grant
/// without a key, as no key grant can name it. On Windows the child also receives `SystemRoot`, which no policy
/// decides: a program there cannot open a socket without it, and some cannot start, and it only names the folder the
/// system is installed in. Nothing selected is handed back to the caller: the values and the
/// policy go into the command alone.
pub fn prepare_contained_child(command: &mut Command) -> bool {
    let restrictions = active_restrictions().unwrap_or_default();
    prepare_child(selected_invocation(), &restrictions, command, std::env::vars_os())
}

/// Kept until the base toolchain is built from a tree whose std.system no longer imports this; then removed. A relink
/// builds the seed toolchain's own `std.process`, which imports it, against this crate. Returns the launcher's channel
/// with the policy value [`prepare_contained_child`] hands a child now, or `None` when it would leave the child's
/// environment alone.
pub fn contained_child_policy() -> Option<(String, String)> {
    let mut command = Command::new("");
    if !prepare_contained_child(&mut command) {
        return None;
    }
    let (_, value) = command
        .get_envs()
        .find(|(name, _)| *name == std::ffi::OsStr::new(INVOCATION_AUTHORITY_CHANNEL))?;
    let value = value?.to_str()?.to_owned();
    Some((INVOCATION_AUTHORITY_CHANNEL.to_owned(), value))
}

/// The policy value [`prepare_contained_child`] hands a child of this program now, which a launcher in this program
/// bounds the policies it selects by, or `None` when the program runs uncontained and unrestricted and a child's
/// environment is left alone. A prepared child without the channel, or with a value that is not Unicode, is an error:
/// neither ever means that nothing bounds the child.
pub fn launcher_policy() -> Result<Option<String>, String> {
    let mut command = Command::new("");
    if !prepare_contained_child(&mut command) {
        return Ok(None);
    }
    let value = command
        .get_envs()
        .find(|(name, _)| *name == std::ffi::OsStr::new(INVOCATION_AUTHORITY_CHANNEL))
        .and_then(|(_, value)| value)
        .ok_or_else(|| format!("a child of this program would receive no {INVOCATION_AUTHORITY_CHANNEL}"))?;
    let text = value
        .to_str()
        .ok_or_else(|| format!("the {INVOCATION_AUTHORITY_CHANNEL} a child of this program receives is not Unicode"))?;
    Ok(Some(text.to_owned()))
}

/// Kept until the base toolchain is built from a tree whose std.system no longer imports this; then removed. A relink
/// builds the seed toolchain's own `std.process`, which imports it, against this crate. Returns whether the launcher or
/// test runner reserves the environment name `name`, by the rule [`prepare_contained_child`] applies.
pub fn launcher_reserved_name(name: &str) -> bool {
    launcher_reserved(name)
}

/// Prepare `command` as [`prepare_contained_child`] does, for the program `selected` under `restrictions`, with
/// `variables` as the program's environment. Returns whether it changed the command. With no restriction in force the
/// child gets the launcher's value unchanged; otherwise the policy is narrowed and encoded, and a source of the
/// narrowed policy is built only when this program's own names no environment capability.
fn prepare_child(
    selected: &Invocation,
    restrictions: &AuthorityRestrictions,
    command: &mut Command,
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> bool {
    if !selected.contained && restrictions.is_unrestricted() {
        return false;
    }
    let (child, narrowed) = match (&selected.encoded, restrictions.is_unrestricted()) {
        (Some(encoded), true) => (encoded.clone(), None),
        _ => {
            let narrowed = selected.policy.narrowed(restrictions);
            match serde_json::to_string(&narrowed) {
                Ok(value) => (value, Some(narrowed)),
                Err(error) => panic!("cannot encode a child's launcher authority: {error}"),
            }
        }
    };
    let identity = selected
        .source
        .host_identity(HostCapability::EnvironmentRead)
        .cloned()
        .or_else(|| {
            narrowed.and_then(|policy| {
                policy
                    .into_source(None)
                    .host_identity(HostCapability::EnvironmentRead)
                    .cloned()
            })
        });
    command.env_clear();
    for (name, value) in variables {
        let readable = identity
            .as_ref()
            .is_some_and(|capability| readable_variable(&selected.source, capability, &name, restrictions));
        if readable || cfg!(windows) && name.eq_ignore_ascii_case("SystemRoot") {
            command.env(name, value);
        }
    }
    command.env(INVOCATION_AUTHORITY_CHANNEL, child);
    true
}

/// Whether this program may read its variable `name` under `restrictions`, asked without recording a decision.
fn readable_variable(
    source: &StaticAuthority,
    capability: &CanonicalSymbolId,
    name: &OsString,
    restrictions: &AuthorityRestrictions,
) -> bool {
    let text = name.to_str();
    if text.is_some_and(launcher_reserved) {
        return false;
    }
    let request = AuthorityRequest {
        capability: capability.clone(),
        operation: capability.clone(),
        request_span: incan_authority::HirSourceSpan::new(0, 0),
        requested_scope: text
            .map(|key| vec![("key".to_owned(), key.to_owned())])
            .unwrap_or_default(),
        suggested_grant: String::new(),
    };
    source.permits(&request, restrictions)
}

/// Decide a compiler-projected provider invocation before its code runs. An empty reason denotes acceptance. A
/// reporting mode's decision, allowed or refused, becomes the operation's receipt when the run keeps them.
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
    receipts::settle(authorize(invocation(), &request)).map_or_else(String::new, |reason| reason.as_str().to_owned())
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
