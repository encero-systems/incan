//! Project the complete installed standard-library caller namespace from checked declarations and pinned native items.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use incan_frontend::api_metadata::{ApiDeclaration, ApiFunction};
use incan_frontend::library_manifest::{
    CanonicalIdentityExport, CanonicalIdentityOriginExport, LibraryManifest, ProviderOperationMetadata, TypeRef,
};
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustVisibility};
use incan_lang::lang::stdlib;
use incan_semantics_core::authority::CapabilityGrantDeclaration;
use incan_semantics_core::{
    CanonicalSymbolId, SymbolOrigin, body_ir::loaf_symbol_path, stable_identity::StableDeclarationId,
};
use sha2::{Digest, Sha256};
use std::io::Write;

use crate::rust_caller::{
    LoadedCrates, NativeInputs, ProviderAuthority, boundary_call, caller_site, primitive, scalar_scope,
};
use crate::rust_caller_result::CallResult;

/// An authored spelling bound to the same native item Incan itself links, with its checked public source anchor.
struct Export {
    native: String,
    anchor: CanonicalIdentityExport,
    async_output: Option<&'static str>,
    provider: Option<ProviderOperationMetadata>,
    parameters: Vec<String>,
}

/// One declaring source module and function spelling, independently of any namespace that reexports it.
type FunctionKey = (String, Vec<String>, String);

/// The source facts needed where an installed native header preserves neither async mode nor parameter names.
struct FunctionFacts {
    async_output: Option<&'static str>,
    parameters: Vec<String>,
}

/// Find the standard ring's public namespace members and include only items available through native Rust identity.
pub(crate) fn projection(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, receipt] = arguments else {
        return Err("standard caller projection needs the installed native selection and receipt".into());
    };
    let inputs = NativeInputs::read(std::path::Path::new(path))?;
    let StandardManifests {
        candidates,
        functions,
        capabilities,
        operations,
        defaults,
        compiler,
    } = StandardManifests::open(&inputs)?;
    let paths = candidates
        .values()
        .map(|export| export.native.clone())
        .collect::<BTreeSet<_>>();
    let mut loaded = LoadedCrates::new();
    let native = inputs.describe(paths, &mut loaded)?;
    let mut tree = Module::default();
    let mut errors = Module::default();
    let mut anchors = BTreeMap::new();
    let mut modes = BTreeMap::new();
    let mut requirements = HashMap::new();
    let mut abi = Sha256::new();
    for (spelling, mut export) in candidates {
        let Some(item) = native.items.get(&export.native) else {
            continue;
        };
        if item.visibility != RustVisibility::Public {
            continue;
        }
        let name = spelling.last().ok_or("empty standard caller spelling")?;
        let public_path = spelling.join("::");
        export.admit_function(&functions, &operations);
        let mut authority = None;
        let (source, mode) = match &item.kind {
            RustItemKind::Function(function) if !function.is_unsafe => {
                if let Some(operation) = &export.provider {
                    let definition = capabilities
                        .get(&operation.required_capability)
                        .ok_or_else(|| format!("standard caller export `{public_path}` has no admitted capability"))?;
                    authority = Some(standard_authority(&export, function, operation, definition)?);
                }
                if let Some((wrapped, error)) = standard_boundary(
                    &export,
                    &spelling,
                    function,
                    authority.as_ref(),
                    crate::rust_caller_defaults::get(&defaults, &export.anchor),
                    receipt,
                ) {
                    if let Some(error) = error {
                        let error_path = spelling
                            .iter()
                            .cloned()
                            .chain(["CallError".to_owned()])
                            .collect::<Vec<_>>();
                        errors.add(&error_path, error)?;
                    }
                    (
                        wrapped,
                        if export.is_async(function) {
                            "async"
                        } else {
                            "synchronous"
                        },
                    )
                } else if matches!(export.anchor.origin, CanonicalIdentityOriginExport::RustCrate { .. }) {
                    (export.reexport(name), "native")
                } else {
                    continue;
                }
            }
            RustItemKind::Type(_) | RustItemKind::Trait(_) | RustItemKind::Constant { .. } => {
                (export.reexport(name), "native")
            }
            _ => continue,
        };
        let declaration = postcard::to_stdvec(&(&public_path, mode, &item.kind))?;
        abi.update(u64::try_from(declaration.len())?.to_le_bytes());
        abi.update(declaration);
        tree.add(&spelling, source)?;
        if let Some(authority) = authority {
            requirements.insert(public_path.clone(), authority.capability);
        }
        modes.insert(public_path.clone(), mode);
        anchors.insert(public_path, export.anchor);
    }
    if anchors.is_empty() {
        return Err("the installed standard ring has no checked native caller exports".into());
    }
    let mut source = String::new();
    tree.render(&mut source);
    source.push_str("mod __incan_caller_errors {\n");
    errors.render(&mut source);
    source.push_str("}\n");
    let native_externs = inputs.named_transitives(&source, &loaded)?;
    let abi_shape = format!("{:x}", abi.finalize());
    let reply = internal_models::StandardCallerSurface {
        source,
        compiler,
        modes: modes.into_iter().map(|(name, mode)| (name, mode.to_owned())).collect(),
        source_map: anchors
            .into_iter()
            .map(|(name, anchor)| Ok((name, crate::rust_caller::caller_anchor(&anchor)?)))
            .collect::<Result<_, String>>()?,
        host_capabilities: requirements,
        abi_shape,
        native_externs: crate::rust_caller::caller_native_externs(native_externs)?,
    };
    std::io::stdout().write_all(&internal_models::encode_standard_caller_surface(&reply)?)?;
    Ok(())
}

/// All checked source and provider facts selected from the standard ring's manifests.
struct StandardManifests {
    candidates: BTreeMap<Vec<String>, Export>,
    functions: BTreeMap<FunctionKey, Option<FunctionFacts>>,
    capabilities: BTreeMap<CanonicalSymbolId, CapabilityGrantDeclaration>,
    operations: BTreeMap<CanonicalSymbolId, ProviderOperationMetadata>,
    defaults: BTreeMap<String, Vec<String>>,
    compiler: String,
}

impl StandardManifests {
    /// Admit each manifest once and require a common compiler before describing its native items.
    fn open(inputs: &NativeInputs) -> Result<Self, Box<dyn std::error::Error>> {
        let mut candidates = BTreeMap::new();
        let mut compilers = BTreeSet::new();
        let mut capabilities = BTreeMap::new();
        let mut operations = BTreeMap::new();
        let mut functions = BTreeMap::new();
        let mut defaults = BTreeMap::new();
        let mut manifests = BTreeMap::new();
        for path in &inputs.manifests {
            let manifest = LibraryManifest::read_from_path(path)?;
            manifests.insert(manifest.name.clone(), manifest);
        }
        for manifest in manifests.values() {
            collect_exports(manifest, &manifests, &mut candidates)?;
        }
        for manifest in manifests.into_values() {
            collect_functions(&manifest, &mut functions);
            compilers.insert(manifest.incan_version);
            defaults.extend(manifest.contract_metadata.caller_default_docs);
            for definition in manifest.contract_metadata.provider.capability_declarations {
                capabilities.insert(definition.identity.clone(), definition);
            }
            for operation in manifest.contract_metadata.provider.operation_descriptors {
                operations.insert(operation.operation.clone(), operation);
            }
        }
        let [compiler]: [String; 1] = compilers
            .into_iter()
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "standard caller requires one compiler version across its selected packages")?;
        let bound = inputs
            .externs
            .iter()
            .map(|(name, _)| name.as_str())
            .chain(["std", "core", "alloc"])
            .collect::<BTreeSet<_>>();
        candidates.retain(|_, export| {
            export
                .native
                .split_once("::")
                .is_some_and(|(root, _)| bound.contains(root))
        });
        Ok(Self {
            candidates,
            functions,
            capabilities,
            operations,
            defaults,
            compiler,
        })
    }
}

impl Export {
    /// Resolve a source function through its declaring package even when this namespace reexports it.
    fn admit_function(
        &mut self,
        functions: &BTreeMap<FunctionKey, Option<FunctionFacts>>,
        operations: &BTreeMap<CanonicalSymbolId, ProviderOperationMetadata>,
    ) {
        let CanonicalIdentityOriginExport::Package { library, module_path } = &self.anchor.origin else {
            return;
        };
        let key = (
            library.clone(),
            module_path.clone(),
            self.anchor.declaration_name.clone(),
        );
        if let Some(Some(function)) = functions.get(&key) {
            self.async_output = function.async_output;
            self.parameters.clone_from(&function.parameters);
        }
        self.provider = self
            .anchor
            .hydrate()
            .and_then(|identity| operations.get(&identity))
            .cloned();
    }

    /// An emitted Incan future retains the authoring mode even when its native function returns an opaque value.
    fn is_async(&self, native: &RustFunctionSig) -> bool {
        native.is_async || self.async_output.is_some()
    }

    /// Keep a nominal or existing Rust-native API attached to its original Rust definition.
    fn reexport(&self, name: &str) -> String {
        format!("pub use ::{} as r#{name};\n", self.native)
    }
}

/// Wrap Incan-authored standard functions using their native signature and the common caller policy.
fn standard_boundary(
    export: &Export,
    spelling: &[String],
    function: &RustFunctionSig,
    authority: Option<&ProviderAuthority>,
    default_docs: &[String],
    receipt: &str,
) -> Option<(String, Option<String>)> {
    let CanonicalIdentityOriginExport::Package { library, .. } = &export.anchor.origin else {
        return None;
    };
    let binders = crate::rust_caller_open::generic_arguments(function);
    let predicates = crate::rust_caller_open::predicates(function, None).ok()?;
    let result = export.async_output.unwrap_or(&function.return_type);
    if result.contains("impl ") || result.contains("'") || result.contains('&') {
        return None;
    }
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();
    for (index, parameter) in function.params.iter().enumerate() {
        let ty = &parameter.type_display;
        if ty.contains("impl ") || ty.contains("'") {
            return None;
        }
        let binding = format!("arg{index}");
        parameters.push(format!("{binding}: {ty}"));
        arguments.push(binding);
    }
    let name = spelling.last()?;
    let path = format!("incan::{}", spelling.join("::"));
    let site = caller_site(library, name, &path, &export.anchor, receipt);
    let guard = authority.map_or_else(String::new, |authority| authority.guard(&site));
    let application = if binders.is_empty() {
        String::new()
    } else {
        format!("::{binders}")
    };
    let expression = format!("::{}{application}({})", export.native, arguments.join(", "));
    let (mode, body) = boundary_call(&site, &expression, export.is_async(function));
    let result = CallResult::new(result);
    let module = spelling
        .iter()
        .map(|part| format!("r#{part}"))
        .collect::<Vec<_>>()
        .join("::");
    let error_module = format!("crate::__incan_caller_errors::{module}");
    let docs = crate::rust_caller_defaults::attributes(default_docs);
    Some((
        format!(
            "{docs}pub {mode}fn r#{name}{binders}({}) -> {}{predicates} {{ {guard}{} }}\n",
            parameters.join(", "),
            result.signature(&error_module),
            result.body(&body, &error_module),
        ),
        result.error_declaration(&path),
    ))
}

/// Bind checked provider-scope names to the native standard function's corresponding parameter slots.
fn standard_authority(
    export: &Export,
    function: &RustFunctionSig,
    operation: &ProviderOperationMetadata,
    definition: &CapabilityGrantDeclaration,
) -> Result<ProviderAuthority, Box<dyn std::error::Error>> {
    if export.parameters.len() != function.params.len() && !definition.scope.is_empty() {
        return Err(format!(
            "standard export `{}` has no checked scope parameters",
            export.anchor.declaration_name
        )
        .into());
    }
    let mut scope = Vec::new();
    for (index, (name, parameter)) in export.parameters.iter().zip(&function.params).enumerate() {
        if definition.scope.contains_key(name) {
            let scalar = scalar_scope(&parameter.type_display)
                .ok_or_else(|| format!("standard scope parameter `{name}` has no admitted native carrier"))?;
            scope.push((name.clone(), index, scalar));
        }
    }
    Ok(ProviderAuthority::new(operation, scope)?)
}

/// Name the native item behind a checked declaration. The package that declares a function emits it under a name that
/// carries its source signature, which that package's own manifest records.
fn native_item(canonical: &CanonicalSymbolId, manifests: &BTreeMap<String, LibraryManifest>) -> Option<String> {
    let library = match &canonical.origin {
        SymbolOrigin::Package { library, .. } => library,
        SymbolOrigin::RustCrate(path) => return Some(path.join("::")),
        _ => return None,
    };
    let signature = match manifests.get(library) {
        Some(declaring) => declaring
            .contract_metadata
            .identity_graph
            .function_source_signature(canonical)
            .ok()?
            .cloned(),
        None => None,
    };
    loaf_symbol_path(&StableDeclarationId::from_canonical(canonical, signature, None)?)
}

/// Use only package-owned, public namespace bindings admitted by the standard library registry.
fn collect_exports(
    manifest: &LibraryManifest,
    manifests: &BTreeMap<String, LibraryManifest>,
    candidates: &mut BTreeMap<Vec<String>, Export>,
) -> Result<(), Box<dyn std::error::Error>> {
    let graph = &manifest.contract_metadata.identity_graph;
    for entries in graph
        .exports
        .chunk_by(|left, right| left.public_path == right.public_path)
    {
        let Some((entry, others)) = entries.split_first() else {
            continue;
        };
        let [package, namespace, tail @ .., name] = entry.public_path.as_slice() else {
            continue;
        };
        let Some(namespace_spec) = stdlib::find_namespace(namespace) else {
            continue;
        };
        if namespace_spec.package != Some(package.as_str()) || namespace_spec.typechecker_only {
            continue;
        }
        let mut tail = tail;
        if tail.last().is_some_and(|last| last == "prelude") {
            tail = &tail[..tail.len() - 1];
        }
        if !tail.is_empty() && !namespace_spec.submodules.contains(&tail.join(".").as_str()) {
            continue;
        }
        let Some(anchor) = entry.canonical.as_ref() else {
            continue;
        };
        if others.iter().any(|other| other.canonical.as_ref() != Some(anchor)) {
            continue;
        }
        let Some(canonical) = anchor.hydrate() else {
            continue;
        };
        let Some(native) = native_item(&canonical, manifests) else {
            continue;
        };
        let spelling = [stdlib::STDLIB_ROOT.to_owned(), namespace.clone()]
            .into_iter()
            .chain(tail.iter().cloned())
            .chain([name.clone()])
            .collect::<Vec<_>>();
        if let Some(previous) = candidates.get(&spelling) {
            if previous.native != native {
                return Err(format!("ambiguous standard caller export `{}`", spelling.join("::")).into());
            }
            continue;
        }
        candidates.insert(
            spelling,
            Export {
                native,
                anchor: anchor.clone(),
                async_output: None,
                parameters: Vec::new(),
                provider: None,
            },
        );
    }
    Ok(())
}

/// Retain async and scoped authority facts once per declaring source package and refuse ambiguous overload keys.
fn collect_functions(manifest: &LibraryManifest, functions: &mut BTreeMap<FunctionKey, Option<FunctionFacts>>) {
    let Some(api) = &manifest.contract_metadata.api else {
        return;
    };
    let provider_names = manifest
        .contract_metadata
        .provider
        .operation_descriptors
        .iter()
        .map(|operation| operation.operation.declaration_name.as_str())
        .collect::<BTreeSet<_>>();
    for module in &api.modules {
        for item in &module.declarations {
            let ApiDeclaration::Function(function) = item else {
                continue;
            };
            if !function.is_async && !provider_names.contains(function.name.as_str()) {
                continue;
            }
            let key = (manifest.name.clone(), module.module_path.clone(), function.name.clone());
            functions
                .entry(key)
                .and_modify(|previous| *previous = None)
                .or_insert_with(|| {
                    Some(FunctionFacts {
                        async_output: checked_async_output(function),
                        parameters: function.params.iter().map(|parameter| parameter.name.clone()).collect(),
                    })
                });
        }
    }
}

/// Recover primitive async results from the checked source surface when rustc describes only the emitted future.
fn checked_async_output(function: &ApiFunction) -> Option<&'static str> {
    if !function.is_async {
        return None;
    }
    let TypeRef::Named { name, origin: None } = &function.return_type else {
        return None;
    };
    primitive(name)
}

/// The public module tree keeps each checked standard namespace independent of its physical provider Loaf.
#[derive(Default)]
struct Module {
    children: BTreeMap<String, Module>,
    exports: BTreeMap<String, String>,
}

impl Module {
    /// Add one checked native item to the namespace where Rust users discover it.
    fn add(&mut self, spelling: &[String], source: String) -> Result<(), Box<dyn std::error::Error>> {
        let (name, namespaces) = spelling.split_last().ok_or("empty standard caller spelling")?;
        let mut selected = self;
        for namespace in namespaces {
            selected = selected.children.entry(namespace.clone()).or_default();
        }
        selected.exports.insert(name.clone(), source);
        Ok(())
    }

    /// Write public native reexports and wrappers under the installed namespace tree.
    fn render(&self, source: &mut String) {
        for item in self.exports.values() {
            source.push_str(item);
        }
        for (name, child) in &self.children {
            source.push_str(&format!("pub mod r#{name} {{\n"));
            child.render(source);
            source.push_str("}\n");
        }
    }
}
