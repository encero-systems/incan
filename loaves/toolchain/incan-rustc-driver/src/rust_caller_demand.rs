//! Select open publication from checked types reachable through source-selected Rust caller paths.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use incan_frontend::library_manifest::{FieldExport, LibraryManifest, MemberVisibilityExport, TypeRef};
use incan_semantics_core::SymbolOrigin;

/// Report the complete inventory once per checked interface, independently of any Rust unit's use of it.
pub(crate) fn inventory(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("caller publication demand needs one checked library interface".into());
    };
    let manifest = LibraryManifest::read_from_path(Path::new(path))?;
    let reply = internal_models::CallerInventory {
        names: checked_inventory(&manifest).into_iter().map(str::to_owned).collect(),
    };
    std::io::stdout().write_all(&internal_models::encode_caller_inventory(&reply)?)?;
    Ok(())
}

/// One cold provider request carrying the Rust references and a private receipt destination.
pub(crate) struct Activation(internal_models::CallerActivationRequest);

impl Activation {
    /// Read the matched Oven's typed request without interpreting an earlier representation.
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let data = crate::frontend::native_request_bytes(path)?;
        Ok(Self(internal_models::decode_caller_activation_request(&data)?))
    }

    /// Apply checked caller demand before lowering or rustc and publish the complete declaration inventory.
    pub(crate) fn select(self, manifest: &LibraryManifest, mixed: bool) -> Result<bool, Box<dyn std::error::Error>> {
        let inventory = checked_inventory(manifest);
        let names = self.0.names.into_iter().collect::<BTreeSet<_>>();
        let demand = inventory.iter().find(|name| names.contains(**name));
        if let Some(name) = demand.filter(|_| mixed) {
            return Err(format!("mixed Rust and Incan library `{}` cannot publish open callable demand from `{name}` in its existing Rust session", manifest.name).into());
        }
        let open = demand.is_some();
        let result = internal_models::CallerActivationResult {
            opened: open,
            inventory: inventory.into_iter().map(str::to_owned).collect(),
        };
        let receipt = Path::new(&self.0.receipt);
        let directory = receipt
            .parent()
            .ok_or("caller activation receipt has no request directory")?;
        let mut output = tempfile::NamedTempFile::new_in(directory)?;
        output.write_all(&internal_models::encode_caller_activation_result(&result)?)?;
        crate::adapter::publish_staged(output, receipt)?;
        Ok(open)
    }
}

/// Share the same checked selection between a new provider and one that already published its interface.
fn checked_inventory(manifest: &LibraryManifest) -> BTreeSet<&str> {
    let surface = Surface::new(manifest);
    let mut demands = BTreeSet::new();
    for (&name, root) in &surface.exports {
        if surface.open.contains(name) || root.iter().any(|ty| surface.exposes(ty, &mut BTreeSet::new())) {
            demands.insert(name);
        }
    }
    demands.extend(surface.open);
    demands
}

/// Checked local types and reachable fields, indexed once for all syntactic caller paths.
struct Surface<'a> {
    package: &'a str,
    open: BTreeSet<&'a str>,
    exports: BTreeMap<&'a str, Vec<&'a TypeRef>>,
}

impl<'a> Surface<'a> {
    /// Gather public shape roots. Private fields and foreign declarations cannot activate this provider.
    fn new(manifest: &'a LibraryManifest) -> Self {
        let mut view = Self {
            package: &manifest.name,
            open: BTreeSet::new(),
            exports: BTreeMap::new(),
        };
        let exports = &manifest.exports;
        for model in &exports.models {
            view.nominal(&model.name, !model.type_params.is_empty(), &model.fields);
        }
        for class in &exports.classes {
            view.nominal(&class.name, !class.type_params.is_empty(), &class.fields);
        }
        for value in &exports.enums {
            if !value.type_params.is_empty() {
                view.open.insert(&value.name);
            }
            view.exports.insert(
                &value.name,
                value.variants.iter().flat_map(|variant| &variant.fields).collect(),
            );
        }
        for value in &exports.newtypes {
            if !value.type_params.is_empty() {
                view.open.insert(&value.name);
            }
            view.exports.insert(&value.name, vec![&value.underlying]);
        }
        for function in &exports.functions {
            view.function(&function.name, function);
        }
        for alias in &exports.aliases {
            if let Some(function) = &alias.projected_function {
                view.function(&alias.name, function);
            } else if let Some(ty) = &alias.projected_type {
                view.exports.insert(&alias.name, vec![ty]);
            }
        }
        for alias in &exports.type_aliases {
            view.exports.insert(&alias.name, vec![&alias.target]);
        }
        view.open.retain(|name| {
            manifest.contract_metadata.identity_graph.canonical_for_public_name(name).is_some_and(|identity| {
                matches!(identity.origin, SymbolOrigin::Package { library, .. } if library == manifest.name)
            })
        });
        view
    }

    /// Include the checked parameter and result types at the function boundary.
    fn function(&mut self, name: &'a str, function: &'a incan_frontend::library_manifest::FunctionExport) {
        if !function.type_params.is_empty() {
            self.open.insert(name);
        }
        self.exports.insert(
            name,
            function
                .params
                .iter()
                .map(|parameter| &parameter.ty)
                .chain([&function.return_type])
                .collect(),
        );
    }

    /// A named generic nominal includes its inherent methods even when a caller names only the type.
    fn nominal(&mut self, name: &'a str, generic: bool, fields: &'a [FieldExport]) {
        if generic {
            self.open.insert(name);
        }
        self.exports.insert(
            name,
            fields
                .iter()
                .filter(|field| field.visibility == MemberVisibilityExport::Public)
                .map(|field| &field.ty)
                .collect(),
        );
    }

    /// Follow the checked type graph through public fields, terminating recursive nominal declarations.
    fn exposes(&self, ty: &'a TypeRef, visited: &mut BTreeSet<&'a str>) -> bool {
        match ty {
            TypeRef::Named { name, origin } | TypeRef::Applied { name, origin, .. } => {
                let local = origin
                    .as_ref()
                    .map_or(Some(name.as_str()), |origin| match &origin.canonical.origin {
                        incan_frontend::library_manifest::CanonicalIdentityOriginExport::Package {
                            library, ..
                        } if library == self.package => Some(origin.canonical.declaration_name.as_str()),
                        _ => None,
                    });
                local.is_some_and(|name| {
                    self.open.contains(name)
                        || visited.insert(name)
                            && self
                                .exports
                                .get(name)
                                .is_some_and(|fields| fields.iter().any(|field| self.exposes(field, visited)))
                }) || matches!(ty, TypeRef::Applied { args, .. } if args.iter().any(|arg| self.exposes(arg, visited)))
            }
            TypeRef::Ref { inner }
            | TypeRef::TypeToken { inner }
            | TypeRef::MutParam { inner }
            | TypeRef::Ownership { inner, .. }
            | TypeRef::SignatureParam { inner, .. } => self.exposes(inner, visited),
            TypeRef::Tuple { elements } => elements.iter().any(|element| self.exposes(element, visited)),
            TypeRef::Function { params, return_type } => params
                .iter()
                .chain([return_type.as_ref()])
                .any(|ty| self.exposes(ty, visited)),
            TypeRef::NativeUnion(union) => union.members.iter().any(|ty| self.exposes(ty, visited)),
            _ => false,
        }
    }
}
