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

/// A source restriction and a policy entry read a Windows path alike: relative to the policy's folder, or whole. A path
/// that names a drive but no root is refused, though the process's own folder on that drive holds a folder of the name.
#[cfg(windows)]
#[test]
fn a_windows_path_scope_never_depends_on_the_process_s_folder() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("incan-authority-drive-{}", std::process::id()));
    std::fs::create_dir_all(root.join("granted"))?;
    let physical = incan_loaf_names::physical(&root.join("granted"))?;
    let mut declaration = declare("read", 3);
    declaration.scope = [("path".to_owned(), ScopeValueKind::PhysicalPath)].into();
    let mut catalog = GrantCatalog::default();
    catalog.insert(declaration.clone())?;
    let whole = root.join("granted").to_str().ok_or("not Unicode")?.replace('\\', "/");
    let held = [ScopeMatch::PathWithin(physical)];
    let matched = |value: &str| {
        let source = super::resolve_restriction(declaration.clone(), &["path", value], &root)?;
        let policy = catalog.resolve(&format!("app.read:path={value}"), &root)?;
        assert_eq!(policy, [source.clone()]);
        Ok::<_, GrantPolicyError>(source.scope.into_iter().map(|part| part.matcher).collect::<Vec<_>>())
    };
    let (relative, absolute) = (matched("GRANTED"), matched(&whole));
    // `cargo` and the test runner start this program in a folder; `.` exists there on the drive it lies on.
    let current = std::env::current_dir()?;
    let drive = current
        .to_str()
        .and_then(|path| path.get(..2))
        .ok_or("no drive")?
        .to_owned();
    let here = [drive.clone(), format!("{drive}.")].map(|value| (value.clone(), matched(&value)));
    std::fs::remove_dir_all(&root)?;
    assert_eq!(relative?, held);
    assert_eq!(absolute?, held);
    for (value, refused) in here {
        let invalid = GrantPolicyError::InvalidValue {
            capability: "app.read".into(),
            dimension: "path".into(),
        };
        assert_eq!(refused, Err(invalid), "{value}");
    }
    Ok(())
}
