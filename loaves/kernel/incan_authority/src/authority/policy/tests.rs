use std::path::Path;

use super::{
    AuthorityGrantSet, CapabilityGrantDeclaration, GrantCatalog, GrantPolicyError, ScopeMatch, ScopeValueKind,
};
use crate::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

/// A module-owned capability with a diagnostic location and two declared scope dimensions.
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
    // ---- Scoped policy values ----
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

    // ---- Relocated declarations and grant lookup ----
    // A blank line in a checkout changes provenance, not the authority an installed copy requires.
    let installed = host("fs", "read", "path", ScopeValueKind::PhysicalPath);
    let mut checkout = installed.clone();
    checkout.identity.declaration_span = HirSourceSpan::new(2, 3);
    let mut hosts = GrantCatalog::default();
    hosts.insert(installed.clone())?;
    hosts.insert(checkout.clone())?;
    let grants = hosts.resolve("host.fs.read", Path::new("."))?;
    assert_eq!(grants[0].capability, checkout.identity);
    let granted: AuthorityGrantSet = grants.into_iter().collect();
    assert!(granted.contains(&checkout.identity));
    assert_eq!(
        std::collections::BTreeSet::from([installed.identity.clone(), checkout.identity.clone()]).len(),
        1
    );
    assert_eq!(
        std::collections::HashSet::from([installed.identity.clone(), checkout.identity.clone()]).len(),
        1
    );
    // ---- Positional symbols and incompatible schemas ----
    let mut function = installed.identity;
    function.kind = SemanticSourceTargetKind::Function;
    let mut moved_function = function.clone();
    moved_function.declaration_span = checkout.identity.declaration_span;
    assert_ne!(
        function, moved_function,
        "ordinary symbols still have positional identity"
    );
    let mut conflicting = checkout;
    conflicting.scope.clear();
    hosts.insert(conflicting)?;
    assert!(matches!(
        hosts.resolve("host.fs.read", Path::new(".")),
        Err(GrantPolicyError::AmbiguousCapability(_))
    ));
    check_package_grant_names()?;
    Ok(())
}

/// A package prefix is a required grant spelling, never an alias; only an unambiguous declared suffix explains a miss,
/// while ceilings keep leaving unknown names out.
fn check_package_grant_names() -> Result<(), GrantPolicyError> {
    let mut declared = declare("inspect", 1);
    declared.identity.origin = SymbolOrigin::Package {
        library: "app".into(),
        module_path: vec!["main".into()],
    };
    let mut catalog = GrantCatalog::default();
    catalog.insert(declared.clone())?;
    let mut moved = declared.clone();
    moved.identity.declaration_span = HirSourceSpan::new(2, 3);
    catalog.insert(moved)?;
    let grants = catalog.resolve("app.main.inspect:member=1", Path::new("."))?;
    assert_eq!(grants[0].capability, declared.identity);
    let error = catalog.resolve("main.inspect:member=secret", Path::new(".")).err();
    assert_eq!(
        error,
        Some(GrantPolicyError::UnqualifiedCapability {
            written: "main.inspect".into(),
            declared_name: "inspect".into(),
            qualified: "app.main.inspect".into(),
        }),
    );
    assert_eq!(
        error.map(|error| error.to_string()),
        Some(format!(
            "{}: unknown capability `main.inspect`; capability `inspect` must be granted as `app.main.inspect`",
            super::UNQUALIFIED_CAPABILITY_CODE,
        )),
    );
    assert!(
        catalog
            .resolve_bound("main.inspect:member=secret", Path::new("."))?
            .is_empty()
    );

    // ---- A unique shorter name has one remedy; text inside a segment does not match ----
    assert!(matches!(
        catalog.resolve("inspect", Path::new(".")),
        Err(GrantPolicyError::UnqualifiedCapability { qualified, .. }) if qualified == "app.main.inspect"
    ));
    for written in ["notmain.inspect", "main.inspect_extra", "missing.inspect"] {
        assert_eq!(
            catalog.resolve(written, Path::new(".")),
            Err(GrantPolicyError::UnknownCapability(written.into())),
        );
    }
    let mut nested = declared.clone();
    nested.identity.origin = SymbolOrigin::Package {
        library: "other".into(),
        module_path: vec!["extra".into(), "main".into()],
    };
    catalog.insert(nested)?;
    assert_eq!(
        catalog.resolve("main.inspect", Path::new(".")),
        Err(GrantPolicyError::UnknownCapability("main.inspect".into())),
        "even a longer declared suffix suppresses the remedy",
    );
    assert!(catalog.resolve("app.main.inspect", Path::new(".")).is_ok());

    // ---- Standalone and host declarations never supply a package correction ----
    let mut standalone = declared.clone();
    standalone.identity.origin = SymbolOrigin::Module(vec!["script".into(), "main".into()]);
    let mut scripts = GrantCatalog::default();
    scripts.insert(standalone)?;
    assert!(scripts.resolve("script.main.inspect", Path::new(".")).is_ok());
    assert_eq!(
        scripts.resolve("main.inspect", Path::new(".")),
        Err(GrantPolicyError::UnknownCapability("main.inspect".into())),
    );
    scripts.insert(declared.clone())?;
    assert_eq!(
        scripts.resolve("main.inspect", Path::new(".")),
        Err(GrantPolicyError::UnknownCapability("main.inspect".into())),
    );
    let hosts = host_catalog()?;
    assert_eq!(
        hosts.resolve("fs.read", Path::new(".")),
        Err(GrantPolicyError::UnknownCapability("fs.read".into())),
    );

    // ---- Conflicting declarations cannot suggest an unresolvable full name ----
    let mut conflicts = GrantCatalog::default();
    conflicts.insert(declared.clone())?;
    declared.scope.clear();
    conflicts.insert(declared)?;
    assert_eq!(
        conflicts.resolve("main.inspect", Path::new(".")),
        Err(GrantPolicyError::UnknownCapability("main.inspect".into())),
    );
    Ok(())
}

/// A ceiling's grant of a capability the executable does not declare is left out with its scope, and the ceiling's
/// other grants resolve; the same value as a grant is refused, and a ceiling's other faults refuse as a grant's do.
#[test]
fn a_ceiling_leaves_out_what_the_executable_does_not_declare() -> Result<(), GrantPolicyError> {
    let mut catalog = GrantCatalog::default();
    let authorize = declare("authorize", 11);
    catalog.insert(authorize.clone())?;
    let value = "app.other:member=1,action=2, app.authorize:member=007";
    let bound = catalog.resolve_bound(value, Path::new("."))?;
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].capability, authorize.identity);
    assert_eq!(bound[0].scope[0].matcher, ScopeMatch::Exact("7".to_owned()));
    assert!(catalog.resolve(value, Path::new(".")).is_err());
    assert!(catalog.resolve_bound("app.other", Path::new("."))?.is_empty());
    let unknown = catalog.resolve_bound("app.authorize:unknown=1", Path::new("."));
    assert!(unknown.is_err_and(|error| error.to_string() == "capability `app.authorize` has no `unknown` scope"));
    Ok(())
}

/// A host declaration of `std/primitives`, which policy text names `host.GROUP.OPERATION`, with one scope dimension.
fn host(group: &str, operation: &str, dimension: &str, kind: ScopeValueKind) -> CapabilityGrantDeclaration {
    let module_path = vec!["runtime".to_owned(), "host".to_owned(), group.to_owned()];
    let mut identity = CanonicalSymbolId::module_declaration(
        module_path.clone(),
        operation,
        SemanticSourceTargetKind::Capability,
        HirSourceSpan::new(1, 2),
    );
    identity.origin = SymbolOrigin::Package {
        library: "std/primitives".into(),
        module_path,
    };
    CapabilityGrantDeclaration {
        identity,
        scope: [(dimension.to_owned(), kind)].into_iter().collect(),
    }
}

/// A comma inside a ceiling's path or environment key splits the term there, and the word after it is no capability
/// path: the ceiling is refused, never narrowed to the folder or key before the comma. A term shaped as a capability
/// path that the executable does not declare is still left out, after a scope or before one.
#[test]
fn a_ceiling_term_split_inside_its_scope_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("incan-authority-comma-{}", std::process::id()));
    std::fs::create_dir_all(root.join("a"))?;
    let catalog = host_catalog()?;
    let path = catalog.resolve_bound("host.fs.read:path=a,b", &root);
    let key = catalog.resolve_bound("host.env.read:key=A,B", &root);
    let undeclared = catalog.resolve_bound("host.fs.read:path=a,host.clock.read", &root);
    let dotted = catalog.resolve_bound("host.fs.read:path=a,b c.d", &root);
    let before = catalog.resolve_bound("gpu.use,host.fs.read:path=a", &root);
    std::fs::remove_dir_all(&root)?;
    assert!(matches!(path, Err(GrantPolicyError::UnknownCapability(word)) if word == "b"));
    assert!(matches!(key, Err(GrantPolicyError::UnknownCapability(word)) if word == "B"));
    assert!(matches!(dotted, Err(GrantPolicyError::UnknownCapability(word)) if word == "b c.d"));
    for resolved in [undeclared?, before?] {
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].scope.len(), 1);
    }
    Ok(())
}

/// An undeclared term after a path is left out while the path with a comma and the term names nothing, since a path
/// grant names an existing path; once that longer path exists the line reads two ways, and the ceiling is refused
/// with both readings and the fix.
#[test]
fn a_ceiling_term_that_may_continue_an_existing_path_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("incan-authority-comma-path-{}", std::process::id()));
    std::fs::create_dir_all(root.join("a"))?;
    let catalog = host_catalog()?;
    let value = format!("host.fs.read:path={},b.c", root.join("a").display());
    let folder = incan_loaf_names::physical(&root.join("a"))?;
    let single = catalog.resolve_bound(&value, &root);
    std::fs::create_dir_all(root.join("a,b.c"))?;
    let double = catalog.resolve_bound(&value, &root);
    std::fs::remove_dir_all(&root)?;
    let single = single?;
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].scope[0].matcher, ScopeMatch::PathWithin(folder));
    let error = double
        .err()
        .ok_or("a term that may continue an existing path was left out")?;
    assert_eq!(
        error,
        GrantPolicyError::CommaInPath {
            capability: "b.c".to_owned(),
            scoped: "host.fs.read".to_owned()
        }
    );
    assert!(
        error
            .to_string()
            .contains("grant the folder above it or rename the path"),
        "{error}"
    );
    Ok(())
}

/// A catalog of the host's file and environment reads, which ceiling tests resolve against.
fn host_catalog() -> Result<GrantCatalog, GrantPolicyError> {
    let mut catalog = GrantCatalog::default();
    catalog.insert(host("fs", "read", "path", ScopeValueKind::PhysicalPath))?;
    catalog.insert(host("env", "read", "key", ScopeValueKind::Text))?;
    Ok(catalog)
}

/// Reject unknown, contradictory, ill-typed and ambiguous requests before returning a grant set.
#[test]
fn authority_policy_refuses_unchecked_scope() -> Result<(), GrantPolicyError> {
    // ---- Invalid policy values ----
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
    // ---- Repeated declarations and ambiguous policy spellings ----
    catalog.insert(declare("authorize", 11))?;
    assert!(catalog.resolve("app.authorize", Path::new(".")).is_ok());
    catalog.insert(declare("authorize", 12))?;
    assert!(catalog.resolve("app.authorize", Path::new(".")).is_ok());

    // A package literally named app and a source module named app share a policy spelling, never an identity.
    let mut other = declare("authorize", 12);
    other.identity.origin = SymbolOrigin::Package {
        library: "app".into(),
        module_path: vec![],
    };
    catalog.insert(other)?;
    let mut hosts = GrantCatalog::default();
    let bundled = host("fs", "read", "path", ScopeValueKind::PhysicalPath);
    let mut foreign = bundled.clone();
    foreign.identity.origin = SymbolOrigin::Package {
        library: "host".into(),
        module_path: vec!["fs".into()],
    };
    hosts.insert(bundled)?;
    hosts.insert(foreign)?;
    assert_eq!(
        hosts.resolve("host.fs.read", Path::new(".")),
        Err(GrantPolicyError::AmbiguousCapability("host.fs.read".into()))
    );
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
