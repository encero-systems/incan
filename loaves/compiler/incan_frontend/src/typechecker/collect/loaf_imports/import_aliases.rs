//! Symbol kind and resolved type remapping through import aliases.

use std::borrow::Cow;
use std::sync::Arc;

use incan_lang::interop::metadata::split_top_level_rust_args;

use super::{
    CanonicalSymbolId, ClassInfo, FunctionInfo, HashMap, MethodInfo, ResolvedType, SymbolKind, TypeBoundInfo,
    TypeChecker, TypeInfo,
};

/// Read the canonical replacement for a carrier actually referenced by the remapped declaration.
pub(in crate::typechecker) trait ImportAliases {
    /// Return the replacement name only when this provider can resolve the input spelling.
    fn replacement(&self, name: &str) -> Option<String>;

    /// Skip a remap entirely when the carrier authority has no bindings.
    fn is_empty(&self) -> bool;
}

impl ImportAliases for HashMap<String, String> {
    /// Copy only a name consumed by the resulting resolved type.
    fn replacement(&self, name: &str) -> Option<String> {
        self.get(name).cloned()
    }

    /// A map with no entries leaves every symbol kind unchanged.
    fn is_empty(&self) -> bool {
        HashMap::is_empty(self)
    }
}

/// The selected Loaf's immutable spellings and any higher-priority consumer scope.
#[derive(Clone, Debug, Default)]
pub(in crate::typechecker) struct ImportRemapping {
    root: Arc<HashMap<String, String>>,
    foreign: Arc<HashMap<String, String>>,
    spellings: Vec<Arc<HashMap<String, String>>>,
}

impl ImportRemapping {
    /// Share the selected Loaf's root and foreign names, keeping foreign-name priority on collisions.
    pub(in crate::typechecker) fn compiled(
        root: Arc<HashMap<String, String>>,
        foreign: Arc<HashMap<String, String>>,
    ) -> Self {
        Self {
            root,
            foreign,
            spellings: Vec::new(),
        }
    }

    /// Apply a declaring module's or current import's spellings ahead of shared Loaf spellings.
    pub(in crate::typechecker) fn with_spelling(mut self, spelling: HashMap<String, String>) -> Self {
        if !spelling.is_empty() {
            self.spellings.push(Arc::new(spelling));
        }
        self
    }
}

impl From<Arc<HashMap<String, String>>> for ImportRemapping {
    /// Retain the single immutable scope of a standalone remapping pass.
    fn from(root: Arc<HashMap<String, String>>) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }
}

impl ImportAliases for ImportRemapping {
    /// Select the highest-priority input spelling without rewriting the replacement through lower-priority maps.
    fn replacement(&self, name: &str) -> Option<String> {
        self.spellings
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .or_else(|| self.foreign.get(name))
            .or_else(|| self.root.get(name))
            .cloned()
    }

    /// A completely empty view leaves the input type untouched.
    fn is_empty(&self) -> bool {
        self.spellings.is_empty() && self.foreign.is_empty() && self.root.is_empty()
    }
}

/// A checked namespace can look up its nominal scope directly.
struct CheckedNamespaceAliases<'scope> {
    scope: &'scope incan_semantics_core::body_ir::IdentityScope,
    foreign: &'scope HashMap<String, String>,
}

impl ImportAliases for CheckedNamespaceAliases<'_> {
    /// Artifact-qualified API leaves retain priority over the namespace's lexical spellings.
    fn replacement(&self, name: &str) -> Option<String> {
        self.foreign.get(name).cloned().or_else(|| {
            self.scope
                .get(name)
                .and_then(incan_semantics_core::body_ir::nominal_carrier_key)
        })
    }

    /// A namespace with neither lexical nor artifact-qualified bindings needs no remapping.
    fn is_empty(&self) -> bool {
        self.scope.is_empty() && self.foreign.is_empty()
    }
}

impl TypeChecker {
    /// Remap a checked dependency by resolving its referenced names against the admitted scopes.
    pub(in crate::typechecker) fn remap_checked_namespace_aliases(
        &self,
        kind: &mut SymbolKind,
        scope: &incan_semantics_core::body_ir::IdentityScope,
        foreign: &HashMap<String, String>,
    ) {
        self.remap_symbol_kind_with_import_aliases(kind, &CheckedNamespaceAliases { scope, foreign });
    }

    /// Rewrite one checked namespace type, such as a type alias's target, as its declarations are rewritten.
    pub(in crate::typechecker) fn remap_checked_namespace_type(
        ty: &mut ResolvedType,
        scope: &incan_semantics_core::body_ir::IdentityScope,
        foreign: &HashMap<String, String>,
    ) {
        Self::remap_resolved_type_with_import_aliases(ty, &CheckedNamespaceAliases { scope, foreign });
    }

    /// Rewrite imported semantic type references through type aliases from the source library manifest.
    pub(in crate::typechecker) fn remap_symbol_kind_with_import_aliases(
        &self,
        kind: &mut SymbolKind,
        imported_type_aliases: &impl ImportAliases,
    ) {
        if imported_type_aliases.is_empty() {
            return;
        }

        match kind {
            SymbolKind::Capability(info) => {
                for (_, ty) in &mut info.scope {
                    Self::remap_resolved_type_with_import_aliases(ty, imported_type_aliases);
                }
            }
            SymbolKind::Variable(info) => {
                Self::remap_resolved_type_with_import_aliases(&mut info.ty, imported_type_aliases);
            }
            SymbolKind::Static(info) => {
                Self::remap_resolved_type_with_import_aliases(&mut info.ty, imported_type_aliases);
            }
            SymbolKind::Function(info) => {
                Self::remap_function_info_with_import_aliases(info, imported_type_aliases);
            }
            SymbolKind::FunctionOverloads(overloads) => {
                for overload in overloads {
                    Self::remap_function_info_with_import_aliases(&mut overload.info, imported_type_aliases);
                }
            }
            SymbolKind::Type(ty_info) => match ty_info {
                TypeInfo::Class(info) => {
                    Self::remap_class_info_with_import_aliases(info, imported_type_aliases);
                }
                TypeInfo::Model(info) => {
                    Self::remap_type_bounds_with_import_aliases(&mut info.trait_adoptions, imported_type_aliases);
                    for field in info.fields.values_mut() {
                        Self::remap_resolved_type_with_import_aliases(&mut field.ty, imported_type_aliases);
                    }
                    for property in info.properties.values_mut() {
                        Self::remap_resolved_type_with_import_aliases(&mut property.return_type, imported_type_aliases);
                    }
                    for method in info.methods.values_mut() {
                        Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                    }
                    for overloads in info.method_overloads.values_mut() {
                        for method in overloads {
                            Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                        }
                    }
                }
                TypeInfo::Newtype(info) => {
                    Self::remap_resolved_type_with_import_aliases(&mut info.underlying, imported_type_aliases);
                    Self::remap_type_bounds_with_import_aliases(&mut info.trait_adoptions, imported_type_aliases);
                    for method in info.methods.values_mut() {
                        Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                    }
                    for overloads in info.method_overloads.values_mut() {
                        for method in overloads {
                            Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                        }
                    }
                }
                TypeInfo::Enum(info) => {
                    Self::remap_type_bounds_with_import_aliases(&mut info.trait_adoptions, imported_type_aliases);
                    for fields in info.variant_fields.values_mut() {
                        for field in fields {
                            Self::remap_resolved_type_with_import_aliases(field, imported_type_aliases);
                        }
                    }
                    for method in info.methods.values_mut() {
                        Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                    }
                    for overloads in info.method_overloads.values_mut() {
                        for method in overloads {
                            Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                        }
                    }
                }
                TypeInfo::TypeAlias | TypeInfo::Builtin => {}
            },
            SymbolKind::Trait(info) => {
                for supertrait in &mut info.supertraits {
                    for type_arg in &mut supertrait.type_args {
                        Self::remap_resolved_type_with_import_aliases(type_arg, imported_type_aliases);
                    }
                }
                for method in info.methods.values_mut() {
                    Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
                }
                for (_, ty) in &mut info.requires {
                    Self::remap_resolved_type_with_import_aliases(ty, imported_type_aliases);
                }
                for property in info.properties.values_mut() {
                    Self::remap_resolved_type_with_import_aliases(&mut property.return_type, imported_type_aliases);
                }
            }
            SymbolKind::Variant(info) => {
                if let Some(alias) = imported_type_aliases.replacement(&info.enum_name) {
                    info.enum_name = alias;
                }
                for field in &mut info.fields {
                    Self::remap_resolved_type_with_import_aliases(field, imported_type_aliases);
                }
            }
            SymbolKind::Field(info) => {
                Self::remap_resolved_type_with_import_aliases(&mut info.ty, imported_type_aliases);
            }
            SymbolKind::Property(info) => {
                Self::remap_resolved_type_with_import_aliases(&mut info.return_type, imported_type_aliases);
            }
            SymbolKind::Module(_) | SymbolKind::RustItem(_) => {}
        }
    }

    /// Remap a compiled class's inheritance and member contracts into the import namespace. Method overloads keep
    /// their checked order; field, property and trait-bound types use the same recursive alias remapping rule.
    pub(super) fn remap_class_info_with_import_aliases(
        info: &mut ClassInfo,
        imported_type_aliases: &impl ImportAliases,
    ) {
        if let Some(extends) = &mut info.extends
            && let Some(alias) = imported_type_aliases.replacement(extends)
        {
            *extends = alias;
        }
        Self::remap_type_bounds_with_import_aliases(&mut info.trait_adoptions, imported_type_aliases);
        for field in info.fields.values_mut() {
            Self::remap_resolved_type_with_import_aliases(&mut field.ty, imported_type_aliases);
        }
        for property in info.properties.values_mut() {
            Self::remap_resolved_type_with_import_aliases(&mut property.return_type, imported_type_aliases);
        }
        for method in info.methods.values_mut() {
            Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
        }
        for overloads in info.method_overloads.values_mut() {
            for method in overloads {
                Self::remap_method_info_with_import_aliases(method, imported_type_aliases);
            }
        }
    }

    /// Rewrite all resolved carrier types in one imported function signature and its generic bounds.
    pub(in crate::typechecker::collect) fn remap_function_info_with_import_aliases(
        info: &mut FunctionInfo,
        imported_type_aliases: &impl ImportAliases,
    ) {
        for param in &mut info.params {
            Self::remap_resolved_type_with_import_aliases(&mut param.ty, imported_type_aliases);
        }
        Self::remap_resolved_type_with_import_aliases(&mut info.return_type, imported_type_aliases);
        for bounds in info.type_param_bound_details.values_mut() {
            Self::remap_type_bounds_with_import_aliases(bounds, imported_type_aliases);
        }
    }

    /// Rewrite resolved carrier types in an imported method's signature, bounds and checked decorator applications.
    pub(in crate::typechecker::collect) fn remap_method_info_with_import_aliases(
        info: &mut MethodInfo,
        imported_type_aliases: &impl ImportAliases,
    ) {
        for param in &mut info.params {
            Self::remap_resolved_type_with_import_aliases(&mut param.ty, imported_type_aliases);
        }
        Self::remap_resolved_type_with_import_aliases(&mut info.return_type, imported_type_aliases);
        for application in &mut info.read_decorators {
            for ty in application.type_arguments.iter_mut().chain([&mut application.result]) {
                Self::remap_resolved_type_with_import_aliases(ty, imported_type_aliases);
            }
        }
        for bounds in info.type_param_bound_details.values_mut() {
            Self::remap_type_bounds_with_import_aliases(bounds, imported_type_aliases);
        }
        if let Some(target) = info.trait_target.as_mut() {
            Self::remap_type_bound_with_import_aliases(target, imported_type_aliases);
        }
    }

    /// Rewrite resolved generic arguments carried by imported trait-bound metadata.
    pub(in crate::typechecker::collect) fn remap_type_bounds_with_import_aliases(
        bounds: &mut [TypeBoundInfo],
        imported_type_aliases: &impl ImportAliases,
    ) {
        for bound in bounds {
            Self::remap_type_bound_with_import_aliases(bound, imported_type_aliases);
        }
    }

    /// Retain an imported bound's trait binding and generic arguments in the same canonical namespace as its signature.
    pub(in crate::typechecker::collect) fn remap_type_bound_with_import_aliases(
        bound: &mut TypeBoundInfo,
        imported_type_aliases: &impl ImportAliases,
    ) {
        if let Some(name) = imported_type_aliases.replacement(&bound.name) {
            bound.source_name.get_or_insert_with(|| bound.name.clone());
            bound.name = name;
        }
        for type_arg in &mut bound.type_args {
            Self::remap_resolved_type_with_import_aliases(type_arg, imported_type_aliases);
        }
    }

    /// Rewrite resolved type names through import aliases after stdlib materialization.
    pub(in crate::typechecker) fn remap_resolved_type_with_import_aliases(
        ty: &mut ResolvedType,
        imported_type_aliases: &impl ImportAliases,
    ) {
        match ty {
            ResolvedType::Named(name) => {
                if let Some(alias) = imported_type_aliases.replacement(name) {
                    *name = alias;
                }
            }
            ResolvedType::Generic(name, args) => {
                if let Some(alias) = imported_type_aliases.replacement(name) {
                    *name = alias;
                }
                for arg in args {
                    Self::remap_resolved_type_with_import_aliases(arg, imported_type_aliases);
                }
            }
            ResolvedType::Function(params, return_type) => {
                for param in params {
                    Self::remap_resolved_type_with_import_aliases(&mut param.ty, imported_type_aliases);
                }
                Self::remap_resolved_type_with_import_aliases(return_type, imported_type_aliases);
            }
            ResolvedType::Tuple(items) => {
                for item in items {
                    Self::remap_resolved_type_with_import_aliases(item, imported_type_aliases);
                }
            }
            ResolvedType::FrozenList(inner)
            | ResolvedType::FrozenSet(inner)
            | ResolvedType::Ref(inner)
            | ResolvedType::RefMut(inner)
            | ResolvedType::TypeToken(inner) => {
                Self::remap_resolved_type_with_import_aliases(inner, imported_type_aliases);
            }
            ResolvedType::FrozenDict(key, value) => {
                Self::remap_resolved_type_with_import_aliases(key, imported_type_aliases);
                Self::remap_resolved_type_with_import_aliases(value, imported_type_aliases);
            }
            ResolvedType::RustPath(path) => {
                if let Some(remapped) = remap_rust_type_arguments(path, imported_type_aliases) {
                    *path = remapped;
                }
            }
            ResolvedType::Never
            | ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::Trait(_)
            | ResolvedType::TypeVar(_)
            | ResolvedType::SelfType
            | ResolvedType::CallSiteInfer
            | ResolvedType::Unknown => {}
        }
    }
}

/// Bind source aliases inside a native application in the scope that supplied its checked signature or layout.
/// The native item path and arguments that name no source binding keep their spelling.
fn remap_rust_type_arguments(path: &str, aliases: &impl ImportAliases) -> Option<String> {
    let (owner, arguments) = path.split_once('<')?;
    let arguments = arguments.strip_suffix('>')?;
    let remapped: Vec<Cow<'_, str>> = split_top_level_rust_args(arguments)
        .into_iter()
        .map(|argument| {
            aliases
                .replacement(argument)
                .or_else(|| remap_rust_type_arguments(argument, aliases))
                .map_or(Cow::Borrowed(argument), Cow::Owned)
        })
        .collect();
    if remapped.iter().all(|argument| matches!(argument, Cow::Borrowed(_))) {
        return None;
    }
    Some(format!("{owner}<{}>", remapped.join(", ")))
}
