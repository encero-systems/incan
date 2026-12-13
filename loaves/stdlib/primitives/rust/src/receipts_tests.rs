use incan_authority::authority::{AuthorityRequest, AuthorityRestrictions, StaticAuthority};
use incan_authority::receipts::ReceiptStatus;
use incan_authority::{AuthorityMode, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

use super::{begin, provider_denial, provider_finish, with_completed_receipts};

/// Give a package publisher the same canonical authority contract used by host publishers.
fn request(name: &str) -> AuthorityRequest {
    let span = HirSourceSpan::new(0, 1);
    let path = vec!["receipt_fixture".into()];
    AuthorityRequest {
        operation: CanonicalSymbolId::module_declaration(path.clone(), name, SemanticSourceTargetKind::Function, span),
        capability: CanonicalSymbolId::module_declaration(path, "permit", SemanticSourceTargetKind::Capability, span),
        request_span: span,
        requested_scope: Vec::new(),
        suggested_grant: "receipt_fixture.permit".into(),
    }
}

/// Each allowed attempt settles once and nested calls retain their parent attempt.
#[test]
fn observe_run_receipt_per_operation() -> Result<(), String> {
    let source = StaticAuthority::default();
    let restrictions = AuthorityRestrictions::default();
    let outer = request("observe_outer");
    let inner = request("observe_inner");
    let outer_id = begin(source.authorize(&outer, &restrictions));
    let inner_id = begin(source.authorize(&inner, &restrictions));
    provider_finish(inner_id, 1);
    provider_finish(outer_id, 0);
    with_completed_receipts(|receipts| {
        let own: Vec<_> = receipts
            .iter()
            .filter(|receipt| [inner_id.cast_unsigned(), outer_id.cast_unsigned()].contains(&receipt.sequence_id()))
            .collect();
        let [failed, succeeded] = own.as_slice() else {
            return Err("expected one receipt for each provider attempt".into());
        };
        assert_eq!(failed.operation(), &inner.operation);
        assert_eq!(failed.parent_context(), Some(outer_id.cast_unsigned()));
        assert_eq!(failed.status(), ReceiptStatus::Failed);
        assert_eq!(succeeded.operation(), &outer.operation);
        assert_eq!(succeeded.status(), ReceiptStatus::Observed);
        Ok(())
    })
}

/// A refusal is retained before the absent provider call would otherwise execute.
#[test]
fn governed_denial_has_receipt() {
    let source = StaticAuthority::new(AuthorityMode::Governed, []);
    let denied = request("governed_denial");
    let token = begin(source.authorize(&denied, &AuthorityRestrictions::default()));
    assert_eq!(provider_denial(token), "not_granted");
    with_completed_receipts(|receipts| {
        let own: Vec<_> = receipts
            .iter()
            .filter(|receipt| receipt.operation() == &denied.operation)
            .collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].status(), ReceiptStatus::Denied);
        assert!(!own[0].authority().is_allowed());
    });
}

/// A permissive operation returns the ordinary allowance without a receipt ticket or a retained fact.
#[test]
fn permissive_run_has_no_receipts() {
    let source = StaticAuthority::new(AuthorityMode::Permissive, []);
    let allowed = request("permissive_invocation");
    let token = begin(source.authorize(&allowed, &AuthorityRestrictions::default()));
    assert_eq!(token, 0);
    with_completed_receipts(|receipts| {
        assert!(receipts.iter().all(|receipt| receipt.operation() != &allowed.operation));
    });
}
