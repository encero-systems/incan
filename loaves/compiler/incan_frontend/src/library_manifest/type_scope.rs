//! A Loaf's nominal type scope as records of their own (RFC 179): for each module of the checked API, the type or
//! trait declaration every spelling in it names, so a consumer that needs how one module spells its types reads that
//! module's record by its path, never the Loaf's whole checked API.

use std::collections::{BTreeMap, HashMap, hash_map::Entry};

use incan_lang::lang::standard_packages::standard_package_namespace_policy;
use serde::{Deserialize, Serialize};

use super::{CanonicalIdentityExport, LibraryIdentityGraph};
use crate::api_metadata::{
    ApiDeclaration, CheckedApiMetadataPackage, is_package_root_module, resolve_api_alias_target,
};

/// One module's type scope: each spelling among its declarations that names a type or trait declaration of the Loaf.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleTypeScope {
    /// The module's path below the package root.
    pub module: Vec<String>,
    /// Whether the spellings were followed as a standard package's: with the roots the compiler's namespace policy
    /// gives the package read as its own below `std`. A consumer that binds the Loaf otherwise reads its manifest.
    pub standard: bool,
    /// The declaration each spelling names, by spelling.
    pub names: BTreeMap<String, DeclaredType>,
}

/// The type or trait declaration one spelling names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredType {
    /// The declaring module's path below the package root.
    pub module: Vec<String>,
    /// The declared name.
    pub name: String,
    /// Whether the spelling belongs to the module's declaration scope: a submodule declares it, the Loaf publishes
    /// that declaration, and the package root does not publish the same declaration under the spelling. Any other
    /// spelling is read through the package root's public names.
    pub scoped: bool,
    /// The identity of the declaration the Loaf publishes at its declaring module, so a consumer names the type
    /// without the Loaf's identity graph. A set converted before type scopes carried it has none, and neither has
    /// a declaration the Loaf does not publish; the consumer then reads the manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<CanonicalIdentityExport>,
}

/// The type scope of every module of `api`, in module order. `package` is the Loaf's package name, which roots the
/// public paths of `graph`.
pub fn module_type_scopes(
    api: &CheckedApiMetadataPackage,
    graph: &LibraryIdentityGraph,
    package: &str,
) -> Vec<ModuleTypeScope> {
    let public_path = |segments: &[String], name: &str| {
        std::iter::once(package.to_owned())
            .chain(segments.iter().cloned())
            .chain(std::iter::once(name.to_owned()))
            .collect::<Vec<_>>()
    };
    let mut routes = NominalRoutes::new(api, package);
    let canonical = graph.indexed_public_identities();
    api.modules
        .iter()
        .map(|module| {
            let mut names = BTreeMap::new();
            for declaration in &module.declarations {
                let spelling = declaration.name();
                let Some((declaring, declared)) = routes.resolve(&module.module_path, spelling) else {
                    continue;
                };
                let published = canonical(&public_path(declaring, declared));
                let scoped = !is_package_root_module(declaring)
                    && published.is_some()
                    && canonical(&public_path(&[], spelling)) != published;
                names.insert(
                    spelling.to_owned(),
                    DeclaredType {
                        module: declaring.to_vec(),
                        name: declared.to_owned(),
                        scoped,
                        identity: published
                            .as_ref()
                            .and_then(|published| CanonicalIdentityExport::from_canonical(package, published)),
                    },
                );
            }
            ModuleTypeScope {
                module: module.module_path.clone(),
                standard: standard_package_namespace_policy(package).is_some(),
                names,
            }
        })
        .collect()
}

/// Follow the spelling `name` in the module `module_path` of `api` to its type or trait declaration, returning the
/// declaring module and the declared name.
///
/// An alias, public or private, is followed to its target as the module wrote it, through as many modules as the chain
/// crosses. A standard package spells its own modules below `std`, which its manifest's module paths leave out; the
/// compiler's namespace policy for `package` says which roots are its own. A spelling that reaches no type or trait
/// declaration of this package, such as an import from another package, a function or a cycle, yields `None`.
pub fn nominal_declaration_path(
    api: &CheckedApiMetadataPackage,
    package: &str,
    module_path: &[String],
    name: &str,
) -> Option<(Vec<String>, String)> {
    NominalRoutes::new(api, package)
        .resolve(module_path, name)
        .map(|(module, name)| (module.to_vec(), name.to_owned()))
}

/// A checked source declaration borrowed from the first module at its exact authored path.
struct ScopeDeclaration<'a> {
    module: &'a [String],
    declaration: &'a ApiDeclaration,
    state: RouteState,
}

#[derive(Clone, Copy)]
enum RouteState {
    Pending,
    Visiting,
    Settled(Option<usize>),
}

/// Source-local nominal routes and the compiler's standard-package root policy for interpreting alias targets.
struct NominalRoutes<'a> {
    names: HashMap<&'a [String], HashMap<&'a str, usize>>,
    sources: Vec<ScopeDeclaration<'a>>,
    own_roots: Option<&'static [&'static str]>,
}

impl<'a> NominalRoutes<'a> {
    /// Index each declaration once, preserving the first direct declaration over aliases of the same name.
    fn new(api: &'a CheckedApiMetadataPackage, package: &str) -> Self {
        let mut names = HashMap::new();
        let mut sources: Vec<ScopeDeclaration<'_>> = Vec::new();
        for module in &api.modules {
            let path = module.module_path.as_slice();
            let Entry::Vacant(slot) = names.entry(path) else {
                continue;
            };
            let mut declarations = HashMap::new();
            for declaration in &module.declarations {
                match declarations.entry(declaration.name()) {
                    Entry::Vacant(entry) => {
                        entry.insert(sources.len());
                        sources.push(ScopeDeclaration {
                            module: path,
                            declaration,
                            state: RouteState::Pending,
                        });
                    }
                    Entry::Occupied(entry) => {
                        let selected = &mut sources[*entry.get()].declaration;
                        if matches!(selected, ApiDeclaration::Alias(_))
                            && !matches!(declaration, ApiDeclaration::Alias(_))
                        {
                            *selected = declaration;
                        }
                    }
                }
            }
            slot.insert(declarations);
        }
        Self {
            names,
            sources,
            own_roots: standard_package_namespace_policy(package).map(|policy| policy.namespace_roots.as_slice()),
        }
    }

    /// Select a spelling's nominal owner, sharing both successful and refused alias tails.
    fn resolve(&mut self, module: &[String], name: &str) -> Option<(&'a [String], &'a str)> {
        let start = *self.names.get(module)?.get(name)?;
        let slot = self.resolve_slot(start)?;
        let declaration = &self.sources[slot];
        Some((declaration.module, declaration.declaration.name()))
    }

    /// Follow each unresolved source slot once; an observed cycle cannot identify a nominal owner.
    fn resolve_slot(&mut self, mut slot: usize) -> Option<usize> {
        let mut visited = Vec::new();
        let selected = loop {
            let source = &mut self.sources[slot];
            match source.state {
                RouteState::Settled(winner) => break winner,
                RouteState::Visiting => break None,
                RouteState::Pending => {}
            }
            source.state = RouteState::Visiting;
            visited.push(slot);
            match source.declaration {
                ApiDeclaration::Model(_)
                | ApiDeclaration::Class(_)
                | ApiDeclaration::Enum(_)
                | ApiDeclaration::Newtype(_)
                | ApiDeclaration::TypeAlias(_)
                | ApiDeclaration::Trait(_) => break Some(slot),
                ApiDeclaration::Alias(alias) => {
                    let target = resolve_api_alias_target(source.module, &alias.target_path);
                    let Some(next) = self.alias_slot(&target) else {
                        break None;
                    };
                    slot = next;
                }
                _ => break None,
            }
        };
        for slot in visited {
            self.sources[slot].state = RouteState::Settled(selected);
        }
        selected
    }

    /// Interpret a standard package's own namespace using its registered roots before selecting the checked source.
    fn alias_slot(&self, target: &[String]) -> Option<usize> {
        use incan_lang::lang::stdlib::STDLIB_ROOT;
        let target = match (self.own_roots, target) {
            (Some(roots), [root, member, ..]) if root == STDLIB_ROOT && roots.contains(&member.as_str()) => {
                &target[1..]
            }
            _ => target,
        };
        let (name, module) = target.split_last()?;
        self.names.get(module)?.get(name.as_str()).copied()
    }
}
