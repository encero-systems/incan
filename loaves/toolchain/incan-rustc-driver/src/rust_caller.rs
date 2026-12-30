//! Project authored Rust caller references and their checked Incan declaration identities for Oven.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use incan_frontend::library_manifest::{
    CanonicalIdentityExport, CanonicalIdentityOriginExport, FunctionExport, LibraryManifest, MemberVisibilityExport,
    NominalTypeOriginExport, OwnershipExport, ProviderOperationMetadata, TypeRef,
};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::ownership_metadata::SourceSlot;
use incan_frontend::rust_abi_cache::NativeFacts;
use incan_lang::interop::{RustFunctionSig, RustItemKind};
use incan_lang::lang::types::{BuiltinTypeName, CollectionTypeId, StringLikeId, builtin_type_name, numerics};
use incan_semantics_core::authority::{AuthorityRequest, CapabilityGrantDeclaration, capability_policy_path};
use incan_semantics_core::body_ir::loaf_item_path;
use incan_semantics_core::{BORROWING_CALLABLE_STORAGE, MUTABLE_CALLABLE_STORAGE, OWNED_CALLABLE_STORAGE};

use std::io::Write;

use crate::rust_caller_callback::Callback;
use crate::rust_caller_references::{collect_references, is_name, rust_tokens};
use crate::rust_caller_result::CallResult;

pub(super) const CALLER_MODULE: &str = "caller";
pub(super) const INCAN_MODULE: &str = "incan";
pub(super) const BLOCKING_MODULE: &str = "blocking";
const CALLEE_CRATE: &str = "__incan_callee";
pub(crate) const SUPPORT_CRATE: &str = incan_lang::lang::stdlib::facets::PRIMITIVES;

/// One verified native closure that the carrier and Rust ABI probe both use.
pub(crate) struct NativeInputs {
    pub(crate) sysroot: PathBuf,
    pub(crate) target: String,
    pub(crate) externs: Vec<(String, PathBuf)>,
    pub(crate) search: Vec<PathBuf>,
    pub(crate) manifests: Vec<PathBuf>,
}

/// Exact archives reached by the pinned Rust signature inspection for a caller carrier.
pub(crate) type LoadedCrates = BTreeMap<String, BTreeSet<PathBuf>>;

impl NativeInputs {
    /// Admit the matched Oven's typed closure and move its path facts into the native probe API.
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let bytes = crate::frontend::native_request_bytes(path)?;
        let request = internal_models::decode_caller_native_selection(&bytes)?;
        Ok(Self {
            sysroot: request.sysroot.into(),
            target: request.target,
            externs: request
                .externs
                .into_iter()
                .map(|(name, path)| (name, path.into()))
                .collect(),
            search: request.search.into_iter().map(PathBuf::from).collect(),
            manifests: request.manifests.into_iter().map(PathBuf::from).collect(),
        })
    }

    /// Ask pinned rustc for the abbreviated headers of the emitted native items under their exact selected bindings.
    pub(crate) fn describe(
        &self,
        paths: BTreeSet<String>,
        loaded: &mut LoadedCrates,
    ) -> Result<NativeFacts, Box<dyn std::error::Error>> {
        use crate::rust_facts::{RustFactsRequest, RustFactsScope, TypeRouteDemand};
        let roots = paths
            .iter()
            .filter_map(|path| path.split_once("::").map(|(root, _)| root.to_owned()))
            .collect::<BTreeSet<_>>();
        let index = LoafIndex::new([])?;
        let request = RustFactsRequest {
            sysroot: &self.sysroot,
            target: Some(&self.target),
            externs: &self.externs,
            search: &self.search,
            scope: RustFactsScope::Paths {
                paths,
                naming_roots: roots,
                depth: 0,
                routes: TypeRouteDemand {
                    index: &index,
                    types: BTreeSet::new(),
                    missing: BTreeSet::new(),
                },
            },
        };
        Ok(crate::rust_facts::extract_caller_facts(request, loaded)?)
    }

    /// Make a loaded transitive crate directly nameable only when the rendered carrier refers to its root.
    pub(crate) fn named_transitives(
        &self,
        source: &str,
        loaded: &LoadedCrates,
    ) -> Result<BTreeMap<String, PathBuf>, Box<dyn std::error::Error>> {
        let direct = self
            .externs
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<BTreeSet<_>>();
        let tokens = rust_tokens(source);
        let mut selected = BTreeMap::new();
        for (index, window) in tokens.windows(5).enumerate() {
            let [":", ":", name, ":", ":"] = window else {
                continue;
            };
            if direct.contains(name) || matches!(*name, "std" | "core" | "alloc") {
                continue;
            }
            let previous = index.checked_sub(1).map(|previous| tokens[previous]);
            if previous.is_some_and(|token| {
                token != "as" && token != "use" && token.ends_with(|ch: char| ch.is_alphanumeric() || ch == '_')
            }) {
                continue;
            }
            let Some(paths) = loaded.get(*name) else {
                continue;
            };
            if paths.len() != 1 {
                return Err(format!("Rust caller signature names ambiguous native crate `{name}`").into());
            }
            if let Some(path) = paths.first() {
                selected.entry((*name).to_owned()).or_insert_with(|| path.clone());
            }
        }
        Ok(selected)
    }
}

/// Read only the Rust files Oven selected for the request. The compiler's lexer owns identifier, literal and comment
/// boundaries so references in documentation and string data cannot reserve a caller export.
pub(crate) fn references(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut references = BTreeMap::<String, BTreeMap<String, String>>::new();
    for path in arguments {
        let source = fs::read_to_string(path)?;
        collect_references(&source, path, &mut references);
    }
    std::io::stdout().write_all(&internal_models::encode_caller_references(
        &internal_models::CallerReferences {
            // The Incan Dict ABI owns hash maps; move the lexer indexes without copying their strings.
            references: references
                .into_iter()
                .map(|(alias, sites)| (alias, sites.into_iter().collect()))
                .collect(),
        },
    )?)?;
    Ok(())
}

/// Validate the requested exports against the ordinary checked native facade, and select their canonical source map.
/// The generated projection uses these names through Rust's native types and carries no frontend or HIR state.
pub(crate) fn exports(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, receipt, selection, crate_name, requests @ ..] = arguments else {
        return Err("caller projection needs one checked library and its exact native selection and receipt".into());
    };
    let manifest = LibraryManifest::read_from_path(Path::new(path))?;
    let surface = CallerSurface::new(&manifest);
    let mut names = BTreeSet::new();
    let mut blocking = BTreeSet::new();
    for request in requests {
        if let Some((BLOCKING_MODULE, name)) = request.split_once("::") {
            if !surface.function(name).is_some_and(|function| function.is_async) {
                return Err(format!(
                    "Loaf `{}`: blocking caller export `{name}` must be async",
                    manifest.name
                )
                .into());
            }
            blocking.insert(name);
            names.insert(name.to_owned());
        } else {
            names.insert(request.clone());
        }
    }
    let names = names.into_iter().collect::<Vec<_>>();
    let mut source_map = BTreeMap::new();
    for name in &names {
        let canonical = surface
            .select(name)
            .map_err(|reason| format!("Loaf `{}` cannot project `{name}`: {reason}", manifest.name))?;
        source_map.insert(name, canonical);
    }
    let native = NativeInputs::read(Path::new(selection))?;
    let mut loaded = LoadedCrates::new();
    let signatures = carrier_signatures(&surface, &names, crate_name, &native, &mut loaded)?;
    let authorities = provider_authorities(&surface, &source_map, &native)?;
    let source = carrier_source(&surface, &source_map, &signatures, &authorities, &blocking, receipt)?;
    let native_externs = native.named_transitives(&source, &loaded)?;
    let reply = internal_models::LibraryCallerSurface {
        package: manifest.name.clone(),
        version: manifest.version.clone(),
        compiler: manifest.incan_version.clone(),
        manifest_format: i128::from(manifest.manifest_format),
        source_map: source_map
            .into_iter()
            .map(|(name, anchor)| Ok((name.clone(), caller_anchor(anchor)?)))
            .collect::<Result<_, String>>()?,
        exports: export_metadata(&surface, &names, &authorities, &signatures, &blocking)?,
        types: nominal_metadata(&surface, &names)?,
        source,
        native_externs: caller_native_externs(native_externs)?,
        callee_extern: CALLEE_CRATE.into(),
    };
    std::io::stdout().write_all(&internal_models::encode_library_caller_surface(&reply)?)?;
    Ok(())
}

/// Inspect only the selected functions. Nominal reexports need no probe, since the carrier preserves their identity.
fn carrier_signatures(
    surface: &CallerSurface<'_>,
    names: &[String],
    crate_name: &str,
    inputs: &NativeInputs,
    loaded: &mut LoadedCrates,
) -> Result<BTreeMap<String, RustFunctionSig>, Box<dyn std::error::Error>> {
    let functions = names.iter().filter(|name| surface.function(name).is_some());
    let paths = functions
        .clone()
        .map(|name| format!("{crate_name}::{name}"))
        .collect::<BTreeSet<_>>();
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut native = inputs.describe(paths, loaded)?;
    let mut selected = BTreeMap::new();
    for name in functions {
        let path = format!("{crate_name}::{name}");
        let Some(item) = native.items.remove(&path) else {
            return Err(format!("the pinned compiler found no native implementation of caller export `{name}`").into());
        };
        let RustItemKind::Function(function) = item.kind else {
            return Err(format!("caller export `{name}` does not select a native free function").into());
        };
        if function.is_unsafe {
            return Err(format!("caller export `{name}` must select a safe native function").into());
        }
        selected.insert(name.clone(), function);
    }
    Ok(selected)
}

/// Read the eligible boundary directly from checked declarations, before a Rust unit has selected any of them.
pub(crate) fn eligibility(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("caller eligibility needs one checked Incan library interface".into());
    };
    let manifest = LibraryManifest::read_from_path(Path::new(path))?;
    let surface = CallerSurface::new(&manifest);
    let names = manifest
        .contract_metadata
        .identity_graph
        .exports
        .iter()
        .filter(|entry| entry.public_path.len() == 2)
        .map(|entry| entry.public_name.as_str())
        .collect::<BTreeSet<_>>();
    let mut eligible = HashMap::new();
    let mut refused = HashMap::new();
    for name in names {
        match surface.select(name) {
            Ok(anchor) => {
                eligible.insert(name.to_owned(), caller_anchor(anchor)?);
            }
            Err(reason) => {
                refused.insert(name.to_owned(), reason);
            }
        };
    }
    let reply = internal_models::CallerEligibility {
        package: manifest.name,
        version: manifest.version,
        eligible,
        ineligible: refused,
    };
    std::io::stdout().write_all(&internal_models::encode_caller_eligibility(&reply)?)?;
    Ok(())
}

/// Preserve each checked declaration fact without a JSON or display-name identity projection.
pub(crate) fn caller_anchor(anchor: &CanonicalIdentityExport) -> Result<internal_models::CallerAnchor, String> {
    use incan_frontend::library_manifest::CanonicalIdentityNamespaceExport;
    let (origin, library, module_path, path) = match &anchor.origin {
        CanonicalIdentityOriginExport::Package { library, module_path } => {
            ("package", library.clone(), module_path.clone(), Vec::new())
        }
        CanonicalIdentityOriginExport::RustCrate { path } => ("rust_crate", String::new(), Vec::new(), path.clone()),
        CanonicalIdentityOriginExport::Builtin => ("builtin", String::new(), Vec::new(), Vec::new()),
    };
    let namespace = match anchor.namespace {
        CanonicalIdentityNamespaceExport::OrdinaryLexical => "ordinary_lexical",
        CanonicalIdentityNamespaceExport::Member => "member",
        CanonicalIdentityNamespaceExport::ModulePath => "module_path",
    };
    Ok(internal_models::CallerAnchor {
        namespace: namespace.into(),
        origin: origin.into(),
        library,
        module_path,
        path,
        declaration_name: anchor.declaration_name.clone(),
        kind: anchor.kind.clone(),
        expansion: anchor.declaration_span.expansion.map(|bytes| bytes.to_vec()),
        start: i128::from(anchor.declaration_span.start),
        end: i128::from(anchor.declaration_span.end),
    })
}

/// One checked public API with its ordinary Rust facade. Selection and discovery use the same eligibility rules.
struct CallerSurface<'a> {
    manifest: &'a LibraryManifest,
    native_names: BTreeSet<&'a str>,
}

impl<'a> CallerSurface<'a> {
    /// Index the names made available by native publication without inferring Rust identity from authored aliases.
    fn new(manifest: &'a LibraryManifest) -> Self {
        Self {
            manifest,
            native_names: crate::library_exports::public_names(manifest),
        }
    }

    /// Check the signature before asking rustc to materialize the projection and return its public source anchor.
    fn select(&self, name: &str) -> Result<&'a CanonicalIdentityExport, String> {
        let graph = &self.manifest.contract_metadata.identity_graph;
        let canonical = graph
            .entry_for_public_name(name)
            .and_then(|entry| entry.canonical.as_ref())
            .filter(|_| graph.canonical_for_public_name(name).is_some())
            .ok_or_else(|| "no unique checked public Incan export has that name".to_owned())?;
        if let Some(function) = self.function(name) {
            if !function.type_params.is_empty() {
                match crate::library_exports::native_open(self.manifest, name) {
                    Some("") => {}
                    Some(reason) => return Err(reason.to_owned()),
                    None => return Err(self.generic_function_refusal(function)),
                }
            }
            for parameter in &function.params {
                if !function.type_params.is_empty()
                    && let Some(callback) = Callback::checked(&parameter.ty)
                {
                    callback
                        .signature(|ty| self.rust_type(ty))
                        .map_err(|reason| format!("parameter `{}`: {reason}", parameter.name))?;
                    continue;
                }
                self.rust_type(&parameter.ty)
                    .map_err(|reason| format!("parameter `{}`: {reason}", parameter.name))?;
            }
            self.rust_type(&function.return_type)
                .map_err(|reason| format!("return type: {reason}"))?;
        } else {
            self.nominal_type(name)?;
        }
        if !self.native_names.contains(name) && self.generic_nominal_arity(name).is_none() {
            return Err("the checked Incan export has no native Rust item".into());
        }
        Ok(canonical)
    }

    /// Give aliases the signature selected by Incan checking, never a signature reconstructed from Rust source.
    fn function(&self, name: &str) -> Option<&'a FunctionExport> {
        let exports = &self.manifest.exports;
        exports.functions.iter().find(|item| item.name == name).or_else(|| {
            exports
                .aliases
                .iter()
                .find(|item| item.name == name)
                .and_then(|item| item.projected_function.as_ref())
        })
    }

    /// Identify an open nominal layout already emitted by the declaring Loaf under its canonical native name.
    fn generic_nominal_arity(&self, name: &str) -> Option<usize> {
        let exports = &self.manifest.exports;
        exports
            .models
            .iter()
            .map(|value| (&value.name, value.type_params.len()))
            .chain(
                exports
                    .classes
                    .iter()
                    .map(|value| (&value.name, value.type_params.len())),
            )
            .chain(exports.enums.iter().map(|value| (&value.name, value.type_params.len())))
            .chain(
                exports
                    .newtypes
                    .iter()
                    .filter(|value| !value.is_rusttype)
                    .map(|value| (&value.name, value.type_params.len())),
            )
            .find_map(|(public, arity)| (public == name && arity != 0).then_some(arity))
    }

    /// Diagnose a source-only trait bound before reporting the missing open executable body.
    fn generic_function_refusal(&self, function: &FunctionExport) -> String {
        let graph = &self.manifest.contract_metadata.identity_graph;
        for bound in function.type_params.iter().flat_map(|parameter| &parameter.bounds) {
            if graph.canonical_for_public_name(&bound.name).is_some_and(|identity| {
                identity.kind == incan_semantics_core::SemanticSourceTargetKind::Trait
                    && matches!(identity.origin, incan_semantics_core::SymbolOrigin::Package { .. })
            }) {
                let name = bound.source_name.as_deref().unwrap_or(&bound.name);
                return format!("bound `{name}` has no Rust trait the host can name");
            }
        }
        "the selected provider has no open native executable body for this generic function".into()
    }

    /// Name the producer's one public generic layout without adding a facade to Incan-only builds.
    fn generic_nominal_path(&self, name: &str) -> Result<String, String> {
        let canonical = self
            .manifest
            .contract_metadata
            .identity_graph
            .canonical_for_public_name(name)
            .ok_or("generic type has no canonical native declaration")?;
        let stable = incan_semantics_core::stable_identity::StableDeclarationId::from_canonical(&canonical, None, None)
            .ok_or("generic type has no stable native declaration")?;
        let native = incan_semantics_core::encode_emitted_symbol(&stable);
        Ok(format!("::{CALLEE_CRATE}::{native}"))
    }

    /// Match a checked provider policy by its declaration identity, which remains the same through a public alias.
    fn operation(&self, anchor: &CanonicalIdentityExport) -> Option<&'a ProviderOperationMetadata> {
        let identity = anchor.hydrate()?;
        self.manifest
            .contract_metadata
            .provider
            .operation_descriptors
            .iter()
            .find(|operation| operation.operation == identity)
    }

    /// Keep a nominal type's native identity. A native alias is admitted only through its checked backing type.
    fn nominal_type(&self, name: &str) -> Result<String, String> {
        let exports = &self.manifest.exports;
        if self.generic_nominal_arity(name).is_some() {
            return self.generic_nominal_path(name);
        }
        if let Some(item) = exports
            .newtypes
            .iter()
            .find(|item| item.name == name && item.is_rusttype)
        {
            return self.rust_type(&item.underlying);
        }
        let known = exports.models.iter().any(|item| item.name == name)
            || exports.traits.iter().any(|item| item.name == name)
            || exports.classes.iter().any(|item| item.name == name)
            || exports.enums.iter().any(|item| item.name == name)
            || exports.newtypes.iter().any(|item| item.name == name)
            || exports
                .aliases
                .iter()
                .any(|item| item.name == name && matches!(item.projected_type, Some(TypeRef::Named { .. })));
        if !known || !self.native_names.contains(name) {
            return Err(format!("`{name}` has no checked public native type in this Loaf"));
        }
        Ok(format!("::{CALLEE_CRATE}::r#{name}"))
    }

    /// Spell only native-identical checked types. Unknown, captured, or unsupported forms fail during facet selection.
    fn rust_type(&self, ty: &TypeRef) -> Result<String, String> {
        match ty {
            TypeRef::Named { name, origin: None } => {
                if let Some(primitive) = primitive(name) {
                    return Ok(primitive.into());
                }
                self.nominal_type(name)
            }
            TypeRef::Applied {
                name,
                args,
                origin: None,
            } => self.collection(name, args),
            TypeRef::Tuple { elements } => self.tuple(elements),
            TypeRef::Ref { inner } => self.borrowed(inner, false),
            TypeRef::Ownership { mode, inner } => {
                use incan_lang::lang::types::ownership::OwnershipMode;
                match mode {
                    OwnershipMode::Owned => self.rust_type(inner),
                    OwnershipMode::Borrowed => self.borrowed(inner, false),
                    OwnershipMode::BorrowedMut | OwnershipMode::Reference => self.borrowed(inner, true),
                }
            }
            TypeRef::RustPath { path } => host_rust_type(path),
            TypeRef::Function { .. } => {
                Err("callable invocation requires a declared Rust Fn, FnMut, or FnOnce boundary matching the checked callable".into())
            }
            TypeRef::TypeParam { name } => Ok(name.clone()),
            TypeRef::Named {
                origin: Some(origin), ..
            } => foreign_nominal(origin),
            TypeRef::Applied {
                origin: Some(origin),
                args,
                ..
            } => Ok(format!("{}<{}>", foreign_nominal(origin)?, self.types(args)?)),
            _ => Err("this checked type has no public Rust boundary representation".into()),
        }
    }

    /// Keep Rust's native containers and validate every nested argument with the same boundary rules.
    fn collection(&self, name: &str, arguments: &[TypeRef]) -> Result<String, String> {
        let head = match builtin_type_name(name) {
            Some(BuiltinTypeName::Collection(CollectionTypeId::List)) => "::std::vec::Vec",
            Some(BuiltinTypeName::Collection(CollectionTypeId::Dict)) => "::std::collections::HashMap",
            Some(BuiltinTypeName::Collection(CollectionTypeId::Set)) => "::std::collections::HashSet",
            Some(BuiltinTypeName::Collection(CollectionTypeId::Option)) => "::core::option::Option",
            Some(BuiltinTypeName::Collection(CollectionTypeId::Result)) => "::core::result::Result",
            Some(BuiltinTypeName::Collection(CollectionTypeId::Tuple)) => return self.tuple(arguments),
            _ if matches!(
                name,
                OWNED_CALLABLE_STORAGE | BORROWING_CALLABLE_STORAGE | MUTABLE_CALLABLE_STORAGE
            ) =>
            {
                return Err("Incan callable values have no public Rust boundary representation".into());
            }
            _ if self.generic_nominal_arity(name) == Some(arguments.len()) => {
                return Ok(format!(
                    "{}<{}>",
                    self.generic_nominal_path(name)?,
                    self.types(arguments)?
                ));
            }
            _ => {
                return Err(format!(
                    "applied type `{name}` has no public Rust boundary representation"
                ));
            }
        };
        let arguments = self.types(arguments)?;
        Ok(format!("{head}<{arguments}>"))
    }

    /// Use a comma even for single-element tuples to retain the native tuple identity.
    fn tuple(&self, elements: &[TypeRef]) -> Result<String, String> {
        if elements.is_empty() {
            return Ok("()".into());
        }
        Ok(format!("({},)", self.types(elements)?))
    }

    /// Borrow the native carrier that checked Incan accepts without allocating a temporary owner.
    fn borrowed(&self, inner: &TypeRef, mutable: bool) -> Result<String, String> {
        if let TypeRef::MutParam { inner } = inner {
            return self.borrowed(inner, true);
        }
        let referent = self.rust_type(inner)?;
        let reference = if mutable { "&mut " } else { "&" };
        Ok(format!("{reference}{referent}"))
    }

    /// Render each element through the same refusal boundary as a top-level parameter.
    fn types(&self, elements: &[TypeRef]) -> Result<String, String> {
        Ok(elements
            .iter()
            .map(|item| self.rust_type(item))
            .collect::<Result<Vec<_>, _>>()?
            .join(", "))
    }
}

/// Spell the origin-selected native item, with Rust's exact identity checked again when it loads the caller closure.
fn foreign_nominal(origin: &NominalTypeOriginExport) -> Result<String, String> {
    let canonical = origin
        .canonical
        .hydrate()
        .ok_or("foreign type has no checked native identity")?;
    if let incan_semantics_core::SymbolOrigin::RustCrate(path) = &canonical.origin {
        return host_rust_type(&path.join("::"));
    }
    loaf_item_path(&canonical)
        .map(|path| format!("::{path}"))
        .ok_or_else(|| {
            format!(
                "foreign type `{}` has no proven Rust-visible identity",
                canonical.declaration_name
            )
        })
}

/// One exported provider operation's ambient authority check and the parameters that supply its checked scope.
pub(crate) struct ProviderAuthority {
    pub(crate) capability: String,
    request: String,
    scope: Vec<(String, usize, bool)>,
}

impl ProviderAuthority {
    /// Encode the checked operation and its scope through the ordinary compiler authority request format.
    pub(crate) fn new(
        operation: &ProviderOperationMetadata,
        scope: Vec<(String, usize, bool)>,
    ) -> Result<Self, serde_json::Error> {
        let capability = capability_policy_path(&operation.required_capability);
        let request = serde_json::to_string(&AuthorityRequest {
            capability: operation.required_capability.clone(),
            operation: operation.operation.clone(),
            request_span: operation.operation.declaration_span,
            requested_scope: Vec::new(),
            suggested_grant: capability.clone(),
        })?;
        Ok(Self {
            capability,
            request,
            scope,
        })
    }

    /// Check the admitted capability before running the native provider, using the evaluated Rust parameters.
    pub(crate) fn guard(&self, site: &str) -> String {
        let scope = self
            .scope
            .iter()
            .map(|(name, index, scalar)| {
                let value = if *scalar {
                    format!("&arg{index}.to_string()")
                } else {
                    format!("&arg{index}")
                };
                format!("{name:?}, {value}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "::{SUPPORT_CRATE}::errors::caller::require_capability({site}, {:?}, &[{scope}])?; ",
            self.request,
        )
    }
}

/// Read capability declarations only for a bake whose selected exports require them.
fn provider_authorities(
    surface: &CallerSurface<'_>,
    sources: &BTreeMap<&String, &CanonicalIdentityExport>,
    inputs: &NativeInputs,
) -> Result<BTreeMap<String, ProviderAuthority>, Box<dyn std::error::Error>> {
    let selected = sources
        .iter()
        .filter_map(|(name, anchor)| surface.operation(anchor).map(|operation| (*name, operation)))
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut authorities = BTreeMap::new();
    let mut definitions = surface
        .manifest
        .contract_metadata
        .provider
        .capability_declarations
        .clone();
    for path in &inputs.manifests {
        let manifest = LibraryManifest::read_from_path(path)?;
        definitions.extend(manifest.contract_metadata.provider.capability_declarations);
    }
    for (name, operation) in selected {
        let definition = definitions
            .iter()
            .find(|definition| definition.identity == operation.required_capability)
            .ok_or_else(|| format!("caller export `{name}` has no admitted declaration of its host capability"))?;
        let function = surface
            .function(name)
            .ok_or("checked provider export has no callable signature")?;
        let scope = provider_scope(surface, function, definition)?;
        authorities.insert(name.clone(), ProviderAuthority::new(operation, scope)?);
    }
    Ok(authorities)
}

/// Use the checked scope's parameter names and the same text and scalar carriers as native provider lowering.
fn provider_scope(
    surface: &CallerSurface<'_>,
    function: &FunctionExport,
    definition: &CapabilityGrantDeclaration,
) -> Result<Vec<(String, usize, bool)>, String> {
    let mut scope = Vec::new();
    for (index, parameter) in function.params.iter().enumerate() {
        if !definition.scope.contains_key(&parameter.name) {
            continue;
        }
        let ty = surface.rust_type(&parameter.ty)?;
        let scalar = scalar_scope(&ty)
            .ok_or_else(|| format!("parameter `{}` cannot supply a host scope value", parameter.name))?;
        scope.push((parameter.name.clone(), index, scalar));
    }
    Ok(scope)
}

/// Distinguish borrowed text from the scalar carriers that must be formatted for an authority scope.
pub(crate) fn scalar_scope(ty: &str) -> Option<bool> {
    match ty.trim_start_matches('&').trim_start_matches("::") {
        "std::string::String" | "alloc::string::String" | "String" | "str" => Some(false),
        "bool" | "i64" => Some(true),
        _ => None,
    }
}

/// Reuse checked builtin spellings while keeping the exact native widths and allocation carriers.
pub(crate) fn primitive(name: &str) -> Option<&'static str> {
    match builtin_type_name(name) {
        Some(BuiltinTypeName::Numeric(id)) => Some(numerics::as_str(id)),
        Some(BuiltinTypeName::StringLike(StringLikeId::Str)) => Some("::std::string::String"),
        Some(BuiltinTypeName::StringLike(StringLikeId::Bytes)) => Some("::std::vec::Vec<u8>"),
        _ if name == incan_lang::lang::conventions::UNIT_TYPE_NAME => Some("()"),
        _ => None,
    }
}

/// Sysroot types have one identity in the pinned host compiler. External Rust crates require an admitted adapter.
fn host_rust_type(path: &str) -> Result<String, String> {
    let path = path.trim_start_matches("::");
    let mut parts = path.split("::");
    let root = parts.next();
    if matches!(root, Some("std" | "core" | "alloc")) && parts.clone().next().is_some() && parts.all(is_name) {
        Ok(format!("::{path}"))
    } else {
        Err(format!(
            "Rust type `{path}` requires an explicit adapter with a proven host crate identity"
        ))
    }
}

/// Generate one carrier for the checked callee. A nominal export remains the callee's original Rust type.
fn carrier_source(
    surface: &CallerSurface<'_>,
    names: &BTreeMap<&String, &CanonicalIdentityExport>,
    signatures: &BTreeMap<String, RustFunctionSig>,
    authorities: &BTreeMap<String, ProviderAuthority>,
    blocking: &BTreeSet<&str>,
    receipt: &str,
) -> Result<String, String> {
    let mut source = format!(
        "extern crate alloc;\npub use {CALLEE_CRATE}::*;\npub mod {CALLER_MODULE} {{\n    pub mod {INCAN_MODULE} {{\n",
    );
    let mut errors = String::new();
    let mut blocking_items = String::new();
    for (name, anchor) in names {
        if let Some(function) = surface.function(name) {
            let native = signatures
                .get(name.as_str())
                .ok_or_else(|| format!("no admitted native signature for caller export `{name}`"))?;
            let (wrapper, error) = function_source(
                surface,
                name,
                anchor,
                function,
                native,
                authorities.get(name.as_str()),
                receipt,
                blocking.contains(name.as_str()).then_some(&mut blocking_items),
            )?;
            source.push_str(&wrapper);
            if let Some(error) = error {
                errors.push_str(&format!("pub mod r#{name} {{ {error} }}\n"));
            }
        } else if surface.generic_nominal_arity(name).is_some() {
            let path = surface.generic_nominal_path(name)?;
            source.push_str(&format!("        pub use {path} as r#{name};\n"));
        } else {
            source.push_str(&format!("        pub use {CALLEE_CRATE}::r#{name};\n"));
        }
    }
    source.push_str("    }\n");
    if !blocking_items.is_empty() {
        let executor = crate::rust_caller_blocking::EXECUTOR;
        source.push_str(&format!(
            "    {executor}    pub mod {BLOCKING_MODULE} {{\n{blocking_items}    }}\n"
        ));
    }
    source.push_str(&format!(
        "    pub mod errors {{ {errors} }}\n\
        pub use ::{SUPPORT_CRATE}::errors::caller::{{CallerError, CallerErrorKind, CallerSite, VERSION as SUPPORT_VERSION}};\n\
        const _: () = assert!(SUPPORT_VERSION.as_bytes().len() == 1 && SUPPORT_VERSION.as_bytes()[0] == b'1');\n\
        pub const RECEIPT_ID: &str = {receipt:?};\n\
        pub const METADATA: &[u8] = include_bytes!(\"caller.crumb\");\n}}\n"
    ));
    Ok(source)
}

/// Preserve the checked native slots and generate the selected wrappers and their shared error enum.
#[allow(clippy::too_many_arguments)]
fn function_source(
    surface: &CallerSurface<'_>,
    name: &str,
    anchor: &CanonicalIdentityExport,
    function: &FunctionExport,
    native: &RustFunctionSig,
    authority: Option<&ProviderAuthority>,
    receipt: &str,
    blocking: Option<&mut String>,
) -> Result<(String, Option<String>), String> {
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();
    if function.params.len() != native.params.len() {
        return Err(format!("caller export `{name}` has a different native parameter count"));
    }
    let mut result = surface.rust_type(&function.return_type)?;
    let owner = if result.contains('&') {
        retained_result_owner(function)
    } else {
        None
    };
    for (index, (parameter, actual)) in function.params.iter().zip(&native.params).enumerate() {
        let binding = format!("arg{index}");
        if !function.type_params.is_empty()
            && let Some(callback) = Callback::checked(&parameter.ty)
        {
            let ty = callback.argument_type(&actual.type_display, |ty| surface.rust_type(ty))?;
            parameters.push(format!("{binding}: {ty}"));
            arguments.push(crate::rust_caller_callback::argument(&binding));
            continue;
        }
        let mut ty = surface.rust_type(&parameter.ty)?;
        let borrow = if parameter.is_mut && !ty.starts_with('&') {
            "&mut "
        } else {
            ""
        };
        let (call_access, binding_access) = match native_reference(&actual.type_display) {
            Some(true) if borrow.is_empty() && !ty.starts_with('&') => ("&mut ", "mut "),
            Some(false) if borrow.is_empty() && !ty.starts_with('&') => ("&", ""),
            _ => ("", ""),
        };
        if owner == Some(index) && ty.starts_with('&') {
            ty = ty.replace('&', "&'caller ");
        }
        parameters.push(format!("{binding_access}{binding}: {borrow}{ty}"));
        arguments.push(format!("{call_access}{binding}"));
    }
    let mut generics = native.type_params.clone();
    if owner.is_some() {
        result = result.replace('&', "&'caller ");
        generics.insert(0, "'caller".into());
    }
    let generics = if generics.is_empty() {
        String::new()
    } else {
        format!("<{}>", generics.join(", "))
    };
    let predicates = crate::rust_caller_open::predicates(native, Some(CALLEE_CRATE))?;
    let package = &surface.manifest.name;
    let public_path = format!("{package}::{CALLER_MODULE}::{INCAN_MODULE}::{name}");
    let site = caller_site(package, name, &public_path, anchor, receipt);
    let application = if native.type_params.is_empty() {
        String::new()
    } else {
        format!("::<{}>", native.type_params.join(", "))
    };
    let call = format!("::{CALLEE_CRATE}::r#{name}{application}({})", arguments.join(", "));
    let check = authority.map_or_else(String::new, |authority| authority.guard(&site));
    let (mode, body) = boundary_call(&site, &call, function.is_async);
    let result = CallResult::new(&result);
    let error_module = format!("super::errors::r#{name}");
    if let Some(blocking) = blocking {
        crate::rust_caller_blocking::write_wrapper(
            blocking,
            name,
            &generics,
            &parameters,
            &result.signature(&error_module),
            &predicates,
            &application,
        );
    }
    let docs = crate::rust_caller_defaults::attributes(crate::rust_caller_defaults::get(
        &surface.manifest.contract_metadata.caller_default_docs,
        anchor,
    ));
    Ok((
        format!(
            "{docs}pub {mode}fn r#{name}{generics}({}) -> {}{predicates} {{ {check}{} }}\n",
            parameters.join(", "),
            result.signature(&error_module),
            result.body(&body, &error_module),
        ),
        result.error_declaration(&public_path),
    ))
}

/// Render the public export's provenance using the caller support's own diagnostic type.
pub(crate) fn caller_site(
    package: &str,
    name: &str,
    path: &str,
    anchor: &CanonicalIdentityExport,
    receipt: &str,
) -> String {
    let function = &anchor.declaration_name;
    let module = match &anchor.origin {
        CanonicalIdentityOriginExport::Package { module_path, .. } => module_path.join("."),
        CanonicalIdentityOriginExport::RustCrate { path } => path.join("::"),
        _ => String::new(),
    };
    let span = format!(
        "{module}:{}..{}",
        anchor.declaration_span.start, anchor.declaration_span.end
    );
    format!(
        "::{SUPPORT_CRATE}::errors::caller::CallerSite {{ package: {package:?}, export: {name:?}, path: {path:?}, function: {function:?}, source: {span:?}, receipt: {receipt:?} }}"
    )
}

/// Route the authored call through the same shared error policy at local and installed boundaries.
pub(crate) fn boundary_call(site: &str, call: &str, asynchronous: bool) -> (&'static str, String) {
    if asynchronous {
        (
            "async ",
            format!("::{SUPPORT_CRATE}::errors::caller::call_async({site}, async move {{ {call}.await }}).await"),
        )
    } else {
        (
            "",
            format!("::{SUPPORT_CRATE}::errors::caller::call({site}, || {call})"),
        )
    }
}

/// Tie a borrowed Rust result to the exact source parameter checked by Incan under its explicit ownership contract.
fn retained_result_owner(function: &FunctionExport) -> Option<usize> {
    let Some(OwnershipExport::Checked(contract)) = &function.ownership else {
        return None;
    };
    match contract.result_source.as_ref()?.slot {
        SourceSlot::Parameter(slot) => Some(slot),
        SourceSlot::Receiver => None,
    }
}

/// Distinguish shared and exclusive native header loans without using rendered names to recover type identity.
fn native_reference(display: &str) -> Option<bool> {
    let referent = display.strip_prefix('&')?.trim_start();
    let referent = if referent.starts_with('\'') {
        referent.split_once(' ')?.1.trim_start()
    } else {
        referent
    };
    Some(referent.starts_with("mut "))
}

/// Describe call shape and exact native slot types alongside the checked source-map entries.
fn export_metadata(
    surface: &CallerSurface<'_>,
    names: &[String],
    authorities: &BTreeMap<String, ProviderAuthority>,
    signatures: &BTreeMap<String, RustFunctionSig>,
    blocking: &BTreeSet<&str>,
) -> Result<HashMap<String, internal_models::CallerExport>, String> {
    let mut exports = HashMap::new();
    for name in names {
        let Some(function) = surface.function(name) else {
            exports.insert(name.clone(), internal_models::CallerExport { function: None });
            continue;
        };
        let mut parameters = Vec::new();
        let mut borrowed = false;
        let native = signatures
            .get(name)
            .ok_or("caller metadata has no selected native function")?;
        for (parameter, actual) in function.params.iter().zip(&native.params) {
            let ty = match Callback::checked(&parameter.ty).filter(|_| !function.type_params.is_empty()) {
                Some(callback) => callback.argument_type(&actual.type_display, |ty| surface.rust_type(ty))?,
                None => surface.rust_type(&parameter.ty)?,
            };
            borrowed |= ty.starts_with('&') || parameter.is_mut;
            parameters.push(internal_models::CallerParameter {
                name: parameter.name.clone(),
                type_name: surface.public_type(&ty, &parameter.ty)?,
            });
        }
        let result = surface.rust_type(&function.return_type)?;
        borrowed |= result.starts_with('&');
        let public_result = surface.public_type(&result, &function.return_type)?;
        let (success, domain) = CallResult::new(&public_result).slots();
        exports.insert(
            name.clone(),
            internal_models::CallerExport {
                function: Some(internal_models::CallerFunction {
                    mode: if blocking.contains(name.as_str()) {
                        "blocking"
                    } else if function.is_async {
                        "async"
                    } else {
                        "synchronous"
                    }
                    .into(),
                    runtime: if function.is_async { "host" } else { "none" }.into(),
                    ownership: if borrowed { "borrowed" } else { "owned" }.into(),
                    host_capability: authorities.get(name).map(|authority| authority.capability.clone()),
                    parameters,
                    return_type: success.to_owned(),
                    domain_error: domain.map(str::to_owned),
                    error: if domain.is_some() {
                        format!("{CALLER_MODULE}::errors::{name}::CallError")
                    } else {
                        format!("{CALLER_MODULE}::CallerError")
                    },
                }),
            },
        );
    }
    Ok(exports)
}

/// Preserve the public layouts and complete generic headers of nominals reached by selected signatures.
fn nominal_metadata(
    surface: &CallerSurface<'_>,
    names: &[String],
) -> Result<HashMap<String, internal_models::CallerNominalShape>, String> {
    let mut shapes = HashMap::new();
    for name in names {
        if let Some(function) = surface.function(name) {
            for parameter in &function.params {
                collect_nominals(surface, &parameter.ty, &mut shapes)?;
            }
            collect_nominals(surface, &function.return_type, &mut shapes)?;
        } else {
            collect_nominal(surface, name, &mut shapes)?;
        }
    }
    Ok(shapes)
}

/// Visit local named types in a compound signature. Foreign types retain their own published ABI identity.
fn collect_nominals(
    surface: &CallerSurface<'_>,
    ty: &TypeRef,
    shapes: &mut HashMap<String, internal_models::CallerNominalShape>,
) -> Result<(), String> {
    match ty {
        TypeRef::Named { name, origin: None } => collect_nominal(surface, name, shapes)?,
        TypeRef::Applied {
            name,
            args,
            origin: None,
        } if surface.generic_nominal_arity(name).is_some() => {
            collect_nominal(surface, name, shapes)?;
            for argument in args {
                collect_nominals(surface, argument, shapes)?;
            }
        }
        TypeRef::Applied { args, .. } | TypeRef::Tuple { elements: args } => {
            for argument in args {
                collect_nominals(surface, argument, shapes)?;
            }
        }
        TypeRef::Ref { inner } | TypeRef::MutParam { inner } | TypeRef::Ownership { inner, .. } => {
            collect_nominals(surface, inner, shapes)?;
        }
        _ => {}
    }
    Ok(())
}

/// Project the Rust-visible layout of one local type, including field and variant names that callers can use.
fn collect_nominal(
    surface: &CallerSurface<'_>,
    name: &str,
    shapes: &mut HashMap<String, internal_models::CallerNominalShape>,
) -> Result<(), String> {
    if shapes.contains_key(name) {
        return Ok(());
    }
    let exports = &surface.manifest.exports;
    let model = exports.models.iter().find(|item| item.name == name);
    let class = exports.classes.iter().find(|item| item.name == name);
    let record = model
        .map(|item| (&item.fields, &item.derives, &item.type_params))
        .or_else(|| class.map(|item| (&item.fields, &item.derives, &item.type_params)));
    if let Some((fields, derives, parameters)) = record {
        let public = fields
            .iter()
            .filter(|field| field.visibility == MemberVisibilityExport::Public);
        let slots = public
            .clone()
            .map(|field| {
                Ok(internal_models::CallerParameter {
                    name: field.name.clone(),
                    type_name: surface.public_type(&surface.rust_type(&field.ty)?, &field.ty)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let constructible = parameters.is_empty() && slots.len() == fields.len();
        shapes.insert(
            name.to_owned(),
            internal_models::CallerNominalShape {
                record: Some(internal_models::CallerRecordShape {
                    fields: slots,
                    derives: derives.clone(),
                    type_parameters: crate::rust_caller_type_records::parameters(parameters)?,
                    constructible,
                }),
                enumeration: None,
                newtype_shape: None,
            },
        );
        for field in public {
            collect_nominals(surface, &field.ty, shapes)?;
        }
    } else if let Some(item) = exports.enums.iter().find(|item| item.name == name) {
        let variants = item
            .variants
            .iter()
            .map(|variant| {
                let fields = variant
                    .fields
                    .iter()
                    .map(|ty| surface.public_type(&surface.rust_type(ty)?, ty))
                    .collect::<Result<Vec<_>, String>>()?;
                let (text_value, integer_value) = match &variant.value {
                    Some(incan_frontend::library_manifest::EnumValueExport::Str(value)) => (Some(value.clone()), None),
                    Some(incan_frontend::library_manifest::EnumValueExport::Int(value)) => {
                        (None, Some(i128::from(*value)))
                    }
                    None => (None, None),
                };
                Ok(internal_models::CallerEnumVariant {
                    name: variant.name.clone(),
                    fields,
                    text_value,
                    integer_value,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let carrier = item.value_type.map(|value| match value {
            incan_frontend::library_manifest::EnumValueTypeExport::Str => "str".into(),
            incan_frontend::library_manifest::EnumValueTypeExport::Int => "int".into(),
        });
        shapes.insert(
            name.to_owned(),
            internal_models::CallerNominalShape {
                record: None,
                enumeration: Some(internal_models::CallerEnumShape {
                    variants,
                    derives: item.derives.clone(),
                    carrier,
                }),
                newtype_shape: None,
            },
        );
        for variant in &item.variants {
            for ty in &variant.fields {
                collect_nominals(surface, ty, shapes)?;
            }
        }
    } else if let Some(item) = exports.newtypes.iter().find(|item| item.name == name) {
        let carrier = surface.public_type(&surface.rust_type(&item.underlying)?, &item.underlying)?;
        let validated = !item.constraints.is_empty() || item.checked_constructor.is_some();
        shapes.insert(
            name.to_owned(),
            internal_models::CallerNominalShape {
                record: None,
                enumeration: None,
                newtype_shape: Some(internal_models::CallerNewtypeShape {
                    carrier,
                    derives: item.derives.clone(),
                    validated,
                }),
            },
        );
        collect_nominals(surface, &item.underlying, shapes)?;
    }
    Ok(())
}

impl CallerSurface<'_> {
    /// Name types by their checked public declarations without exposing private native carrier symbols.
    fn public_type(&self, native: &str, ty: &TypeRef) -> Result<String, String> {
        let mut display = native.replace(&format!("::{CALLEE_CRATE}::r#"), "caller::incan::");
        self.public_type_origins(ty, &mut display)?;
        Ok(display)
    }

    /// Recover authored names throughout the signature, including owner-defined generic layouts and foreign aliases.
    fn public_type_origins(&self, ty: &TypeRef, display: &mut String) -> Result<(), String> {
        if let TypeRef::Applied { name, origin: None, .. } = ty
            && self.generic_nominal_arity(name).is_some()
        {
            *display = display.replace(&self.generic_nominal_path(name)?, &format!("caller::incan::{name}"));
        }
        if let TypeRef::Named {
            origin: Some(origin), ..
        }
        | TypeRef::Applied {
            origin: Some(origin), ..
        } = ty
            && let CanonicalIdentityOriginExport::Package { library, module_path } = &origin.canonical.origin
        {
            let name = std::iter::once(library.as_str())
                .chain(module_path.iter().map(String::as_str))
                .chain(std::iter::once(origin.canonical.declaration_name.as_str()))
                .collect::<Vec<_>>()
                .join("::");
            *display = display.replace(&foreign_nominal(origin)?, &name);
        }
        match ty {
            TypeRef::Applied { args, .. } | TypeRef::Tuple { elements: args } => {
                for argument in args {
                    self.public_type_origins(argument, display)?;
                }
            }
            TypeRef::Ref { inner } | TypeRef::MutParam { inner } | TypeRef::Ownership { inner, .. } => {
                self.public_type_origins(inner, display)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Move the exact selected native externs into their shared pair records.
pub(crate) fn caller_native_externs(
    values: impl IntoIterator<Item = (String, PathBuf)>,
) -> Result<Vec<internal_models::CallerNativeBinding>, String> {
    values
        .into_iter()
        .map(|(name, path)| {
            Ok(internal_models::CallerNativeBinding {
                name,
                path: path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "caller native path is not UTF-8")?,
            })
        })
        .collect()
}
