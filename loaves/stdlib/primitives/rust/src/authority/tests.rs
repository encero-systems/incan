use std::ffi::OsString;
use std::process::Command;

use incan_authority::authority::{
    AuthorityRequest, AuthorityRestrictions, CapabilityGrantDeclaration, INVOCATION_AUTHORITY_CHANNEL,
    InvocationAuthority, ScopeConstraint, ScopeMatch, ScopeValueKind, ScopedGrant, StaticAuthority,
};
use incan_authority::{
    AuthorityDenialReason, AuthorityMode, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin,
};
use tokio::sync::oneshot;

use super::{Invocation, Restriction, authorize, checked_restriction, prepare_child};
use crate::errors::caller::{self, CallerErrorKind, CallerSite};
use crate::task::{spawn, spawn_blocking, yield_now};

/// A checked environment operation whose key is the publisher's actual scope attribute.
fn read(key: &str) -> AuthorityRequest {
    let span = HirSourceSpan::new(0, 0);
    AuthorityRequest {
        capability: CanonicalSymbolId::module_declaration(
            vec!["host".into(), "env".into()],
            "read",
            SemanticSourceTargetKind::Capability,
            span,
        ),
        operation: CanonicalSymbolId::module_declaration(
            vec!["environ".into()],
            "get",
            SemanticSourceTargetKind::Function,
            span,
        ),
        request_span: span,
        requested_scope: vec![("key".into(), key.into())],
        suggested_grant: "host.env.read".into(),
    }
}

/// Derive a one-key limit with the same declaration identity as the operation.
fn restrict(key: &str) -> Restriction {
    Restriction::from_checked_grant(ScopedGrant {
        capability: read(key).capability,
        scope: vec![ScopeConstraint {
            dimension: "key".into(),
            matcher: ScopeMatch::Exact(key.into()),
        }],
    })
}

/// Preserve the limit while a task yields control to the executor.
#[tokio::test]
async fn restrict_survives_await() {
    let authority = StaticAuthority::default();
    restrict("ALLOWED")
        .during(async {
            yield_now().await;
            assert_eq!(authorize(&authority, &read("ALLOWED")).denial_reason(), None);
            assert_eq!(
                authorize(&authority, &read("OTHER")).denial_reason(),
                Some(AuthorityDenialReason::OutsideRestriction),
            );
        })
        .await;
}

/// A child inherits the limit even when its parent returns before the child can use it.
#[tokio::test]
async fn restrict_inherited_by_spawned_task() -> Result<(), Box<dyn std::error::Error>> {
    let (release, wait) = oneshot::channel();
    let child = restrict("ALLOWED")
        .during(async {
            spawn(async move {
                wait.await?;
                let blocking = spawn_blocking(|| authorize(&StaticAuthority::default(), &read("OTHER")));
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                    authorize(&StaticAuthority::default(), &read("OTHER")),
                    blocking.await?,
                ))
            })
        })
        .await;
    release
        .send(())
        .map_err(|()| std::io::Error::other("child ended before release"))?;
    let (async_decision, blocking_decision) = child.await?.map_err(std::io::Error::other)?;
    assert_eq!(
        async_decision.denial_reason(),
        Some(AuthorityDenialReason::OutsideRestriction)
    );
    assert_eq!(
        blocking_decision.denial_reason(),
        Some(AuthorityDenialReason::OutsideRestriction)
    );
    Ok(())
}

/// Nested limits intersect in every mode, even when both scoped values are in the run grant.
#[test]
fn nested_restrict_never_widens() {
    for mode in [
        AuthorityMode::Permissive,
        AuthorityMode::Observe,
        AuthorityMode::Governed,
    ] {
        let authority = StaticAuthority::new(mode, [read("OUTER").capability]);
        restrict("OUTER").during_blocking(|| {
            restrict("INNER").during_blocking(|| {
                for key in ["OUTER", "INNER"] {
                    assert_eq!(
                        authorize(&authority, &read(key)).denial_reason(),
                        Some(AuthorityDenialReason::OutsideRestriction),
                    );
                }
            });
            assert_eq!(authorize(&authority, &read("OUTER")).denial_reason(), None);
        });
    }
}

/// A caller sees its original limits again when its boundary's future returns.
#[tokio::test]
async fn restriction_ends_with_its_boundary() {
    let authority = StaticAuthority::default();
    let request = read("OTHER");
    let inside = restrict("ALLOWED")
        .during(async { authorize(&authority, &request) })
        .await;
    assert_eq!(inside.denial_reason(), Some(AuthorityDenialReason::OutsideRestriction));
    assert_eq!(authorize(&authority, &request).denial_reason(), None);
}

/// A path restriction resolves its relative scope from the directory its caller observed, never from the process's.
#[test]
fn restriction_resolves_from_the_given_directory() -> Result<(), Box<dyn std::error::Error>> {
    let root = incan_stdlib_tempfile::tempdir()?;
    let granted = root.path().join("granted");
    std::fs::create_dir(&granted)?;
    let identity = read("UNUSED").capability;
    let declaration = serde_json::to_string(&CapabilityGrantDeclaration {
        identity: identity.clone(),
        scope: [("path".to_owned(), ScopeValueKind::PhysicalPath)]
            .into_iter()
            .collect(),
    })?;
    let grant = checked_restriction(&declaration, &["path", "granted"], root.path());
    assert_eq!(grant.capability, identity);
    let [constraint] = grant.scope.as_slice() else {
        return Err("the restriction has another scope than its one path".into());
    };
    assert_eq!(constraint.dimension, "path");
    // The scope keeps the physical spelling grants use, which on Windows has no verbatim prefix, so the folder is
    // compared rather than its text.
    let ScopeMatch::PathWithin(scope) = &constraint.matcher else {
        return Err("the path scope is not a folder".into());
    };
    assert!(scope.is_absolute());
    assert_eq!(scope.canonicalize()?, granted.canonicalize()?);
    assert_ne!(crate::directory::program_current_dir()?, root.path().canonicalize()?);
    Ok(())
}

/// A scope value that does not resolve raises the language's `ValueError`, which a caller boundary reports as a runtime
/// failure of the program rather than as a foreign panic.
#[test]
fn an_unresolved_scope_raises_a_value_error() -> Result<(), Box<dyn std::error::Error>> {
    const SITE: CallerSite = CallerSite {
        package: "authority",
        export: "restrict",
        path: "authority::restrict",
        function: "restrict",
        source: "",
        receipt: "",
    };
    let root = incan_stdlib_tempfile::tempdir()?;
    let declaration = serde_json::to_string(&CapabilityGrantDeclaration {
        identity: read("UNUSED").capability,
        scope: [("path".to_owned(), ScopeValueKind::PhysicalPath)]
            .into_iter()
            .collect(),
    })?;
    let refusal = caller::call(SITE, || {
        checked_restriction(&declaration, &["path", "missing"], root.path())
    })
    .err()
    .ok_or("a path scope that does not exist was granted")?;
    assert_eq!(refusal.kind, CallerErrorKind::Runtime, "{}", refusal.message);
    assert!(
        refusal
            .message
            .starts_with("ValueError: invalid capability restriction: "),
        "{}",
        refusal.message
    );
    Ok(())
}

/// The identity of a bundled host capability, in the package domain the standard library declares it in.
fn host(group: &str, operation: &str) -> CanonicalSymbolId {
    let module = vec!["runtime".to_owned(), "host".to_owned(), group.to_owned()];
    let mut identity = CanonicalSymbolId::module_declaration(
        module.clone(),
        operation,
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(0, 0),
    );
    identity.origin = SymbolOrigin::Package {
        library: "std/primitives".into(),
        module_path: module,
    };
    identity
}

/// A program with `policy`, as the runtime binds it at start: with the launcher's encoded value when `launched`.
fn program(policy: InvocationAuthority, launched: bool) -> Result<Invocation, serde_json::Error> {
    let encoded = serde_json::to_string(&policy)?;
    Ok(Invocation {
        source: policy.clone().into_source(None),
        contained: policy.contained(),
        encoded: launched.then_some(encoded),
        policy,
    })
}

/// The variables a prepared command sets, the launcher's channel included.
fn child_environment(command: &Command) -> Vec<(OsString, OsString)> {
    command
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_os_string(), value?.to_os_string())))
        .collect()
}

/// A contained program's child receives a variable whose name is not Unicode only under a grant without a key, and
/// never a name the launcher reserves.
#[test]
fn a_name_that_is_not_unicode_reaches_a_child_only_under_a_grant_without_a_key()
-> Result<(), Box<dyn std::error::Error>> {
    #[cfg(unix)]
    let raw: OsString = std::os::unix::ffi::OsStringExt::from_vec(b"INCAN_\xffNAME".to_vec());
    // Half of a UTF-16 pair, which a Windows name may hold and Unicode text may not.
    #[cfg(windows)]
    let raw: OsString = {
        let units: Vec<u16> = "INCAN_"
            .encode_utf16()
            .chain([0xD800])
            .chain("NAME".encode_utf16())
            .collect();
        std::os::windows::ffi::OsStringExt::from_wide(&units)
    };
    assert!(raw.to_str().is_none());
    let variables = || {
        vec![
            (raw.clone(), OsString::from("raw")),
            (OsString::from("PLAIN"), OsString::from("plain")),
            (OsString::from("INCAN_TEST_CASES"), OsString::from("reserved")),
        ]
    };
    let unscoped = ScopedGrant {
        capability: host("env", "read"),
        scope: Vec::new(),
    };
    let keyed = ScopedGrant {
        capability: host("env", "read"),
        scope: vec![ScopeConstraint {
            dimension: "key".into(),
            matcher: ScopeMatch::Exact("PLAIN".into()),
        }],
    };
    for (grant, expected) in [
        (unscoped, vec![raw.clone(), "PLAIN".into()]),
        (keyed, vec!["PLAIN".into()]),
    ] {
        let selected = program(
            InvocationAuthority {
                executable_digest: "first".into(),
                mode: AuthorityMode::Governed,
                grants: vec![grant],
                ceiling: None,
            },
            true,
        )?;
        let mut command = Command::new("/usr/bin/env");
        assert!(prepare_child(
            &selected,
            &AuthorityRestrictions::default(),
            &mut command,
            variables()
        ));
        let names: Vec<OsString> = child_environment(&command)
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| name != INVOCATION_AUTHORITY_CHANNEL)
            .collect();
        assert_eq!(names, expected);
    }
    Ok(())
}

/// A program outside containment that starts a child under a restriction hands it the narrowed policy and none of
/// its variables: the restriction admits only starting a program, so the child may read no variable and the clock is
/// outside its ceiling.
#[test]
fn an_uncontained_program_under_a_restriction_gives_its_child_the_narrowed_policy()
-> Result<(), Box<dyn std::error::Error>> {
    let spawn = ScopedGrant {
        capability: host("process", "spawn"),
        scope: Vec::new(),
    };
    let restrictions = AuthorityRestrictions::default().restrict(std::iter::once(spawn.clone()).collect());
    for launched in [false, true] {
        let selected = program(InvocationAuthority::standalone(), launched)?;
        assert!(!selected.contained);
        let mut command = Command::new("/usr/bin/env");
        let variables = vec![(OsString::from("INCAN_HELD"), OsString::from("held"))];
        assert!(prepare_child(&selected, &restrictions, &mut command, variables));
        let environment = child_environment(&command);
        assert_eq!(environment.len(), 1, "{environment:?}");
        assert_eq!(environment[0].0, INVOCATION_AUTHORITY_CHANNEL);
        let policy: InvocationAuthority = serde_json::from_str(environment[0].1.to_str().ok_or("not Unicode")?)?;
        assert_eq!(policy.grants, vec![spawn.clone()]);
        assert_eq!(policy.ceiling, Some(vec![spawn.clone()]));
        assert!(policy.contained(), "the child's policy has no ceiling");
    }
    Ok(())
}

/// A child that may read no variable still receives `SystemRoot` on Windows, whatever the case of the name, and no
/// other. Elsewhere the name is one like any other.
#[test]
fn a_contained_child_on_windows_receives_the_system_root() -> Result<(), Box<dyn std::error::Error>> {
    let selected = program(
        InvocationAuthority {
            executable_digest: "first".into(),
            mode: AuthorityMode::Governed,
            grants: Vec::new(),
            ceiling: None,
        },
        true,
    )?;
    let mut command = Command::new("child");
    let variables = ["systemroot", "SystemRootOther"].map(|name| (OsString::from(name), OsString::from("held")));
    assert!(prepare_child(
        &selected,
        &AuthorityRestrictions::default(),
        &mut command,
        variables
    ));
    let received = child_environment(&command);
    let held: Vec<&OsString> = received
        .iter()
        .map(|(name, _)| name)
        .filter(|name| *name != INVOCATION_AUTHORITY_CHANNEL)
        .collect();
    assert_eq!(held.is_empty(), cfg!(not(windows)), "{held:?}");
    assert_eq!(held.len(), usize::from(cfg!(windows)));
    Ok(())
}

/// A program outside containment with no restriction in force leaves its child's command alone: the child inherits
/// as any process does.
#[test]
fn an_uncontained_program_without_a_restriction_leaves_its_child_alone() -> Result<(), Box<dyn std::error::Error>> {
    let selected = program(InvocationAuthority::standalone(), true)?;
    let mut command = Command::new("/usr/bin/env");
    let variables = vec![(OsString::from("INCAN_HELD"), OsString::from("held"))];
    assert!(!prepare_child(
        &selected,
        &AuthorityRestrictions::default(),
        &mut command,
        variables
    ));
    assert_eq!(command.get_envs().count(), 0);
    Ok(())
}
