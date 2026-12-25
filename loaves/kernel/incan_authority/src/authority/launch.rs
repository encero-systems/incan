//! Resolve a launcher selection once and project its effective grant for platform enforcement.

use std::collections::BTreeSet;
use std::path::Path;

use incan_lang::lang::stdlib::HostCapability;

use super::{
    AUTHORITY_CEILING_FILE, CapabilityGrantDeclaration, GrantCatalog, InvocationAuthority, PRIVATE_DIRECTORY_VARIABLE,
    ScopeConstraint, ScopeMatch, ScopeValueKind, ScopedGrant, capability_policy_path, host_capability,
};
use crate::AuthorityMode;

/// A decided invocation and the filesystem, executable, and environment rights its launcher must enforce.
#[derive(Debug, Clone)]
pub struct LaunchAuthority {
    /// Opaque policy transport for the checked runtime.
    pub policy: String,
    /// Stable decision link bound to the executable payload digest and selected invocation policy.
    pub decision: String,
    /// Whether launch requires the host enforcement profile.
    pub contained: bool,
    /// Resolved filesystem read roots.
    pub read: Vec<String>,
    /// Resolved filesystem write roots.
    pub write: Vec<String>,
    /// Resolved physical executables.
    pub execute: Vec<String>,
    /// Exact environment keys; `None` admits the entire environment namespace.
    pub environment: Option<Vec<String>>,
    /// The selection `policy` encodes.
    pub invocation: InvocationAuthority,
    /// The executable's checked filesystem read and write and environment read declarations, which name a launcher's
    /// private directory and the variable that names it.
    pub provision: Vec<CapabilityGrantDeclaration>,
}

/// Resolve checked declarations against grant sources, with each source's physical policy base directory.
pub fn prepare_launch_authority(
    encoded_catalog: &str,
    mode: &str,
    digest: &str,
    sources: Vec<(String, Vec<String>)>,
    ceiling: Option<(String, Vec<String>)>,
) -> Result<LaunchAuthority, String> {
    if digest.is_empty() {
        return Err("the launch policy has no selected executable digest".into());
    }
    let mode = AuthorityMode::from_name(mode).ok_or_else(|| format!("unknown authority mode `{mode}`"))?;
    let declarations: Vec<CapabilityGrantDeclaration> = serde_json::from_str(encoded_catalog)
        .map_err(|error| format!("invalid executable authority catalog: {error}"))?;
    let mut catalog = GrantCatalog::default();
    let mut provision = Vec::new();
    for declaration in declarations {
        let provided = matches!(
            host_capability(&declaration.identity),
            Some(HostCapability::FileRead | HostCapability::FileWrite | HostCapability::EnvironmentRead)
        );
        if provided && !provision.contains(&declaration) {
            provision.push(declaration.clone());
        }
        catalog.insert(declaration).map_err(|error| error.to_string())?;
    }
    let grants = resolve_sources(&catalog, sources)?;
    let ceiling = ceiling
        .map(|source| resolve_sources(&catalog, vec![source]))
        .transpose()?;
    let invocation = InvocationAuthority {
        executable_digest: digest.to_owned(),
        mode,
        grants,
        ceiling,
    };
    LaunchAuthority::select(invocation, provision)
}

/// Resolve grants by their checked declaration and combine the selected source layers.
fn resolve_sources(catalog: &GrantCatalog, sources: Vec<(String, Vec<String>)>) -> Result<Vec<ScopedGrant>, String> {
    let mut selected = Vec::new();
    for (directory, grants) in sources {
        for value in grants {
            selected.extend(
                catalog
                    .resolve(&value, Path::new(&directory))
                    .map_err(|error| error.to_string())?,
            );
        }
    }
    Ok(selected)
}

impl LaunchAuthority {
    /// Encode the selection and project the rights a contained launch enforces.
    fn select(invocation: InvocationAuthority, provision: Vec<CapabilityGrantDeclaration>) -> Result<Self, String> {
        let contained = invocation.contained();
        let policy = serde_json::to_string(&invocation).map_err(|error| error.to_string())?;
        let mut launch = Self {
            decision: InvocationAuthority::decision_link(&policy),
            policy,
            contained,
            read: Vec::new(),
            write: Vec::new(),
            execute: Vec::new(),
            environment: contained.then(Vec::new),
            invocation,
            provision,
        };
        if contained {
            let source = launch.invocation.clone().into_source(None);
            let mut keys = BTreeSet::new();
            for grant in source.effective_scoped_grants() {
                launch.project(grant, &mut keys)?;
            }
            if let Some(environment) = &mut launch.environment {
                environment.extend(keys);
            }
        }
        Ok(launch)
    }

    /// Add the launcher's provision for a directory it made for this launch alone, `directory`, directly inside the
    /// run's `scratch`: reading and writing exactly that directory and what is below it, and reading
    /// [`PRIVATE_DIRECTORY_VARIABLE`], which names it. The path is taken as given and never resolved: the launcher made
    /// the directory without following a link and joined its name to the scratch's physical path.
    ///
    /// The grants join the launch's own layer, so a host ceiling bounds them. The containment is projected from the
    /// effective grant alone, so a launch whose effective grant lacks any part of the provision is refused: no launch
    /// holds the directory in its containment while its own checks refuse it.
    pub fn with_private_directory(&self, directory: &str, scratch: &str) -> Result<Self, String> {
        let physical = Path::new(directory);
        let joined = physical.file_name().map(|name| Path::new(scratch).join(name));
        if !physical.is_absolute() || joined.as_deref().and_then(Path::to_str) != Some(directory) {
            return Err(format!(
                "private launch directory {directory} is not a directory directly inside the run's scratch {scratch}"
            ));
        }
        let mut invocation = self.invocation.clone();
        for declaration in &self.provision {
            let Some(host) = host_capability(&declaration.identity) else {
                continue;
            };
            for (dimension, kind) in &declaration.scope {
                let matcher = match host {
                    HostCapability::FileRead | HostCapability::FileWrite if *kind == ScopeValueKind::PhysicalPath => {
                        ScopeMatch::PathWithin(physical.to_path_buf())
                    }
                    HostCapability::EnvironmentRead if dimension == "key" => {
                        ScopeMatch::Exact(PRIVATE_DIRECTORY_VARIABLE.to_owned())
                    }
                    _ => continue,
                };
                invocation.grants.push(ScopedGrant {
                    capability: declaration.identity.clone(),
                    scope: vec![ScopeConstraint {
                        dimension: dimension.clone(),
                        matcher,
                    }],
                });
            }
        }
        let selected = Self::select(invocation, self.provision.clone())?;
        let missing = selected.missing_provision(directory);
        if !missing.is_empty() {
            return Err(private_directory_refusal(
                directory,
                &missing,
                selected.invocation.ceiling.is_some(),
            ));
        }
        Ok(selected)
    }

    /// Refuse a test launch before it starts when its policy could not provide a private directory below
    /// `temporary`, the folder the run's scratch is made in. The test runner checks this once, before its first
    /// launch, with a directory of the shape every launch of the run receives.
    pub fn check_private_provision(&self, temporary: &str) -> Result<(), String> {
        if !self.contained {
            return Ok(());
        }
        let scratch = Path::new(temporary).join("incan-test-provision");
        let directory = scratch.join("0.tmp");
        self.with_private_directory(&directory.to_string_lossy(), &scratch.to_string_lossy())
            .map(drop)
    }

    /// The parts of a private directory's provision this launch's effective grant does not hold.
    fn missing_provision(&self, directory: &str) -> Vec<&'static str> {
        let held = |paths: &[String]| paths.iter().any(|path| path == directory);
        let variable = self
            .environment
            .as_ref()
            .is_none_or(|keys| keys.iter().any(|key| key == PRIVATE_DIRECTORY_VARIABLE));
        let mut missing = Vec::new();
        if !held(&self.read) {
            missing.push("reading it");
        }
        if !held(&self.write) {
            missing.push("writing it");
        }
        if !variable {
            missing.push("reading TMPDIR");
        }
        missing
    }

    /// Project only rights whose effective scope the platform can enforce.
    fn project(&mut self, grant: ScopedGrant, keys: &mut BTreeSet<String>) -> Result<(), String> {
        let Some(host) = host_capability(&grant.capability) else {
            return Ok(());
        };
        match host {
            HostCapability::EnvironmentRead => match grant.scope.as_slice() {
                [] => self.environment = None,
                [constraint] if constraint.dimension == "key" => match &constraint.matcher {
                    ScopeMatch::Exact(key) => {
                        keys.insert(key.clone());
                    }
                    _ => return Err(unrepresentable(&grant)),
                },
                _ => return Err(unrepresentable(&grant)),
            },
            HostCapability::FileRead | HostCapability::FileWrite => {
                let path = physical_scope(&grant, host, true)?;
                if host == HostCapability::FileRead {
                    self.read.push(path);
                } else {
                    self.write.push(path);
                }
            }
            HostCapability::ProcessSpawn => self.execute.push(physical_scope(&grant, host, false)?),
            HostCapability::HttpRequest => return Err(unrepresentable(&grant)),
            HostCapability::ClockRead
            | HostCapability::Random
            | HostCapability::ModelInvoke
            | HostCapability::ToolInvoke => {}
        }
        Ok(())
    }
}

/// Project the physical path selected by grant resolution, preserving file and directory scope.
fn physical_scope(grant: &ScopedGrant, host: HostCapability, allow_root: bool) -> Result<String, String> {
    match grant.scope.as_slice() {
        [] if allow_root && cfg!(unix) => Ok("/".into()),
        [constraint] if host.is_physical_scope(&constraint.dimension) => match &constraint.matcher {
            ScopeMatch::PathWithin(path) if allow_root || path.is_file() => {
                path.to_str().map(str::to_owned).ok_or_else(|| unrepresentable(grant))
            }
            _ => Err(unrepresentable(grant)),
        },
        _ => Err(unrepresentable(grant)),
    }
}

/// The refusal of a test launch whose effective grant cannot hold its private directory. Under a host ceiling it names
/// the ceiling file and the way to allow the directory: a folder reserved for test runs as `TMPDIR`, which the ceiling
/// allows, so that no ceiling has to allow the system's shared temporary folder.
fn private_directory_refusal(directory: &str, missing: &[&str], ceiling: bool) -> String {
    let missing = missing.join(", ");
    if !ceiling {
        return format!(
            "this test launch needs its private temporary directory {directory}, and its executable declares no \
             capability for {missing}"
        );
    }
    format!(
        "this test launch needs its private temporary directory {directory}, and the host ceiling \
         ({AUTHORITY_CEILING_FILE}) does not allow {missing}, so no test is launched; run the tests with TMPDIR set \
         to a folder reserved for test runs, and allow reading and writing that folder and reading TMPDIR in the ceiling"
    )
}

/// Name the capability and exact authored scope the host cannot enforce.
fn unrepresentable(grant: &ScopedGrant) -> String {
    let name = capability_policy_path(&grant.capability);
    let scope = grant
        .scope
        .iter()
        .map(|field| match &field.matcher {
            ScopeMatch::Exact(value) => format!("{}={value}", field.dimension),
            ScopeMatch::PathWithin(path) => format!("{}={}", field.dimension, path.display()),
        })
        .collect::<Vec<_>>()
        .join(",");
    let scope = if scope.is_empty() { "all scopes" } else { &scope };
    format!("governed launch cannot enforce `{name}` with scope `{scope}`")
}

#[cfg(test)]
mod tests {
    use super::{CapabilityGrantDeclaration, prepare_launch_authority};
    use crate::authority::{AuthorityRequest, AuthorityRestrictions, ScopeValueKind};
    use crate::{AuthorityMode, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

    /// Mint a fixture declaration in the canonical package domain used by the bundled host declarations.
    fn declaration(group: &str, operation: &str, dimensions: &[&str]) -> CapabilityGrantDeclaration {
        typed_declaration(group, operation, dimensions, ScopeValueKind::Text)
    }

    /// Mint a fixture declaration whose dimensions all take one value kind.
    fn typed_declaration(
        group: &str,
        operation: &str,
        dimensions: &[&str],
        kind: ScopeValueKind,
    ) -> CapabilityGrantDeclaration {
        let mut identity = CanonicalSymbolId::module_declaration(
            vec!["runtime".into(), "host".into(), group.into()],
            operation,
            SemanticSourceTargetKind::Capability,
            HirSourceSpan::new(1, 2),
        );
        identity.origin = SymbolOrigin::Package {
            library: "std/primitives".into(),
            module_path: vec!["runtime".into(), "host".into(), group.into()],
        };
        CapabilityGrantDeclaration {
            identity,
            scope: dimensions.iter().map(|name| ((*name).into(), kind)).collect(),
        }
    }

    /// The launch projection honors ceiling intersection, binds the digest, and refuses unexpressible host HTTP.
    #[test]
    fn authority_launch_projection_uses_the_effective_scope() -> Result<(), Box<dyn std::error::Error>> {
        let catalog = serde_json::to_string(&[
            declaration("env", "read", &["key"]),
            declaration("http", "request", &["host", "method"]),
        ])?;
        let grants = || vec![(".".into(), vec!["host.env.read".into()])];
        let ceiling = || Some((".".into(), vec!["host.env.read:key=SELECTED".into()]));
        let selected = prepare_launch_authority(&catalog, "governed", "first", grants(), ceiling())?;
        let other = prepare_launch_authority(&catalog, "governed", "second", grants(), ceiling())?;
        assert_eq!(selected.environment, Some(vec!["SELECTED".into()]));
        assert_ne!(selected.decision, other.decision);
        let refused = prepare_launch_authority(
            &catalog,
            "governed",
            "first",
            vec![(
                ".".into(),
                vec!["host.http.request:host=fixture.invalid,method=GET".into()],
            )],
            None,
        );
        assert!(
            refused.is_err_and(|reason| reason.contains("host.http.request") && reason.contains("fixture.invalid"))
        );
        Ok(())
    }

    /// Every mode is selected by its own name, and a name no mode has refuses the launch.
    #[test]
    fn authority_launch_mode_is_read_from_the_mode_list() -> Result<(), Box<dyn std::error::Error>> {
        let catalog = serde_json::to_string(&[declaration("env", "read", &["key"])])?;
        for mode in AuthorityMode::ALL {
            assert_eq!(AuthorityMode::from_name(mode.as_str()), Some(mode));
            let selected = prepare_launch_authority(&catalog, mode.as_str(), "first", Vec::new(), None)?;
            assert_eq!(selected.invocation.mode, mode);
        }
        let refused = prepare_launch_authority(&catalog, "audit", "first", Vec::new(), None);
        assert!(refused.is_err_and(|reason| reason.contains("unknown authority mode `audit`")));
        Ok(())
    }

    /// The launcher's private directory is granted for reading and writing exactly that directory, and nothing beside
    /// it, with reading the variable that names it.
    #[test]
    fn a_private_launch_folder_is_granted_for_exactly_that_folder() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = incan_loaf_names::physical(&std::env::temp_dir())?.join("incan-launch-private");
        let (inside, beside, unchanged) = private_folder_decisions(&scratch.join("1.tmp"), None)?;
        assert_eq!(inside, [None, None]);
        assert!(beside.iter().all(Option::is_some));
        assert!(unchanged.iter().all(Option::is_some));
        Ok(())
    }

    /// A launch whose host ceiling excludes its private directory and its variable is refused before it starts. The
    /// refusal names the ceiling file and every missing part, and points at a folder reserved for test runs, never at
    /// a path to allow.
    #[test]
    fn a_ceiling_that_excludes_the_private_folder_refuses_the_launch() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("excluded")?;
        std::fs::create_dir_all(root.join("other"))?;
        let ceiling = (
            root.to_string_lossy().into_owned(),
            vec!["host.fs.read:path=other".into(), "host.fs.write:path=other".into()],
        );
        let outcome = private_folder_decisions(&root.join("run").join("1.tmp"), Some(ceiling));
        std::fs::remove_dir_all(&root)?;
        let refusal = outcome
            .err()
            .ok_or("a launch whose ceiling excludes its private folder was admitted")?
            .to_string();
        assert!(refusal.contains("INCAN_AUTHORITY_CEILING_FILE"), "{refusal}");
        assert!(
            refusal.contains("does not allow reading it, writing it, reading TMPDIR"),
            "{refusal}"
        );
        assert!(
            refusal.contains("TMPDIR set to a folder reserved for test runs"),
            "{refusal}"
        );
        assert!(!refusal.contains("path="), "{refusal}");
        Ok(())
    }

    /// The directory and its variable are one provision: a ceiling that allows the directory but not reading `TMPDIR`
    /// refuses the launch and names only that part.
    #[test]
    fn a_ceiling_that_excludes_only_the_variable_refuses_the_launch() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("variable")?;
        let ceiling = (
            root.to_string_lossy().into_owned(),
            vec!["host.fs.read:path=.".into(), "host.fs.write:path=.".into()],
        );
        let outcome = private_folder_decisions(&root.join("run").join("1.tmp"), Some(ceiling));
        std::fs::remove_dir_all(&root)?;
        let refusal = outcome.err().ok_or("a launch without TMPDIR was admitted")?.to_string();
        assert!(refusal.contains("does not allow reading TMPDIR,"), "{refusal}");
        Ok(())
    }

    /// A ceiling that allows a folder reserved for test runs and reading `TMPDIR` admits the private directory, and the
    /// launch's grant and containment hold exactly that one directory, though the ceiling allows the folder above it.
    #[test]
    fn a_ceiling_that_allows_the_private_folder_holds_exactly_that_folder() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("allowed")?;
        let ceiling = (
            root.to_string_lossy().into_owned(),
            vec![
                "host.fs.read:path=.".into(),
                "host.fs.write:path=.".into(),
                "host.env.read:key=TMPDIR".into(),
            ],
        );
        let outcome = private_folder_decisions(&root.join("run").join("1.tmp"), Some(ceiling));
        std::fs::remove_dir_all(&root)?;
        let (inside, beside, unchanged) = outcome?;
        assert_eq!(inside, [None, None]);
        assert!(beside.iter().all(Option::is_some));
        assert!(unchanged.iter().all(Option::is_some));
        Ok(())
    }

    /// The test runner's one check before its first launch refuses under a ceiling that excludes the provision, and
    /// admits an uncontained launch and one whose ceiling allows it.
    #[test]
    fn the_private_provision_is_checked_before_any_launch() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("check")?;
        let base = root.to_string_lossy().into_owned();
        let catalog = provision_catalog()?;
        let check = |mode: &str, ceiling: Option<Vec<String>>| -> Result<(), String> {
            let ceiling = ceiling.map(|grants| (base.clone(), grants));
            prepare_launch_authority(&catalog, mode, "first", Vec::new(), ceiling)?.check_private_provision(&base)
        };
        let excluded = check("governed", Some(vec!["host.fs.read:path=.".into()]));
        let allowed = check(
            "observe",
            Some(vec![
                "host.fs.read:path=.".into(),
                "host.fs.write:path=.".into(),
                "host.env.read:key=TMPDIR".into(),
            ]),
        );
        let uncontained = check("observe", None);
        std::fs::remove_dir_all(&root)?;
        assert!(excluded.is_err_and(|reason| reason.contains("does not allow writing it, reading TMPDIR")));
        assert_eq!(allowed, Ok(()));
        assert_eq!(uncontained, Ok(()));
        Ok(())
    }

    /// A private directory is taken as given only when it is an absolute plain path directly inside the scratch.
    #[test]
    fn a_private_directory_lies_directly_inside_its_scratch() -> Result<(), Box<dyn std::error::Error>> {
        let launch = prepare_launch_authority(&provision_catalog()?, "governed", "first", Vec::new(), None)?;
        let scratch = incan_loaf_names::physical(&std::env::temp_dir())?.join("incan-launch-scratch");
        let scratch = scratch.to_string_lossy().into_owned();
        let slash = std::path::MAIN_SEPARATOR;
        assert!(
            launch
                .with_private_directory(&format!("{scratch}{slash}1.tmp"), &scratch)
                .is_ok()
        );
        for directory in [
            "1.tmp".to_owned(),
            format!("{scratch}{slash}run{slash}1.tmp"),
            format!("{scratch}{slash}..{slash}1.tmp"),
            format!("{scratch}{slash}.{slash}1.tmp"),
            format!("{scratch}-other{slash}1.tmp"),
            scratch.clone(),
        ] {
            assert!(
                launch.with_private_directory(&directory, &scratch).is_err(),
                "{directory} was admitted"
            );
        }
        Ok(())
    }

    /// The containment is built from the effective grant alone: an executable that declares no filesystem
    /// capability cannot be given the directory in its policy, so its launch is refused rather than handed a
    /// containment that holds the directory while its own checks refuse it.
    #[test]
    fn a_launch_without_filesystem_declarations_is_refused_its_private_directory()
    -> Result<(), Box<dyn std::error::Error>> {
        let catalog = serde_json::to_string(&[declaration("env", "read", &["key"])])?;
        let launch = prepare_launch_authority(&catalog, "governed", "first", Vec::new(), None)?;
        let scratch = incan_loaf_names::physical(&std::env::temp_dir())?.join("incan-launch-undeclared");
        let scratch = scratch.to_string_lossy().into_owned();
        let slash = std::path::MAIN_SEPARATOR;
        let refusal = launch
            .with_private_directory(&format!("{scratch}{slash}1.tmp"), &scratch)
            .err()
            .ok_or("a launch whose executable declares no filesystem capability was given a private directory")?;
        assert!(
            refusal.contains("declares no capability for reading it, writing it"),
            "{refusal}"
        );
        Ok(())
    }

    /// A physical folder for one test's ceiling, made fresh under the host's temporary folder.
    fn ceiling_root(name: &str) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-launch-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root)?;
        Ok(incan_loaf_names::physical(&root)?)
    }

    /// The host declarations a private directory's provision draws on.
    fn provision_catalog() -> Result<String, serde_json::Error> {
        serde_json::to_string(&[
            typed_declaration("fs", "read", &["path"], ScopeValueKind::PhysicalPath),
            typed_declaration("fs", "write", &["path"], ScopeValueKind::PhysicalPath),
            declaration("env", "read", &["key"]),
        ])
    }

    type Refusals = [Option<crate::AuthorityDenialReason>; 2];

    /// Decide a read and a write inside the private directory and beside it, and the same pair without the directory's
    /// grant, after checking that the containment holds exactly the directory and its variable.
    fn private_folder_decisions(
        private: &std::path::Path,
        ceiling: Option<(String, Vec<String>)>,
    ) -> Result<(Refusals, Refusals, Refusals), Box<dyn std::error::Error>> {
        let read = typed_declaration("fs", "read", &["path"], ScopeValueKind::PhysicalPath);
        let write = typed_declaration("fs", "write", &["path"], ScopeValueKind::PhysicalPath);
        let launch = prepare_launch_authority(&provision_catalog()?, "governed", "first", Vec::new(), ceiling)?;
        let scratch = private.parent().ok_or("a private directory has a scratch")?;
        let granted = launch.with_private_directory(&private.to_string_lossy(), &scratch.to_string_lossy())?;
        let folder = private.to_string_lossy().into_owned();
        assert_eq!(granted.read, [folder.clone()]);
        assert_eq!(granted.write, [folder]);
        assert_eq!(granted.environment, Some(vec!["TMPDIR".to_owned()]));
        assert_ne!(granted.decision, launch.decision);
        let inside = private.join("probe.txt").to_string_lossy().into_owned();
        let beside = private.with_file_name("other").to_string_lossy().into_owned();
        let decide = |selected: &super::LaunchAuthority, path: &str| -> Refusals {
            let source = selected.invocation.clone().into_source(None);
            [&read, &write].map(|declaration| {
                let request = AuthorityRequest {
                    capability: declaration.identity.clone(),
                    operation: declaration.identity.clone(),
                    request_span: HirSourceSpan::new(1, 2),
                    requested_scope: vec![("path".into(), path.to_owned())],
                    suggested_grant: String::new(),
                };
                source
                    .authorize(&request, &AuthorityRestrictions::default())
                    .denial_reason()
            })
        };
        Ok((
            decide(&granted, &inside),
            decide(&granted, &beside),
            decide(&launch, &inside),
        ))
    }
}
