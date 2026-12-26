//! Resolve a launcher selection once and project its effective grant for platform enforcement.

use std::collections::BTreeSet;
use std::path::Path;

use incan_lang::lang::stdlib::HostCapability;

use super::{
    AUTHORITY_CEILING_FILE, AuthorityGrantSet, AuthorityRestrictions, CapabilityGrantDeclaration, GrantCatalog,
    InvocationAuthority, PRIVATE_DIRECTORY_VARIABLES, ScopeConstraint, ScopeMatch, ScopeValueKind, ScopedGrant,
    capability_policy_path, host_capability,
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
    /// Whether the policy of the program that selected this launch bounds it, through its ceiling.
    launcher_bound: bool,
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
    let grants = resolve_sources(&catalog, sources, false)?;
    // A ceiling may allow more than the executable declares; what it does not declare, it cannot use.
    let ceiling = ceiling
        .map(|source| resolve_sources(&catalog, vec![source], true))
        .transpose()?;
    let invocation = InvocationAuthority {
        executable_digest: digest.to_owned(),
        mode,
        grants,
        ceiling,
    };
    LaunchAuthority::select(invocation, provision)
}

/// Resolve grants by their checked declaration and combine the selected source layers. A `bound`, a ceiling, leaves
/// out the grants of capabilities the executable does not declare ([`GrantCatalog::resolve_bound`]).
fn resolve_sources(
    catalog: &GrantCatalog,
    sources: Vec<(String, Vec<String>)>,
    bound: bool,
) -> Result<Vec<ScopedGrant>, String> {
    let mut selected = Vec::new();
    for (directory, grants) in sources {
        for value in grants {
            let resolved = if bound {
                catalog.resolve_bound(&value, Path::new(&directory))
            } else {
                catalog.resolve(&value, Path::new(&directory))
            };
            selected.extend(resolved.map_err(|error| error.to_string())?);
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
            launcher_bound: false,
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
    /// run's `scratch`: reading and writing exactly that directory and what is below it, and reading each of
    /// [`PRIVATE_DIRECTORY_VARIABLES`], which name it. The path is taken as given and never resolved: the launcher made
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
                let matchers = match host {
                    HostCapability::FileRead | HostCapability::FileWrite if *kind == ScopeValueKind::PhysicalPath => {
                        vec![ScopeMatch::PathWithin(physical.to_path_buf())]
                    }
                    HostCapability::EnvironmentRead if dimension == "key" => PRIVATE_DIRECTORY_VARIABLES
                        .iter()
                        .map(|name| ScopeMatch::Exact((*name).to_owned()))
                        .collect(),
                    _ => continue,
                };
                for matcher in matchers {
                    invocation.grants.push(ScopedGrant {
                        capability: declaration.identity.clone(),
                        scope: vec![ScopeConstraint {
                            dimension: dimension.clone(),
                            matcher,
                        }],
                    });
                }
            }
        }
        let mut selected = Self::select(invocation, self.provision.clone())?;
        selected.launcher_bound = self.launcher_bound;
        let missing = selected.missing_provision(directory);
        if !missing.is_empty() {
            let bound = match (self.launcher_bound, selected.invocation.ceiling.is_some()) {
                (true, _) => ProvisionBound::Launcher,
                (false, true) => ProvisionBound::Ceiling,
                (false, false) => ProvisionBound::Declarations,
            };
            return Err(private_directory_refusal(directory, &missing, bound));
        }
        Ok(selected)
    }

    /// This launch bounded by `launcher`, the encoded policy of the program that selected it, when that program itself
    /// runs contained: its grants are narrowed to what the launcher's own policy grants, and its ceiling becomes what
    /// the launcher holds, intersected with any ceiling it already had. A grant added after the bound, such as a test
    /// launch's private directory, is therefore bounded too, and a launch never holds what its launcher does not. The
    /// mode stays this launch's; with a ceiling, the launch is contained. Under an uncontained launcher it is
    /// unchanged.
    pub fn within_launcher(&self, launcher: &str) -> Result<Self, String> {
        let parent = InvocationAuthority::decode(launcher)?;
        if !parent.contained() {
            return Ok(self.clone());
        }
        let held: Vec<ScopedGrant> = parent.into_source(None).effective_scoped_grants().collect();
        let bound = AuthorityRestrictions::default().restrict(held.iter().cloned().collect::<AuthorityGrantSet>());
        let mut invocation = self.invocation.narrowed(&bound);
        if invocation.ceiling.is_none() {
            invocation.ceiling = Some(held);
        }
        let mut selected = Self::select(invocation, self.provision.clone())?;
        selected.launcher_bound = true;
        Ok(selected)
    }

    /// Whether a test launch gets a private temporary directory: it runs contained and its executable's catalog
    /// declares reading files, writing files and reading the environment. Only the catalog's declarations decide; a
    /// grant, a ceiling or a launcher's policy does not. The directory and the variables that name it are one
    /// provision: an executable that lacks one of the three declarations could not find the directory, or not use it,
    /// so it launches with its own grant and no directory.
    pub fn takes_private_directory(&self) -> bool {
        self.contained
            && [
                HostCapability::FileRead,
                HostCapability::FileWrite,
                HostCapability::EnvironmentRead,
            ]
            .iter()
            .all(|needed| {
                self.provision
                    .iter()
                    .any(|declaration| host_capability(&declaration.identity) == Some(*needed))
            })
    }

    /// Refuse a test launch before it starts when its policy could not provide a private directory below
    /// `temporary`, the folder the run's scratch is made in. The test runner checks this once, before its first
    /// launch, with a directory of the shape every launch of the run receives. A launch that takes no private
    /// directory (`takes_private_directory`) has nothing to check.
    pub fn check_private_provision(&self, temporary: &str) -> Result<(), String> {
        if !self.takes_private_directory() {
            return Ok(());
        }
        let scratch = Path::new(temporary).join("incan-test-provision");
        let directory = scratch.join("0.tmp");
        self.with_private_directory(&directory.to_string_lossy(), &scratch.to_string_lossy())
            .map(drop)
    }

    /// The parts of a private directory's provision this launch's effective grant does not hold.
    fn missing_provision(&self, directory: &str) -> Vec<String> {
        let held = |paths: &[String]| paths.iter().any(|path| path == directory);
        let variables = self.environment.as_ref().is_none_or(|keys| {
            PRIVATE_DIRECTORY_VARIABLES
                .iter()
                .all(|name| keys.iter().any(|key| key == name))
        });
        let mut missing = Vec::new();
        if !held(&self.read) {
            missing.push("reading it".to_owned());
        }
        if !held(&self.write) {
            missing.push("writing it".to_owned());
        }
        if !variables {
            missing.push(format!("reading {}", variable_names()));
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

/// The host's private directory variables as a refusal names them: `TMPDIR` on Unix, `TEMP and TMP` on Windows.
fn variable_names() -> String {
    PRIVATE_DIRECTORY_VARIABLES.join(" and ")
}

/// The refusal of a test launch whose effective grant cannot hold its private directory. Under a host ceiling it names
/// the ceiling file and the way to allow the directory: a folder reserved for test runs as the host's private
/// directory variables, which the ceiling allows, so that no ceiling has to allow the system's shared temporary
/// folder.
/// What keeps a test launch's private directory from its effective grant.
enum ProvisionBound {
    /// The executable declares no capability for part of it.
    Declarations,
    /// The host ceiling does not allow part of it.
    Ceiling,
    /// The policy of the program that started the run does not hold part of it.
    Launcher,
}

/// Words the refusal of a test launch whose private temporary directory lacks the grants in `missing`, naming
/// the bound that withholds them.
fn private_directory_refusal(directory: &str, missing: &[String], bound: ProvisionBound) -> String {
    let missing = missing.join(", ");
    match bound {
        ProvisionBound::Declarations => {
            return format!(
                "this test launch needs its private temporary directory {directory}, and its executable declares no \
                 capability for {missing}"
            );
        }
        ProvisionBound::Launcher => {
            return format!(
                "this test launch needs its private temporary directory {directory}, and the policy of the program \
                 that started this run does not allow {missing}, so no test is launched; a test run started by a \
                 contained program needs that program to hold reading and writing the run's temporary folder and \
                 reading {names}",
                names = variable_names()
            );
        }
        ProvisionBound::Ceiling => {}
    }
    format!(
        "this test launch needs its private temporary directory {directory}, and the host ceiling \
         ({AUTHORITY_CEILING_FILE}) does not allow {missing}, so no test is launched; run the tests with {names} set \
         to a folder reserved for test runs, and allow reading and writing that folder and reading {names} in the \
         ceiling",
        names = variable_names()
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
    use super::{CapabilityGrantDeclaration, PRIVATE_DIRECTORY_VARIABLES, prepare_launch_authority, variable_names};
    use crate::authority::private_directory_variables_on;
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
            refusal.contains(&format!(
                "does not allow reading it, writing it, reading {}",
                variable_names()
            )),
            "{refusal}"
        );
        assert!(
            refusal.contains(&format!("{} set to a folder reserved for test runs", variable_names())),
            "{refusal}"
        );
        assert!(!refusal.contains("path="), "{refusal}");
        Ok(())
    }

    /// The directory and its variables are one provision: a ceiling that allows the directory but not reading them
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
        let refusal = outcome
            .err()
            .ok_or("a launch without its variables was admitted")?
            .to_string();
        assert!(
            refusal.contains(&format!("does not allow reading {},", variable_names())),
            "{refusal}"
        );
        Ok(())
    }

    /// A ceiling that allows a folder reserved for test runs and reading its variables admits the private directory,
    /// and the launch's grant and containment hold exactly that one directory, though the ceiling allows the folder
    /// above it.
    #[test]
    fn a_ceiling_that_allows_the_private_folder_holds_exactly_that_folder() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("allowed")?;
        let ceiling = (root.to_string_lossy().into_owned(), provision_ceiling());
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
        let allowed = check("observe", Some(provision_ceiling()));
        let uncontained = check("observe", None);
        std::fs::remove_dir_all(&root)?;
        let excluded_text = format!("does not allow writing it, reading {}", variable_names());
        assert!(excluded.is_err_and(|reason| reason.contains(&excluded_text)));
        assert_eq!(allowed, Ok(()));
        assert_eq!(uncontained, Ok(()));
        Ok(())
    }

    /// An executable whose catalog does not declare all of reading files, writing files and reading the environment
    /// takes no private directory, also under a ceiling that allows one, and passes the check before the first launch;
    /// one that declares all three takes it. The ceiling's file and environment terms, which the executable does not
    /// declare, do not refuse its launch, and a partial declaration keeps its own grant.
    #[test]
    fn only_a_catalog_that_declares_file_and_environment_access_takes_a_private_directory()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("undeclared")?;
        let base = root.to_string_lossy().into_owned();
        let undeclared = serde_json::to_string(&[declaration("clock", "read", &[])])?;
        let reading = serde_json::to_string(&[
            typed_declaration("fs", "read", &["path"], ScopeValueKind::PhysicalPath),
            declaration("env", "read", &["key"]),
        ])?;
        let bare = prepare_launch_authority(&undeclared, "governed", "first", Vec::new(), None)?;
        let ceiling = Some((base.clone(), provision_ceiling()));
        let bounded = prepare_launch_authority(&undeclared, "governed", "first", Vec::new(), ceiling.clone())?;
        let partial = prepare_launch_authority(&reading, "governed", "first", Vec::new(), ceiling)?;
        let declared = prepare_launch_authority(&provision_catalog()?, "governed", "first", Vec::new(), None)?;
        let checks = [
            bare.check_private_provision(&base),
            bounded.check_private_provision(&base),
            partial.check_private_provision(&base),
        ];
        std::fs::remove_dir_all(&root)?;
        assert!(bare.contained && !bare.takes_private_directory());
        assert!(!bounded.takes_private_directory());
        assert!(partial.contained && !partial.takes_private_directory());
        assert!(partial.read.is_empty() && partial.write.is_empty());
        assert_eq!(partial.environment, Some(Vec::new()));
        assert_eq!(checks, [Ok(()), Ok(()), Ok(())]);
        assert!(bare.read.is_empty() && bare.write.is_empty());
        assert_eq!(bare.environment, Some(Vec::new()));
        assert!(declared.takes_private_directory());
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

    /// A private directory is named by `TMPDIR` on Unix and by both `TEMP` and `TMP` on Windows, the variables each
    /// host's programs read for their temporary folder.
    #[test]
    fn each_host_names_the_private_directory_by_its_own_variables() {
        assert_eq!(private_directory_variables_on(false), ["TMPDIR"]);
        assert_eq!(private_directory_variables_on(true), ["TEMP", "TMP"]);
    }

    /// On Windows the launch grants reading `TEMP` and `TMP`, and a refusal names both. Runs on the native host.
    #[cfg(windows)]
    #[test]
    fn a_windows_launch_names_its_private_directory_by_temp_and_tmp() {
        assert_eq!(PRIVATE_DIRECTORY_VARIABLES, ["TEMP", "TMP"]);
        assert_eq!(variable_names(), "TEMP and TMP");
    }

    /// A contained launch projects what the host can enforce and refuses the rest by name: a program to start is one
    /// file, never a folder or every program, and every file means the root on Unix, while Windows has no one root.
    #[test]
    fn a_grant_the_host_cannot_enforce_refuses_the_launch() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("projected")?;
        std::fs::write(root.join("tool.exe"), "")?;
        let base = root.to_string_lossy().into_owned();
        let catalog = serde_json::to_string(&[
            typed_declaration("fs", "read", &["path"], ScopeValueKind::PhysicalPath),
            typed_declaration("process", "spawn", &["executable"], ScopeValueKind::PhysicalPath),
        ])?;
        let launch = |grant: &str| {
            let sources = vec![(base.clone(), vec![grant.to_owned()])];
            prepare_launch_authority(&catalog, "governed", "first", sources, None)
        };
        let [file, folder, any, all] = [
            "host.process.spawn:executable=tool.exe",
            "host.process.spawn:executable=.",
            "host.process.spawn",
            "host.fs.read",
        ]
        .map(launch);
        std::fs::remove_dir_all(&root)?;
        assert_eq!(file?.execute, [root.join("tool.exe").to_string_lossy()]);
        let refusals = [
            (
                folder,
                format!("`host.process.spawn` with scope `executable={}`", root.display()),
            ),
            (any, "`host.process.spawn` with scope `all scopes`".into()),
        ];
        for (launch, named) in refusals {
            assert!(launch.is_err_and(|reason| reason.contains(&named)), "{named}");
        }
        match all {
            Ok(launch) => assert!(cfg!(unix) && launch.read == ["/"]),
            Err(reason) => assert!(cfg!(windows) && reason.contains("`host.fs.read` with scope `all scopes`")),
        }
        Ok(())
    }

    /// A physical folder for one test's ceiling, made fresh under the host's temporary folder.
    fn ceiling_root(name: &str) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-launch-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root)?;
        Ok(incan_loaf_names::physical(&root)?)
    }

    /// A launch selected by a program that runs contained holds no grant that program lacks: a governed launch keeps
    /// only the grants both hold, and an observing one becomes contained with the launcher's grants. Under an
    /// uncontained launcher the launch is unchanged.
    #[test]
    fn a_launch_holds_no_grant_its_contained_launcher_lacks() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("launcher")?;
        std::fs::create_dir_all(root.join("shared"))?;
        std::fs::create_dir_all(root.join("own"))?;
        let base = root.to_string_lossy().into_owned();
        let catalog = provision_catalog()?;
        let shared = vec!["host.fs.read:path=shared".to_owned()];
        let both = vec![
            "host.fs.read:path=shared".to_owned(),
            "host.fs.read:path=own".to_owned(),
        ];
        let launcher = prepare_launch_authority(&catalog, "governed", "launcher", vec![(base.clone(), shared)], None)?;
        let uncontained = prepare_launch_authority(&catalog, "observe", "launcher", Vec::new(), None)?;
        let launch = prepare_launch_authority(&catalog, "governed", "launch", vec![(base, both)], None)?;
        let observing = prepare_launch_authority(&catalog, "observe", "launch", Vec::new(), None)?;
        let bounded = launch.within_launcher(&launcher.policy)?;
        let contained = observing.within_launcher(&launcher.policy)?;
        let unchanged = launch.within_launcher(&uncontained.policy)?;
        std::fs::remove_dir_all(&root)?;
        let folder = root.join("shared").to_string_lossy().into_owned();
        assert_eq!(launch.read.len(), 2);
        assert_eq!(bounded.read, [folder.clone()]);
        assert!(!observing.contained);
        assert!(contained.contained);
        assert_eq!(contained.read, [folder]);
        assert_eq!(unchanged.read, launch.read);
        assert_eq!(unchanged.policy, launch.policy);
        Ok(())
    }

    /// A test run started by a contained program gets a private directory only where that program holds it: a
    /// launcher that may write the run's temporary folder but not read it refuses the launch and names the launcher's
    /// policy, and one that holds the whole provision admits it, though the launch's own policy names nothing.
    #[test]
    fn a_private_folder_its_launcher_cannot_read_refuses_the_test_launch() -> Result<(), Box<dyn std::error::Error>> {
        let root = ceiling_root("launcher-provision")?;
        let base = root.to_string_lossy().into_owned();
        let catalog = provision_catalog()?;
        let scratch = root.join("run");
        let private = scratch.join("1.tmp").to_string_lossy().into_owned();
        let scratch = scratch.to_string_lossy().into_owned();
        let variables = PRIVATE_DIRECTORY_VARIABLES
            .iter()
            .map(|name| format!("host.env.read:key={name}"));
        let mut writing = vec!["host.fs.write:path=.".to_owned()];
        writing.extend(variables);
        let held = provision_ceiling();
        let writer = prepare_launch_authority(&catalog, "governed", "launcher", vec![(base.clone(), writing)], None)?;
        let holder = prepare_launch_authority(&catalog, "governed", "launcher", vec![(base, held)], None)?;
        let launch = prepare_launch_authority(&catalog, "governed", "launch", Vec::new(), None)?;
        let refused = launch
            .within_launcher(&writer.policy)?
            .with_private_directory(&private, &scratch);
        let admitted = launch
            .within_launcher(&holder.policy)?
            .with_private_directory(&private, &scratch);
        std::fs::remove_dir_all(&root)?;
        let refusal = refused
            .err()
            .ok_or("a private folder its launcher cannot read was admitted")?;
        assert!(
            refusal.contains("the policy of the program that started this run does not allow reading it,"),
            "{refusal}"
        );
        assert!(!refusal.contains("writing it"), "{refusal}");
        assert_eq!(admitted?.read, [private]);
        Ok(())
    }

    /// A ceiling's terms that allow the private directory's provision: reading and writing its folder and reading each
    /// of the host's variables that name it.
    fn provision_ceiling() -> Vec<String> {
        let mut terms = vec!["host.fs.read:path=.".to_owned(), "host.fs.write:path=.".to_owned()];
        terms.extend(
            PRIVATE_DIRECTORY_VARIABLES
                .iter()
                .map(|name| format!("host.env.read:key={name}")),
        );
        terms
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
        let mut variables = crate::authority::private_directory_variables();
        variables.sort();
        assert_eq!(granted.environment, Some(variables));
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
