use super::{
    AuthorityDecisionSource, AuthorityRequest, AuthorityRestrictions, OperationAuthority, ScopeConstraint, ScopeMatch,
    ScopedGrant, StaticAuthority,
};
use crate::{AuthorityDenialReason, AuthorityMode, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

/// The exact declaration identities are shared by all scope and reporting tests.
fn request() -> AuthorityRequest {
    let span = HirSourceSpan::new(0, 0);
    AuthorityRequest {
        capability: CanonicalSymbolId::module_declaration(
            vec!["host".into(), "fs".into()],
            "read",
            SemanticSourceTargetKind::Capability,
            span,
        ),
        operation: CanonicalSymbolId::module_declaration(
            vec!["file".into()],
            "read_text",
            SemanticSourceTargetKind::Function,
            span,
        ),
        request_span: span,
        requested_scope: Vec::new(),
        suggested_grant: "host.fs.read".into(),
    }
}

/// Reporting modes return their operation decision even when the caller can handle the refusal.
#[test]
fn authority_modes_retain_only_requested_evidence() {
    let request = request();
    let limits = AuthorityRestrictions::default();
    let restrictive = limits.restrict(Default::default());
    for (mode, reports) in [
        (AuthorityMode::Permissive, false),
        (AuthorityMode::Observe, true),
        (AuthorityMode::Governed, true),
    ] {
        let authority = StaticAuthority::new(mode, [request.capability.clone()]);
        assert!(
            matches!(authority.authorize(&request, &limits), OperationAuthority::Allowed(fact) if fact.is_some() == reports)
        );
        assert!(
            matches!(authority.authorize(&request, &restrictive), OperationAuthority::Denied {
            reason: AuthorityDenialReason::OutsideRestriction,
            decision,
        } if decision.is_some() == reports)
        );
        let host_limited = authority.with_ceiling([]);
        assert!(
            matches!(host_limited.authorize(&request, &limits), OperationAuthority::Denied {
                reason: AuthorityDenialReason::OutsideCeiling,
                decision,
            } if decision.is_some() == reports)
        );
        let ceiling_only = StaticAuthority::new(mode, []).with_ceiling([request.capability.clone()]);
        assert!(
            matches!(ceiling_only.authorize(&request, &limits), OperationAuthority::Denied {
                reason: AuthorityDenialReason::NotGranted,
                decision,
            } if decision.is_some() == reports)
        );
    }
}

/// Containment sees exactly the reachable scopes, including conflicting and nested alternatives.
#[test]
fn scoped_authority_projects_effective_containment_grants() -> Result<(), Box<dyn std::error::Error>> {
    let mut operation = request();
    let root = std::env::current_exe()?.with_file_name("granted");
    let subdirectory = root.join("nested");
    let sibling = root.with_file_name("other");
    let grant = |matcher| ScopedGrant {
        capability: operation.capability.clone(),
        scope: vec![ScopeConstraint {
            dimension: "path".into(),
            matcher,
        }],
    };
    let file = subdirectory
        .join("file")
        .into_os_string()
        .into_string()
        .map_err(|path| std::io::Error::other(format!("test path {} is not Unicode", path.to_string_lossy())))?;
    let exact_file = grant(ScopeMatch::Exact(file));
    let requested = [grant(ScopeMatch::PathWithin(root.clone()))].into_iter().collect();
    let ceiling = [exact_file.clone(), grant(ScopeMatch::PathWithin(sibling.clone()))]
        .into_iter()
        .collect();
    let authority = StaticAuthority::with_grants(AuthorityMode::Governed, requested).with_scoped_ceiling(ceiling);
    let effective = authority.effective_scoped_grants().collect::<Vec<_>>();
    assert_eq!(effective, [exact_file]);

    let projected = StaticAuthority::with_grants(AuthorityMode::Governed, effective.into_iter().collect());
    for path in [subdirectory.join("file"), subdirectory, root, sibling] {
        operation.requested_scope = vec![("path".into(), path.to_string_lossy().into_owned())];
        assert_eq!(
            authority.decide(&operation).is_allowed(),
            projected.decide(&operation).is_allowed()
        );
    }
    Ok(())
}

/// Match the selected project grant against physical path components and refuse missing attributes.
#[test]
fn scoped_authority_matches_a_directory_grant() -> Result<(), Box<dyn std::error::Error>> {
    let mut operation = request();
    let root = std::env::current_exe()?.with_file_name("granted");
    let grant = ScopedGrant {
        capability: operation.capability.clone(),
        scope: vec![ScopeConstraint {
            dimension: "path".into(),
            matcher: ScopeMatch::PathWithin(root.clone()),
        }],
    };
    let authority = StaticAuthority::with_grants(AuthorityMode::Governed, [grant].into_iter().collect());
    let child = root.join("child");
    operation.requested_scope = vec![("path".into(), child.to_string_lossy().into_owned())];
    assert!(authority.decide(&operation).is_allowed());

    for outside in [root.with_file_name("granted-other"), root.join("../other")] {
        operation.requested_scope[0].1 = outside.to_string_lossy().into_owned();
        assert_eq!(
            authority.decide(&operation).denial_reason(),
            Some(AuthorityDenialReason::OutOfScope)
        );
    }
    operation.requested_scope.clear();
    assert_eq!(
        authority.decide(&operation).denial_reason(),
        Some(AuthorityDenialReason::OutOfScope)
    );
    Ok(())
}

/// A recording-free question gets the answer a decision would, in every mode, under restrictions and ceilings.
#[test]
fn permits_answers_as_a_decision_does() {
    let request = request();
    let limits = AuthorityRestrictions::default();
    let restrictive = limits.restrict(Default::default());
    for mode in AuthorityMode::ALL {
        for authority in [
            StaticAuthority::new(mode, [request.capability.clone()]),
            StaticAuthority::new(mode, []),
            StaticAuthority::new(mode, [request.capability.clone()]).with_ceiling([]),
            StaticAuthority::new(mode, []).with_ceiling([request.capability.clone()]),
        ] {
            for restrictions in [&limits, &restrictive] {
                let decided = authority.authorize(&request, restrictions).denial_reason().is_none();
                assert_eq!(
                    authority.permits(&request, restrictions),
                    decided,
                    "{mode:?} {authority:?}"
                );
            }
        }
    }
}

/// A grant scoped to a key admits that key only, and a request with no key, as for a variable whose name is not
/// Unicode, only under a grant without a key.
#[test]
fn permits_matches_a_key_scope_and_an_unscoped_grant() {
    let mut request = request();
    let limits = AuthorityRestrictions::default();
    let keyed = |key: &str| ScopedGrant {
        capability: request.capability.clone(),
        scope: vec![ScopeConstraint {
            dimension: "key".into(),
            matcher: ScopeMatch::Exact(key.into()),
        }],
    };
    let scoped = StaticAuthority::with_grants(AuthorityMode::Governed, [keyed("NAMED")].into_iter().collect());
    let unscoped = StaticAuthority::new(AuthorityMode::Governed, [request.capability.clone()]);
    request.requested_scope = vec![("key".into(), "NAMED".into())];
    assert!(scoped.permits(&request, &limits));
    request.requested_scope = vec![("key".into(), "OTHER".into())];
    assert!(!scoped.permits(&request, &limits));
    request.requested_scope.clear();
    assert!(!scoped.permits(&request, &limits));
    assert!(unscoped.permits(&request, &limits));
}

/// A policy narrowed by the restrictions in force admits only what both allow, in its grants and its ceiling, and an
/// unrestricted narrowing leaves it as it was.
#[test]
fn a_narrowed_policy_admits_only_the_restricted_scope() -> Result<(), Box<dyn std::error::Error>> {
    let mut operation = request();
    let root = std::env::current_exe()?.with_file_name("granted");
    let within = |path: std::path::PathBuf| ScopedGrant {
        capability: operation.capability.clone(),
        scope: vec![ScopeConstraint {
            dimension: "path".into(),
            matcher: ScopeMatch::PathWithin(path),
        }],
    };
    let policy = super::InvocationAuthority {
        executable_digest: "first".into(),
        mode: AuthorityMode::Governed,
        grants: vec![within(root.clone())],
        ceiling: Some(vec![within(root.clone())]),
    };
    let unrestricted = AuthorityRestrictions::default();
    assert!(unrestricted.is_unrestricted());
    let same = policy.narrowed(&unrestricted);
    assert_eq!(same.grants, policy.grants);
    assert_eq!(same.ceiling, policy.ceiling);
    let restricted = unrestricted.restrict([within(root.join("one"))].into_iter().collect());
    let narrowed = policy.narrowed(&restricted);
    assert_eq!(narrowed.grants, [within(root.join("one"))]);
    assert_eq!(narrowed.ceiling, Some(vec![within(root.join("one"))]));
    let source = narrowed.into_source(None);
    for (path, allowed) in [(root.join("one/file"), true), (root.join("two/file"), false)] {
        operation.requested_scope = vec![("path".into(), path.to_string_lossy().into_owned())];
        assert_eq!(source.decide(&operation).is_allowed(), allowed, "{}", path.display());
    }
    Ok(())
}

/// A grant of `path` and everything below it, for the narrowing tests.
fn within(capability: &CanonicalSymbolId, path: std::path::PathBuf) -> ScopedGrant {
    ScopedGrant {
        capability: capability.clone(),
        scope: vec![ScopeConstraint {
            dimension: "path".into(),
            matcher: ScopeMatch::PathWithin(path),
        }],
    }
}

/// Decide a read of each path under `policy` with no restriction of the child's own, as the child starts.
fn child_reads(policy: &super::InvocationAuthority, paths: &[std::path::PathBuf]) -> Vec<bool> {
    let mut operation = request();
    let source = policy.clone().into_source(None);
    paths
        .iter()
        .map(|path| {
            operation.requested_scope = vec![("path".into(), path.to_string_lossy().into_owned())];
            source
                .authorize(&operation, &AuthorityRestrictions::default())
                .denial_reason()
                .is_none()
        })
        .collect()
}

/// Nested restrictions narrow the child to what all of them admit, whichever is inner, and an empty restriction
/// leaves the child nothing.
#[test]
fn nested_restrictions_narrow_the_child_to_their_intersection() -> Result<(), Box<dyn std::error::Error>> {
    let capability = request().capability;
    let root = std::env::current_exe()?.with_file_name("granted");
    let policy = super::InvocationAuthority {
        executable_digest: "first".into(),
        mode: AuthorityMode::Governed,
        grants: vec![within(&capability, root.clone())],
        ceiling: None,
    };
    let outer =
        AuthorityRestrictions::default().restrict([within(&capability, root.join("one"))].into_iter().collect());
    let inner = outer.restrict([within(&capability, root.join("one/two"))].into_iter().collect());
    let wider_inner = AuthorityRestrictions::default()
        .restrict([within(&capability, root.join("one/two"))].into_iter().collect())
        .restrict([within(&capability, root.join("one"))].into_iter().collect());
    let paths = [root.join("one/two/file"), root.join("one/file"), root.join("other")];
    for restrictions in [&inner, &wider_inner] {
        assert_eq!(
            child_reads(&policy.narrowed(restrictions), &paths),
            [true, false, false]
        );
    }
    let empty = outer.restrict(Default::default());
    assert_eq!(child_reads(&policy.narrowed(&empty), &paths), [false, false, false]);
    Ok(())
}

/// In `observe` and `permissive`, a restriction binds the child as it binds the parent: with no ceiling the child
/// may do exactly what the restriction admits, and with a ceiling it may do what the ceiling, its grants and the
/// restriction all admit.
#[test]
fn a_restriction_binds_the_child_in_every_mode() -> Result<(), Box<dyn std::error::Error>> {
    let capability = request().capability;
    let root = std::env::current_exe()?.with_file_name("granted");
    let restricted =
        AuthorityRestrictions::default().restrict([within(&capability, root.join("one"))].into_iter().collect());
    let paths = [root.join("one/file"), root.join("two/file")];
    for mode in [AuthorityMode::Observe, AuthorityMode::Permissive] {
        let open = super::InvocationAuthority {
            executable_digest: "first".into(),
            mode,
            grants: Vec::new(),
            ceiling: None,
        };
        assert_eq!(child_reads(&open, &paths), [true, true], "{mode:?}");
        assert_eq!(
            child_reads(&open.narrowed(&restricted), &paths),
            [true, false],
            "{mode:?}"
        );
        let ceiled = super::InvocationAuthority {
            grants: vec![within(&capability, root.clone())],
            ceiling: Some(vec![within(&capability, root.clone())]),
            ..open
        };
        assert_eq!(child_reads(&ceiled, &paths), [true, true], "{mode:?}");
        assert_eq!(
            child_reads(&ceiled.narrowed(&restricted), &paths),
            [true, false],
            "{mode:?}"
        );
    }
    Ok(())
}

/// The host's own capability for reading the environment.
fn environment_read() -> CanonicalSymbolId {
    let module_path: Vec<String> = vec!["runtime".into(), "host".into(), "env".into()];
    let mut identity = CanonicalSymbolId::module_declaration(
        module_path.clone(),
        "read",
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(0, 0),
    );
    identity.origin = crate::SymbolOrigin::Package {
        library: incan_lang::lang::stdlib::HOST_AUTHORITY_PACKAGE.into(),
        module_path,
    };
    identity
}

/// A grant for an environment key covers every spelling the host finds the same variable under: on Windows every case
/// of its name, on Unix the exact name alone. Other dimensions and other capabilities stay exact on every host.
#[test]
fn an_environment_key_grant_covers_the_names_the_host_finds_it_under() {
    let limits = AuthorityRestrictions::default();
    let keyed = |capability: &CanonicalSymbolId, key: &str| ScopedGrant {
        capability: capability.clone(),
        scope: vec![ScopeConstraint {
            dimension: "key".into(),
            matcher: ScopeMatch::Exact(key.into()),
        }],
    };
    let asked = |capability: &CanonicalSymbolId, key: &str| {
        let mut request = request();
        request.capability = capability.clone();
        request.requested_scope = vec![("key".into(), key.into())];
        request
    };
    let environment = environment_read();
    assert_eq!(
        super::host_capability(&environment),
        Some(incan_lang::lang::stdlib::HostCapability::EnvironmentRead)
    );
    let granted = StaticAuthority::with_grants(
        AuthorityMode::Governed,
        [keyed(&environment, "PATH")].into_iter().collect(),
    );
    assert!(granted.permits(&asked(&environment, "PATH"), &limits));
    assert_eq!(granted.permits(&asked(&environment, "Path"), &limits), cfg!(windows));
    assert!(!granted.permits(&asked(&environment, "PATHS"), &limits));
    let other = request().capability;
    let exact = StaticAuthority::with_grants(AuthorityMode::Governed, [keyed(&other, "PATH")].into_iter().collect());
    assert!(!exact.permits(&asked(&other, "Path"), &limits));
}

/// A ceiling and a grant that name one variable in two spellings meet on Windows, where they are one variable, and
/// not on Unix.
#[test]
fn an_environment_key_ceiling_meets_its_grant_as_the_host_names_it() {
    let environment = environment_read();
    let keyed = |key: &str| ScopedGrant {
        capability: environment.clone(),
        scope: vec![ScopeConstraint {
            dimension: "key".into(),
            matcher: ScopeMatch::Exact(key.into()),
        }],
    };
    let requested: super::AuthorityGrantSet = [keyed("Path")].into_iter().collect();
    let ceiling: super::AuthorityGrantSet = [keyed("PATH")].into_iter().collect();
    let met: Vec<ScopedGrant> = requested.intersect(Some(&ceiling)).collect();
    // The grant's own spelling stays, by which the launcher names the variable.
    let kept = if cfg!(windows) { vec![keyed("Path")] } else { Vec::new() };
    assert_eq!(met, kept);
}
