//! Resolve a launcher selection once and project its effective grant for platform enforcement.

use std::collections::BTreeSet;
use std::path::Path;

use incan_lang::lang::stdlib::HostCapability;

use super::{
    AUTHORITY_CEILING_FILE, CapabilityGrantDeclaration, GrantCatalog, InvocationAuthority, ScopeConstraint, ScopeMatch,
    ScopeValueKind, ScopedGrant, capability_policy_path, host_capability,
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
    /// The executable's checked filesystem read and write declarations, which name a launcher's private folder.
    pub private_folder: Vec<CapabilityGrantDeclaration>,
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
    let mut private_folder = Vec::new();
    for declaration in declarations {
        let filesystem = matches!(
            host_capability(&declaration.identity),
            Some(HostCapability::FileRead | HostCapability::FileWrite)
        );
        if filesystem && !private_folder.contains(&declaration) {
            private_folder.push(declaration.clone());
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
    LaunchAuthority::select(invocation, private_folder)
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
    fn select(
        invocation: InvocationAuthority,
        private_folder: Vec<CapabilityGrantDeclaration>,
    ) -> Result<Self, String> {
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
            private_folder,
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

    /// Add the launcher's grant for a folder it created for this launch alone: the executable's filesystem read and
    /// write capabilities, each scoped to exactly that folder and what is below it. The grant joins the launch's own
    /// layer, so a host ceiling still bounds it. A launch under a ceiling that does not admit reading and writing the
    /// folder is refused, so that its containment never holds the folder while its own checks refuse it.
    pub fn with_private_directory(&self, directory: &str) -> Result<Self, String> {
        let physical = incan_loaf_names::physical(Path::new(directory))
            .map_err(|error| format!("private launch directory {directory}: {error}"))?;
        let mut invocation = self.invocation.clone();
        for declaration in &self.private_folder {
            let dimensions = declaration
                .scope
                .iter()
                .filter(|(_, kind)| **kind == ScopeValueKind::PhysicalPath);
            for (dimension, _) in dimensions {
                invocation.grants.push(ScopedGrant {
                    capability: declaration.identity.clone(),
                    scope: vec![ScopeConstraint {
                        dimension: dimension.clone(),
                        matcher: ScopeMatch::PathWithin(physical.clone()),
                    }],
                });
            }
        }
        let selected = Self::select(invocation, self.private_folder.clone())?;
        let folder = physical.to_string_lossy();
        let held = |paths: &[String]| paths.iter().any(|path| *path == folder);
        if selected.invocation.ceiling.is_some() && !(held(&selected.read) && held(&selected.write)) {
            return Err(private_directory_outside_ceiling(&physical));
        }
        Ok(selected)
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

/// The refusal of a launch whose host ceiling excludes its private folder. The folder's name is new for every launch,
/// so the ceiling admits it through the folder that holds the run's private folders, which the terms name.
fn private_directory_outside_ceiling(folder: &Path) -> String {
    let holder = folder.parent().and_then(Path::parent).unwrap_or(folder).display();
    format!(
        "the host ceiling ({AUTHORITY_CEILING_FILE}) excludes this test launch's private temporary directory {}; \
         a ceiling that allows it holds `host.fs.read:path={holder}` and `host.fs.write:path={holder}`",
        folder.display()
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

    /// The launcher's private folder is granted for reading and writing exactly that folder, and nothing beside it.
    #[test]
    fn a_private_launch_folder_is_granted_for_exactly_that_folder() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-launch-private-{}", std::process::id()));
        let private = root.join("1.tmp");
        std::fs::create_dir_all(&private)?;
        let private = incan_loaf_names::physical(&private)?;
        let outcome = private_folder_decisions(&private, None);
        std::fs::remove_dir_all(&root)?;
        let (inside, beside, unchanged) = outcome?;
        assert_eq!(inside, [None, None]);
        assert!(beside.iter().all(Option::is_some));
        assert!(unchanged.iter().all(Option::is_some));
        Ok(())
    }

    /// A launch whose host ceiling excludes its private folder is refused before it starts, naming the ceiling and
    /// the terms that allow the folder, so its containment never holds a folder its own checks refuse.
    #[test]
    fn a_ceiling_that_excludes_the_private_folder_refuses_the_launch() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-launch-excluded-{}", std::process::id()));
        let private = root.join("run").join("1.tmp");
        std::fs::create_dir_all(&private)?;
        std::fs::create_dir_all(root.join("other"))?;
        let holder = incan_loaf_names::physical(&root)?.to_string_lossy().into_owned();
        let ceiling = (
            holder.clone(),
            vec!["host.fs.read:path=other".into(), "host.fs.write:path=other".into()],
        );
        let outcome = private_folder_decisions(&incan_loaf_names::physical(&private)?, Some(ceiling));
        std::fs::remove_dir_all(&root)?;
        let refusal = outcome
            .err()
            .ok_or("a launch whose ceiling excludes its private folder was admitted")?;
        let refusal = refusal.to_string();
        assert!(refusal.contains("INCAN_AUTHORITY_CEILING_FILE"), "{refusal}");
        assert!(refusal.contains(&format!("`host.fs.read:path={holder}`")), "{refusal}");
        assert!(refusal.contains(&format!("`host.fs.write:path={holder}`")), "{refusal}");
        Ok(())
    }

    /// A ceiling that holds the terms the refusal names admits the private folder, and the launch's containment holds
    /// exactly that one folder, though the ceiling allows the whole folder above it.
    #[test]
    fn a_ceiling_that_allows_the_private_folder_holds_exactly_that_folder() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("incan-launch-allowed-{}", std::process::id()));
        let private = root.join("run").join("1.tmp");
        std::fs::create_dir_all(&private)?;
        let ceiling = (
            incan_loaf_names::physical(&root)?.to_string_lossy().into_owned(),
            vec!["host.fs.read:path=.".into(), "host.fs.write:path=.".into()],
        );
        let outcome = private_folder_decisions(&incan_loaf_names::physical(&private)?, Some(ceiling));
        std::fs::remove_dir_all(&root)?;
        let (inside, beside, unchanged) = outcome?;
        assert_eq!(inside, [None, None]);
        assert!(beside.iter().all(Option::is_some));
        assert!(unchanged.iter().all(Option::is_some));
        Ok(())
    }

    type Refusals = [Option<crate::AuthorityDenialReason>; 2];

    /// Decide a read and a write inside the private folder and beside it, and the same pair without the folder grant,
    /// after checking that the containment holds exactly the folder.
    fn private_folder_decisions(
        private: &std::path::Path,
        ceiling: Option<(String, Vec<String>)>,
    ) -> Result<(Refusals, Refusals, Refusals), Box<dyn std::error::Error>> {
        let read = typed_declaration("fs", "read", &["path"], ScopeValueKind::PhysicalPath);
        let write = typed_declaration("fs", "write", &["path"], ScopeValueKind::PhysicalPath);
        let catalog = serde_json::to_string(&[read.clone(), write.clone(), declaration("env", "read", &["key"])])?;
        let launch = prepare_launch_authority(&catalog, "governed", "first", Vec::new(), ceiling)?;
        let granted = launch.with_private_directory(&private.to_string_lossy())?;
        let folder = private.to_string_lossy().into_owned();
        assert_eq!(granted.read, [folder.clone()]);
        assert_eq!(granted.write, [folder]);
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
