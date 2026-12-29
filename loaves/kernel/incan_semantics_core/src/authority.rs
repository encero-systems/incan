//! Shared runtime authority decisions and grant matching.

pub use incan_authority::authority::{
    AUTHORITY_CATALOG_SUFFIX, AUTHORITY_CEILING_FILE, AuthorityDecisionSource, AuthorityGrantSet, AuthorityRequest,
    AuthorityRestrictions, CapabilityGrantDeclaration, GrantCatalog, GrantPolicyError, INVOCATION_AUTHORITY_CHANNEL,
    InvocationAuthority, LaunchAuthority, OperationAuthority, ScopeConstraint, ScopeMatch, ScopeValueKind, ScopedGrant,
    StaticAuthority, TEST_CASES_CHANNEL, UNQUALIFIED_CAPABILITY_CODE, capability_policy_path, host_capability,
    prepare_launch_authority, resolve_restriction,
};

#[cfg(test)]
mod tests {
    use super::{
        AuthorityDecisionSource, AuthorityRequest, AuthorityRestrictions, ScopeConstraint, ScopeMatch, ScopedGrant,
        StaticAuthority,
    };
    use crate::test_rows::{MutRow, run_mut_rows};
    use crate::{AuthorityDenialReason, AuthorityMode, CanonicalSymbolId, SemanticSourceTargetKind};

    /// Build a request for `host.http.request` made by `app.billing.charge`.
    fn request() -> AuthorityRequest {
        AuthorityRequest {
            capability: CanonicalSymbolId::module_declaration(
                vec!["host".to_string(), "http".to_string()],
                "request",
                SemanticSourceTargetKind::Capability,
                crate::HirSourceSpan::new(10, 20),
            ),
            operation: CanonicalSymbolId::module_declaration(
                vec!["app".to_string(), "billing".to_string()],
                "charge",
                SemanticSourceTargetKind::Function,
                crate::HirSourceSpan::new(80, 96),
            ),
            request_span: crate::HirSourceSpan::new(120, 140),
            requested_scope: vec![("host".to_string(), "api.example.com".to_string())],
            suggested_grant: "host.http.request".to_string(),
        }
    }

    /// A permissive run never denies, so a consumer needs no grant set to run locally.
    #[test]
    fn a_permissive_run_allows_an_ungranted_capability() {
        let authority = StaticAuthority::new(AuthorityMode::Permissive, Vec::new());

        let decision = authority.decide(&request());

        assert!(decision.is_allowed());
        assert_eq!(decision.mode, AuthorityMode::Permissive);
    }

    /// Ordinary development observes authority use unless an invoking project selects another mode.
    #[test]
    fn the_default_authority_source_observes_an_ungranted_capability() {
        let authority = StaticAuthority::default();

        let decision = authority.decide(&request());

        assert!(decision.is_allowed());
        assert_eq!(decision.mode, AuthorityMode::Observe);
        assert!(decision.grant.effective_grants.is_empty());
        assert_eq!(decision.grant.ceiling, None);
    }

    /// A governed run denies what was never granted, and says so in a way a consumer can branch on.
    #[test]
    fn a_governed_run_denies_a_capability_that_was_never_granted() {
        let authority = StaticAuthority::new(AuthorityMode::Governed, Vec::new());

        let decision = authority.decide(&request());

        assert!(!decision.is_allowed());
        assert_eq!(decision.denial_reason(), Some(AuthorityDenialReason::NotGranted));
        assert_eq!(decision.provenance.suggested_grant, "host.http.request");
    }

    /// A diagnostic suggestion is never an authority key: only the request capability identity can be granted.
    #[test]
    fn a_governed_run_rejects_a_capability_that_only_borrows_an_allowed_diagnostic_spelling() {
        let mut mismatched = request();
        let granted = mismatched.capability.clone();
        mismatched.capability = CanonicalSymbolId::module_declaration(
            vec!["host".to_string(), "fs".to_string()],
            "read",
            SemanticSourceTargetKind::Capability,
            crate::HirSourceSpan::new(30, 40),
        );
        let authority = StaticAuthority::new(AuthorityMode::Governed, [granted]);

        let decision = authority.decide(&mismatched);

        assert!(!decision.is_allowed());
        assert_eq!(decision.denial_reason(), Some(AuthorityDenialReason::NotGranted));
        assert_eq!(decision.provenance.suggested_grant, "host.http.request");
    }

    #[test]
    fn authority_request_cases() {
        run_mut_rows(AUTHORITY_REQUEST_CASES, request);
    }

    /// Resolve a test grant against the request's declared `host` dimension.
    fn host_grant(request: &AuthorityRequest, host: &str) -> ScopedGrant {
        ScopedGrant {
            capability: request.capability.clone(),
            scope: vec![ScopeConstraint {
                dimension: "host".into(),
                matcher: ScopeMatch::Exact(host.into()),
            }],
        }
    }

    /// A ceiling constrains the actual attribute even when the invocation grants the whole capability.
    #[test]
    fn scoped_authority_intersects_the_host_ceiling() {
        let mut operation = request();
        let authority = StaticAuthority::new(AuthorityMode::Governed, [operation.capability.clone()])
            .with_scoped_ceiling([host_grant(&operation, "api.example.com")].into_iter().collect());
        assert!(authority.decide(&operation).is_allowed());
        assert_eq!(
            authority.effective_scoped_grants().collect::<Vec<_>>(),
            [host_grant(&operation, "api.example.com")],
        );

        operation.requested_scope.clear();
        assert_eq!(
            authority.decide(&operation).denial_reason(),
            Some(AuthorityDenialReason::OutsideCeiling)
        );
    }

    /// A nested scope cannot recover authority its parent excluded, including in relaxed modes.
    #[test]
    fn scoped_authority_restrictions_intersect_in_every_mode() {
        let operation = request();
        let parent = AuthorityRestrictions::default()
            .restrict([host_grant(&operation, "other.example.com")].into_iter().collect());
        let child = parent.restrict([host_grant(&operation, "api.example.com")].into_iter().collect());
        drop(parent);

        for mode in [
            AuthorityMode::Observe,
            AuthorityMode::Permissive,
            AuthorityMode::Governed,
        ] {
            let authority = StaticAuthority::new(mode, [operation.capability.clone()]);
            assert!(authority.decide(&operation).is_allowed());
            assert_eq!(
                authority.within(&child).decide(&operation).denial_reason(),
                Some(AuthorityDenialReason::OutsideRestriction)
            );
        }
    }

    const AUTHORITY_REQUEST_CASES: &[MutRow<AuthorityRequest, String>] = &[
        // A governed run allows what was granted, and preserves the requested scope on the decision.
        MutRow {
            name: "a_governed_run_allows_a_granted_capability_and_keeps_its_scope",
            check: |request| {
                let authority = StaticAuthority::new(AuthorityMode::Governed, [request.capability.clone()]);

                let decision = authority.decide(&request);

                assert!(decision.is_allowed());
                assert_eq!(
                    decision.grant.requested_scope,
                    vec![("host".to_string(), "api.example.com".to_string())],
                );
                Ok(())
            },
        },
        // A ceiling bounds the grant by intersection: requesting more than the ceiling allows yields less, never more.
        MutRow {
            name: "a_ceiling_denies_a_grant_the_invocation_requested_but_the_host_did_not_permit",
            check: |request| {
                let ceiling = CanonicalSymbolId::module_declaration(
                    vec!["host".to_string(), "fs".to_string()],
                    "read",
                    SemanticSourceTargetKind::Capability,
                    crate::HirSourceSpan::new(30, 40),
                );
                let authority = StaticAuthority::new(AuthorityMode::Governed, [request.capability.clone()])
                    .with_ceiling([ceiling.clone()]);

                let decision = authority.decide(&request);

                assert!(
                    !decision.is_allowed(),
                    "an invocation cannot widen its own authority past its ceiling",
                );
                assert_eq!(decision.denial_reason(), Some(AuthorityDenialReason::OutsideCeiling));
                assert_eq!(decision.grant.ceiling, Some(vec![ceiling]));
                assert!(
                    authority.effective_grants().is_empty(),
                    "the effective grant is the intersection of ceiling and request, not their union",
                );
                Ok(())
            },
        },
        // A grant present in both the request and the ceiling survives the intersection.
        MutRow {
            name: "a_ceiling_keeps_a_grant_that_both_sides_permit",
            check: |request| {
                let other_capability = CanonicalSymbolId::module_declaration(
                    vec!["host".to_string(), "fs".to_string()],
                    "read",
                    SemanticSourceTargetKind::Capability,
                    crate::HirSourceSpan::new(30, 40),
                );
                let authority =
                    StaticAuthority::new(AuthorityMode::Governed, [request.capability.clone(), other_capability])
                        .with_ceiling([request.capability.clone()]);

                let decision = authority.decide(&request);

                assert!(decision.is_allowed());
                assert_eq!(
                    authority.effective_grants(),
                    [request.capability.clone()].into_iter().collect(),
                    "only the capability both sides permit survives",
                );
                Ok(())
            },
        },
        // A durable decision retains the actual grant intersection and the ceiling that bounded it.
        MutRow {
            name: "a_ceiling_decision_carries_the_effective_grant_and_applicable_constraint",
            check: |request| {
                let other_capability = CanonicalSymbolId::module_declaration(
                    vec!["host".to_string(), "fs".to_string()],
                    "read",
                    SemanticSourceTargetKind::Capability,
                    crate::HirSourceSpan::new(30, 40),
                );
                let authority =
                    StaticAuthority::new(AuthorityMode::Governed, [request.capability.clone(), other_capability])
                        .with_ceiling([request.capability.clone()]);

                let decision = authority.decide(&request);

                assert!(decision.is_allowed());
                assert_eq!(decision.grant.effective_grants, vec![request.capability.clone()]);
                assert_eq!(decision.grant.ceiling, Some(vec![request.capability]));
                Ok(())
            },
        },
        // The seam must be usable through a trait object so a host, a local run, and a test double are
        // interchangeable.
        MutRow {
            name: "the_seam_is_object_safe",
            check: |request| {
                let authority = StaticAuthority::new(AuthorityMode::Governed, [request.capability.clone()]);
                let source: &dyn AuthorityDecisionSource = &authority;

                assert!(source.decide(&request).is_allowed());
                Ok(())
            },
        },
    ];
}
