//! Resolve a launcher selection once and project its effective grant for platform enforcement.

use std::collections::BTreeSet;
use std::path::Path;

use incan_lang::lang::stdlib::HostCapability;

use super::{
    CapabilityGrantDeclaration, GrantCatalog, InvocationAuthority, ScopeMatch, ScopedGrant, capability_policy_path,
    host_capability,
};
use crate::AuthorityMode;

/// A decided invocation and the filesystem, executable, and environment rights its launcher must enforce.
#[derive(Debug)]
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
    let mode = match mode {
        "observe" => AuthorityMode::Observe,
        "permissive" => AuthorityMode::Permissive,
        "governed" => AuthorityMode::Governed,
        _ => return Err(format!("unknown authority mode `{mode}`")),
    };
    let declarations: Vec<CapabilityGrantDeclaration> = serde_json::from_str(encoded_catalog)
        .map_err(|error| format!("invalid executable authority catalog: {error}"))?;
    let mut catalog = GrantCatalog::default();
    for declaration in declarations {
        catalog.insert(declaration).map_err(|error| error.to_string())?;
    }
    let grants = resolve_sources(&catalog, sources)?;
    let ceiling = ceiling
        .map(|source| resolve_sources(&catalog, vec![source]))
        .transpose()?;
    let contained = mode == AuthorityMode::Governed || ceiling.is_some();
    let invocation = InvocationAuthority {
        executable_digest: digest.to_owned(),
        mode,
        grants,
        ceiling,
    };
    let policy = serde_json::to_string(&invocation).map_err(|error| error.to_string())?;
    let mut launch = LaunchAuthority {
        decision: InvocationAuthority::decision_link(&policy),
        policy,
        contained,
        read: Vec::new(),
        write: Vec::new(),
        execute: Vec::new(),
        environment: contained.then(Vec::new),
    };
    if contained {
        let source = invocation.into_source(None);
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
    use crate::authority::ScopeValueKind;
    use crate::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

    /// Mint a fixture declaration in the canonical package domain used by the bundled host declarations.
    fn declaration(group: &str, operation: &str, dimensions: &[&str]) -> CapabilityGrantDeclaration {
        let mut identity = CanonicalSymbolId::module_declaration(
            vec!["runtime".into(), "host".into(), group.into()],
            operation,
            SemanticSourceTargetKind::Capability,
            HirSourceSpan::new(1, 2),
        );
        identity.origin = SymbolOrigin::Package {
            library: "incan_stdlib_primitives".into(),
            module_path: vec!["runtime".into(), "host".into(), group.into()],
        };
        CapabilityGrantDeclaration {
            identity,
            scope: dimensions
                .iter()
                .map(|name| ((*name).into(), ScopeValueKind::Text))
                .collect(),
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
}
