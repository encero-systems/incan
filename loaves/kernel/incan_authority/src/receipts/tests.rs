use super::{
    OperationReceipt, PlanValues, ReceiptContractViolation, ReceiptFacts, ReceiptStatus, ScopeSensitivity, ScopeValue,
    grant_text,
};
use crate::authority::{ScopeConstraint, ScopeMatch, ScopedGrant};
use crate::{
    AuthorityDecision, AuthorityDenialReason, AuthorityGrantContext, AuthorityMode, AuthorityProvenance,
    CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin,
};

/// The bundled host capability `host.<group>.<name>`, as the compiler identifies it.
pub(crate) fn host_identity(group: &str, name: &str) -> CanonicalSymbolId {
    let module_path: Vec<String> = vec!["runtime".into(), "host".into(), group.into()];
    let mut identity = CanonicalSymbolId::module_declaration(
        module_path.clone(),
        name,
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(0, 0),
    );
    identity.origin = SymbolOrigin::Package {
        library: incan_lang::lang::stdlib::HOST_AUTHORITY_PACKAGE.into(),
        module_path,
    };
    identity
}

/// A program's own capability `app.main.<name>`.
pub(crate) fn package_identity(name: &str) -> CanonicalSymbolId {
    let mut identity = CanonicalSymbolId::module_declaration(
        vec!["main".into()],
        name,
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(3, 9),
    );
    identity.origin = SymbolOrigin::Package {
        library: "app".into(),
        module_path: vec!["main".into()],
    };
    identity
}

/// A decision about `capability` requested by `app.main.probe` with `scope`, under `mode`, refused for `reason`.
pub(crate) fn decision(
    capability: CanonicalSymbolId,
    mode: AuthorityMode,
    reason: Option<AuthorityDenialReason>,
    scope: &[(&str, &str)],
) -> AuthorityDecision {
    let operation = CanonicalSymbolId::module_declaration(
        vec!["app".into(), "main".into()],
        "probe",
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(40, 60),
    );
    let grant = AuthorityGrantContext {
        requested_scope: scope
            .iter()
            .map(|(dimension, value)| ((*dimension).to_owned(), (*value).to_owned()))
            .collect(),
        effective_grants: Vec::new(),
        ceiling: None,
    };
    let provenance = AuthorityProvenance {
        operation,
        request_span: HirSourceSpan::new(120, 140),
        suggested_grant: String::new(),
        invocation: None,
    };
    match reason {
        Some(reason) => AuthorityDecision::denied(capability, mode, reason, grant, provenance),
        None => AuthorityDecision::allowed(capability, mode, grant, provenance),
    }
}

/// Each reporting decision becomes exactly one receipt whose status its mode and outcome select; permissive has none.
#[test]
fn reporting_decisions_make_one_receipt_and_permissive_makes_none() -> Result<(), ReceiptContractViolation> {
    let environment = || host_identity("env", "read");
    let observed = OperationReceipt::from_decision(
        1,
        decision(environment(), AuthorityMode::Observe, None, &[]),
        &PlanValues::default(),
    )?;
    assert_eq!(observed.status(), ReceiptStatus::Observed);
    assert_eq!(observed.capability(), "host.env.read");
    assert_eq!(observed.operation(), "app.main.probe");
    assert_eq!(observed.span(), (120, 140));
    let allowed = OperationReceipt::from_decision(
        2,
        decision(environment(), AuthorityMode::Governed, None, &[]),
        &PlanValues::default(),
    )?;
    assert_eq!(allowed.status(), ReceiptStatus::Allowed);
    let refused = decision(
        environment(),
        AuthorityMode::Governed,
        Some(AuthorityDenialReason::NotGranted),
        &[],
    );
    let denied = OperationReceipt::from_decision(3, refused, &PlanValues::default())?;
    assert_eq!(denied.status(), ReceiptStatus::Denied);
    assert_eq!(denied.reason(), Some(AuthorityDenialReason::NotGranted));
    assert_eq!(
        OperationReceipt::from_decision(
            4,
            decision(environment(), AuthorityMode::Permissive, None, &[]),
            &PlanValues::default()
        ),
        Err(ReceiptContractViolation::PermissiveReceipt)
    );
    Ok(())
}

/// Observe refuses under a ceiling or a restriction, and that refusal is a denied receipt as in governed.
#[test]
fn an_observe_refusal_is_a_denied_receipt() -> Result<(), ReceiptContractViolation> {
    let refused = decision(
        host_identity("fs", "read"),
        AuthorityMode::Observe,
        Some(AuthorityDenialReason::OutsideRestriction),
        &[],
    );
    let receipt = OperationReceipt::from_decision(1, refused, &PlanValues::default())?;
    assert_eq!(receipt.status(), ReceiptStatus::Denied);
    assert_eq!(receipt.mode(), AuthorityMode::Observe);
    Ok(())
}

/// A grant of `capability` whose `dimension` is exactly `value`.
fn exact(capability: CanonicalSymbolId, dimension: &str, value: &str) -> ScopedGrant {
    ScopedGrant {
        capability,
        scope: vec![ScopeConstraint {
            dimension: dimension.into(),
            matcher: ScopeMatch::Exact(value.into()),
        }],
    }
}

/// A plan that names every value it can: an environment key, an HTTP method, a host, a path, an executable and a
/// package capability's scope.
fn naming_plan(marked: &str) -> Vec<ScopedGrant> {
    vec![
        exact(host_identity("env", "read"), "key", "APP_MODE"),
        exact(host_identity("http", "request"), "method", "GET"),
        exact(host_identity("http", "request"), "host", marked),
        ScopedGrant {
            capability: host_identity("fs", "read"),
            scope: vec![ScopeConstraint {
                dimension: "path".into(),
                matcher: ScopeMatch::PathWithin(marked.into()),
            }],
        },
        exact(host_identity("process", "spawn"), "executable", marked),
        exact(package_identity("refund"), "tenant", marked),
    ]
}

/// A value is kept only in a public dimension (an environment key, an HTTP method) and only when the plan names it;
/// every other value is withheld before it is stored, also where the plan names it.
#[test]
fn only_public_scope_dimensions_keep_their_values() -> Result<(), String> {
    let marked = "marked-secret-31f7";
    let grants = naming_plan(marked);
    let plan = PlanValues::of(&grants);
    let cases = [
        (host_identity("env", "read"), "key", Some("APP_MODE")),
        (host_identity("http", "request"), "method", Some("GET")),
        (host_identity("http", "request"), "host", None),
        (host_identity("fs", "read"), "path", None),
        (host_identity("process", "spawn"), "executable", None),
        (host_identity("tool", "invoke"), "name", None),
        (package_identity("refund"), "tenant", None),
    ];
    for (capability, dimension, kept) in cases {
        let value = kept.unwrap_or(marked);
        let receipt = OperationReceipt::from_decision(
            1,
            decision(capability, AuthorityMode::Observe, None, &[(dimension, value)]),
            &plan,
        )
        .map_err(|violation| violation.to_string())?;
        let [scope] = receipt.scope() else {
            return Err(format!("expected one scope value for {dimension}"));
        };
        assert_eq!(scope.dimension(), dimension);
        assert_eq!(scope.value(), kept, "{dimension}");
        assert_eq!(scope.is_withheld(), kept.is_none(), "{dimension}");
        assert!(!format!("{receipt:?}").contains(marked), "{dimension}");
    }
    Ok(())
}

/// A secret the program holds is withheld also where it is used as an environment variable's name or an HTTP method,
/// in every mode and whether or not the operation is refused: the plan does not name it.
#[test]
fn a_secret_used_as_a_variable_name_or_a_method_is_withheld() -> Result<(), String> {
    let secret = "fixture-protected-token-5d1a";
    let plan = PlanValues::of(&naming_plan("unrelated"));
    let cases = [
        (host_identity("env", "read"), "key"),
        (host_identity("http", "request"), "method"),
    ];
    for (capability, dimension) in cases {
        for (mode, reason) in [
            (AuthorityMode::Observe, None),
            (AuthorityMode::Governed, Some(AuthorityDenialReason::OutOfScope)),
        ] {
            let receipt = OperationReceipt::from_decision(
                1,
                decision(capability.clone(), mode, reason, &[(dimension, secret)]),
                &plan,
            )
            .map_err(|violation| violation.to_string())?;
            let [scope] = receipt.scope() else {
                return Err(format!("expected one scope value for {dimension}"));
            };
            assert!(scope.is_withheld(), "{dimension}");
            assert!(!format!("{receipt:?}").contains(secret), "{dimension}");
        }
    }
    Ok(())
}

/// A grant shows its value only in a public dimension: a path, host or executable shows its dimension alone.
#[test]
fn a_grant_shows_only_public_values() {
    let marked = "/private/marked-31f7";
    let shown = naming_plan(marked).iter().map(grant_text).collect::<Vec<_>>();
    assert_eq!(
        shown,
        [
            "host.env.read:key=APP_MODE",
            "host.http.request:method=GET",
            "host.http.request:host",
            "host.fs.read:path",
            "host.process.spawn:executable",
            "app.main.refund:tenant",
        ]
    );
}

/// A stored receipt whose status contradicts its mode and reason, or that keeps a withheld value, is refused.
#[test]
fn a_stored_receipt_that_contradicts_its_contract_is_refused() {
    let facts = |status, reason, scope| ReceiptFacts {
        sequence: 1,
        capability: "host.env.read".into(),
        operation: "app.main.probe".into(),
        mode: AuthorityMode::Observe,
        status,
        reason,
        span: (0, 1),
        ceiling: false,
        scope,
    };
    assert!(matches!(
        OperationReceipt::restore(facts(ReceiptStatus::Allowed, None, Vec::new())),
        Err(ReceiptContractViolation::StatusContradictsDecision { .. })
    ));
    assert!(matches!(
        OperationReceipt::restore(facts(
            ReceiptStatus::Observed,
            Some(AuthorityDenialReason::OutsideCeiling),
            Vec::new()
        )),
        Err(ReceiptContractViolation::StatusContradictsDecision { .. })
    ));
    assert!(ScopeValue::restore("path".into(), Some("/srv".into()), ScopeSensitivity::Internal).is_err());
    assert!(ScopeValue::restore("note".into(), Some("x".into()), ScopeSensitivity::Secret).is_err());
    assert!(OperationReceipt::restore(facts(ReceiptStatus::Observed, None, Vec::new())).is_ok());
}
