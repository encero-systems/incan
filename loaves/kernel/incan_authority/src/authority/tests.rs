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
