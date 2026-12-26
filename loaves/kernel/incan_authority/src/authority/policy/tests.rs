use std::path::Path;

use super::{CapabilityGrantDeclaration, GrantCatalog, GrantPolicyError, ScopeMatch, ScopeValueKind};
use crate::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};

/// A checked declaration retains its exact source identity, even when two declarations display the same path.
fn declare(name: &str, position: usize) -> CapabilityGrantDeclaration {
    CapabilityGrantDeclaration {
        identity: CanonicalSymbolId::module_declaration(
            vec!["app".into()],
            name,
            SemanticSourceTargetKind::Capability,
            HirSourceSpan::new(position, position),
        ),
        scope: [
            ("member".to_owned(), ScopeValueKind::Integer),
            ("action".to_owned(), ScopeValueKind::Text),
        ]
        .into_iter()
        .collect(),
    }
}

/// Multi-capability policy retains checked identities and normalizes typed scopes.
#[test]
fn authority_policy_resolves_declared_scopes() -> Result<(), GrantPolicyError> {
    let mut catalog = GrantCatalog::default();
    let authorize = declare("authorize", 11);
    let log = declare("log", 25);
    catalog.insert(authorize.clone())?;
    catalog.insert(log.clone())?;
    let grants = catalog.resolve("app.authorize:member=007,action=review ,app.log", Path::new("."))?;
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0].capability, authorize.identity);
    assert_eq!(grants[0].scope[0].matcher, ScopeMatch::Exact("7".to_owned()));
    assert_eq!(grants[0].scope[1].matcher, ScopeMatch::Exact("review ".to_owned()));
    assert_eq!(grants[1].capability, log.identity);
    assert!(grants[1].scope.is_empty());
    Ok(())
}

/// Reject unknown, contradictory, ill-typed and ambiguous requests before returning a grant set.
#[test]
fn authority_policy_refuses_unchecked_scope() -> Result<(), GrantPolicyError> {
    let mut catalog = GrantCatalog::default();
    catalog.insert(declare("authorize", 11))?;
    for (policy, expected) in [
        ("app.other", "unknown capability `app.other`"),
        (
            "app.authorize:unknown=1",
            "capability `app.authorize` has no `unknown` scope",
        ),
        (
            "app.authorize:member=1,member=2",
            "capability `app.authorize` repeats the `member` scope",
        ),
        (
            "app.authorize:member=guest",
            "invalid `member` scope for capability `app.authorize`",
        ),
        (
            "app.authorize:",
            "expected a capability grant with optional name=value scope",
        ),
    ] {
        assert_eq!(
            catalog
                .resolve(policy, Path::new("."))
                .map_err(|error| error.to_string()),
            Err(expected.into())
        );
    }
    catalog.insert(declare("authorize", 11))?;
    assert!(catalog.resolve("app.authorize", Path::new(".")).is_ok());
    catalog.insert(declare("authorize", 12))?;
    assert_eq!(
        catalog.resolve("app.authorize", Path::new(".")),
        Err(GrantPolicyError::AmbiguousCapability("app.authorize".into())),
    );
    Ok(())
}

/// A path scope is the granted folder as the file system spells it, the same spelling an operation's path takes, so
/// the folder's own operations stay within its grant.
#[test]
fn a_path_scope_is_the_physical_folder() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("incan-authority-scope-{}", std::process::id()));
    std::fs::create_dir_all(root.join("granted"))?;
    let matcher = super::scope_value(ScopeValueKind::PhysicalPath, "granted", &root);
    let physical = incan_loaf_names::physical(&root.join("granted"))?;
    std::fs::remove_dir_all(&root)?;
    assert_eq!(matcher, Some(ScopeMatch::PathWithin(physical)));
    assert_eq!(
        super::scope_value(ScopeValueKind::PhysicalPath, "missing", Path::new(".")),
        None
    );
    Ok(())
}
