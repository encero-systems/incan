use incan_authority::authority::{
    AuthorityRequest, CapabilityGrantDeclaration, ScopeConstraint, ScopeMatch, ScopeValueKind, ScopedGrant,
    StaticAuthority,
};
use incan_authority::{
    AuthorityDenialReason, AuthorityMode, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind,
};
use tokio::sync::oneshot;

use super::{Restriction, authorize, checked_restriction};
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
