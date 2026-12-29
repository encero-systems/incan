//! Resolution of source type annotations and rendering of checked types as Rust arguments.

use crate::ast::Spanned;
use incan_semantics_core::RuntimeCarrier;

use super::{
    CallableParam, CollectionTypeId, ResolvedType, RustImportBindingKind, RustItemInfo, SemanticSourceTargetKind,
    SymbolKind, SymbolTable, Type, UNION_TYPE_NAME, collections, numerics, surface_types, union_ty,
};

/// Resolve `a::b::c` in type position when `a` is a `rust::` import binding (module or item).
pub(super) fn resolve_qualified_rust_type_path(segments: &[String], symbols: &SymbolTable) -> ResolvedType {
    if segments.len() < 2 {
        return ResolvedType::Unknown;
    }
    let Some(root) = segments.first() else {
        return ResolvedType::Unknown;
    };
    let Some(id) = symbols.lookup(root) else {
        return ResolvedType::Unknown;
    };
    let Some(sym) = symbols.get(id) else {
        return ResolvedType::Unknown;
    };
    let SymbolKind::RustItem(info) = &sym.kind else {
        return ResolvedType::Unknown;
    };
    let mut path = info.path.clone();
    for seg in segments.iter().skip(1) {
        path.push_str("::");
        path.push_str(seg);
    }
    ResolvedType::RustPath(path)
}

/// Resolve an AST type annotation into the canonical semantic type representation.
///
/// A module-qualified spelling (`mod.Type`) resolves through registries this table does not hold, so it stays
/// `Unknown` here; the typechecker supplies that resolution through [`resolve_type_with_rust_arg_renderer`].
pub fn resolve_type(ty: &Type, symbols: &SymbolTable) -> ResolvedType {
    resolve_type_with_rust_arg_renderer(
        ty,
        symbols,
        &render_resolved_type_as_rust_arg,
        &|_| {},
        &|_| None,
        &|_| false,
        &|_| false,
    )
}

/// Resolve an AST type while allowing the typechecker to preserve provider identity inside opaque Rust applications.
///
/// `resolve_qualified_type` answers a module-qualified spelling (`mod.Type`, or the constructor of `mod.Box[T]`) with
/// the nominal type the typechecker proved for it, or `None` when it proved nothing; the symbol table alone cannot
/// see into a module's members, so the resolver never derives a type from the written segments itself.
pub fn resolve_type_with_rust_arg_renderer<F, G, Q>(
    ty: &Type,
    symbols: &SymbolTable,
    render_rust_arg: &F,
    qualify_structured_rust_arg: &G,
    resolve_qualified_type: &Q,
    is_callable_annotation: &impl Fn(&str) -> bool,
    is_callable_alias_annotation: &impl Fn(&Type) -> bool,
) -> ResolvedType
where
    F: Fn(&ResolvedType) -> String,
    G: Fn(&mut ResolvedType),
    Q: Fn(&[String]) -> Option<ResolvedType>,
{
    let resolve = |ty: &Type| {
        resolve_type_with_rust_arg_renderer(
            ty,
            symbols,
            render_rust_arg,
            qualify_structured_rust_arg,
            resolve_qualified_type,
            is_callable_annotation,
            is_callable_alias_annotation,
        )
    };
    let value_slot = |annotation: &Type, resolved: ResolvedType, mutable: bool| {
        stored_callable_type(
            annotation,
            resolved,
            mutable,
            is_callable_annotation,
            is_callable_alias_annotation,
        )
    };
    match ty {
        Type::Qualified(segments) => resolve_qualified_rust_type_path(segments, symbols),
        Type::Dotted(segments) => resolve_qualified_type(segments).unwrap_or(ResolvedType::Unknown),
        Type::Simple(name) => resolve_simple_type(name, symbols),
        Type::ConstrainedPrimitive(name, _) => resolve_simple_type(name, symbols),
        Type::Generic(name, args) => {
            if let [argument] = args.as_slice()
                && is_callable_annotation(name)
            {
                return resolve(&argument.node);
            }
            let native = symbols
                .lookup(name)
                .and_then(|id| symbols.get(id))
                .and_then(|symbol| match &symbol.kind {
                    SymbolKind::RustItem(info) if !matches!(info.binding, RustImportBindingKind::CrateRoot) => {
                        Some(info)
                    }
                    _ => None,
                });
            let collection = collections::from_str(name);
            let resolved_args = args
                .iter()
                .enumerate()
                .map(|(index, arg)| {
                    let resolved = resolve(&arg.node);
                    let stores_value = native.is_none()
                        && match collection {
                            Some(CollectionTypeId::List | CollectionTypeId::Option) => index == 0,
                            Some(CollectionTypeId::Dict) => index == 1,
                            Some(CollectionTypeId::Result | CollectionTypeId::Tuple) => true,
                            _ => name == UNION_TYPE_NAME,
                        };
                    if stores_value {
                        value_slot(&arg.node, resolved, false)
                    } else {
                        resolved
                    }
                })
                .collect();
            resolve_generic_type(
                name,
                resolved_args,
                native,
                symbols,
                render_rust_arg,
                qualify_structured_rust_arg,
            )
        }
        Type::DottedGeneric(segments, args) => {
            if let [argument] = args.as_slice()
                && is_callable_annotation(&segments.join("."))
            {
                return resolve(&argument.node);
            }
            let resolved_args = args.iter().map(|arg| resolve(&arg.node)).collect();
            // A proven constructor applies its declaration's name; an unproven one keeps the dotted spelling it
            // always had, so nothing downstream sees a new shape for a spelling the checker did not prove.
            match resolve_qualified_type(segments) {
                Some(ResolvedType::Named(name)) => ResolvedType::Generic(name, resolved_args),
                _ => ResolvedType::Generic(segments.join("."), resolved_args),
            }
        }
        Type::IntLiteral(value) => ResolvedType::TypeVar(value.repr.clone()),
        Type::Function(params, ret) => resolve_function_annotation(params, &ret.node, &resolve, &value_slot),
        Type::AsyncFunction(_) => ResolvedType::Unknown,
        Type::SignatureParameter(parameter) => resolve(&parameter.ty.node),
        // A shared borrow of a Callable lends a held Callable, the value slot that stores it, never a function pointer
        // of its own; a borrow of anything else borrows its type.
        Type::Ref(inner) => ResolvedType::Ref(Box::new(value_slot(&inner.node, resolve(&inner.node), false))),
        // The parser produces the marker only inside a callable type's parameters, handled above; anywhere else it
        // names its type.
        Type::MutParam(inner) => resolve(&inner.node),
        Type::RefMut(inner) => ResolvedType::RefMut(Box::new(resolve(&inner.node))),
        Type::Unit => ResolvedType::Unit,
        Type::Tuple(elems) => {
            let resolved_elems = elems
                .iter()
                .map(|element| value_slot(&element.node, resolve(&element.node), false))
                .collect();
            ResolvedType::Tuple(resolved_elems)
        }
        Type::SelfType => ResolvedType::SelfType,
        Type::Infer => ResolvedType::CallSiteInfer,
    }
}

/// Retain an owned or mutable carrier only for a checked callable view or its authenticated alias.
fn stored_callable_type(
    annotation: &Type,
    resolved: ResolvedType,
    mutable: bool,
    is_callable_annotation: &impl Fn(&str) -> bool,
    is_callable_alias_annotation: &impl Fn(&Type) -> bool,
) -> ResolvedType {
    if is_callable_view_annotation(annotation, is_callable_annotation) || is_callable_alias_annotation(annotation) {
        let carrier = if mutable {
            incan_semantics_core::MUTABLE_CALLABLE_STORAGE
        } else {
            incan_semantics_core::OWNED_CALLABLE_STORAGE
        };
        ResolvedType::Generic(carrier.to_owned(), vec![resolved])
    } else {
        resolved
    }
}

/// Preserve the parameter names, defaults, and mutability that belong to a checked callable annotation.
fn resolve_function_annotation(
    params: &[Spanned<Type>],
    ret: &Type,
    resolve: &impl Fn(&Type) -> ResolvedType,
    value_slot: &impl Fn(&Type, ResolvedType, bool) -> ResolvedType,
) -> ResolvedType {
    let resolved_params = params
        .iter()
        .map(|param| match &param.node {
            Type::SignatureParameter(parameter) => CallableParam::named_with_default(
                parameter.name.clone(),
                value_slot(&parameter.ty.node, resolve(&parameter.ty.node), parameter.is_mut),
                parameter.kind,
                parameter.omittable,
            )
            .with_mut(parameter.is_mut),
            Type::MutParam(inner) => {
                CallableParam::positional(value_slot(&inner.node, resolve(&inner.node), true)).with_mut(true)
            }
            other => CallableParam::positional(value_slot(other, resolve(other), false)),
        })
        .collect();
    ResolvedType::Function(resolved_params, Box::new(value_slot(ret, resolve(ret), false)))
}

/// Authenticate the trait constructor at a stored slot; a bare arrow retains its existing pointer representation.
pub(crate) fn is_callable_view_annotation(annotation: &Type, is_callable: &impl Fn(&str) -> bool) -> bool {
    match annotation {
        Type::Generic(name, args) if args.len() == 1 => is_callable(name),
        Type::DottedGeneric(path, args) if args.len() == 1 => is_callable(&path.join(".")),
        _ => false,
    }
}

/// Apply a simple generic constructor to already resolved arguments, preserving source facade and Rust identities.
///
/// Structured native applications retain nominal arguments needed by Body IR. Opaque native applications use the
/// caller's Rust argument renderer, while builtin collection and union constructors keep their canonical mapping.
pub(super) fn resolve_generic_type<F, G>(
    name: &str,
    mut resolved_args: Vec<ResolvedType>,
    native: Option<&RustItemInfo>,
    symbols: &SymbolTable,
    render_rust_arg: &F,
    qualify_structured_rust_arg: &G,
) -> ResolvedType
where
    F: Fn(&ResolvedType) -> String,
    G: Fn(&mut ResolvedType),
{
    if let Some(info) = native {
        if rust_generic_preserves_nominal_ir(info)
            || resolved_args.iter().any(|argument| {
                source_nominal_argument(argument, &|name| {
                    symbols
                        .module_type_identity(name)
                        .and_then(incan_semantics_core::body_ir::nominal_carrier_key)
                        .is_some()
                })
            })
        {
            // Source facades keep their wrapped-field contract; other native containers keep their canonical path.
            if is_wrapped_field_surface(name) {
                return ResolvedType::Generic(name.to_owned(), resolved_args);
            }
            for arg in &mut resolved_args {
                qualify_structured_rust_arg(arg);
                if !rust_generic_preserves_nominal_ir(info) {
                    *arg = crate::resolved_type_subst::map_resolved_type_leaves(arg, &|leaf| {
                        let ResolvedType::Named(name) = leaf else {
                            return None;
                        };
                        symbols
                            .module_type_identity(name)
                            .and_then(incan_semantics_core::body_ir::nominal_carrier_key)
                            .map(ResolvedType::Named)
                    });
                }
            }
            return ResolvedType::Generic(rust_generic_base(name, info).to_owned(), resolved_args);
        }
        let rendered_args = resolved_args.iter().map(render_rust_arg).collect::<Vec<_>>().join(", ");
        return ResolvedType::RustPath(format!("{}<{rendered_args}>", info.path));
    }
    if name == "Type" {
        let represented = resolved_args.first().cloned().unwrap_or(ResolvedType::Unknown);
        let represented = match &represented {
            ResolvedType::Named(name) => symbols
                .module_type_identity(name)
                .filter(|identity| identity.kind == SemanticSourceTargetKind::Trait)
                .cloned()
                .map(|identity| ResolvedType::Trait(identity.into()))
                .unwrap_or(represented),
            _ => represented,
        };
        return ResolvedType::TypeToken(Box::new(represented));
    }
    if let Some(id) = collections::from_str(name) {
        return ResolvedType::builtin_generic(id, resolved_args);
    }
    if numerics::decimal_constructor_from_str(name).is_some() {
        let canonical = numerics::decimal_constructor_info_for(numerics::DecimalTypeConstructorId::Decimal).canonical;
        return ResolvedType::Generic(canonical.to_owned(), resolved_args);
    }
    if name == UNION_TYPE_NAME {
        return union_ty(resolved_args);
    }
    ResolvedType::Generic(name.to_owned(), resolved_args)
}

/// Resolve a simple annotation, preserving the selected lexical binder before interpreting a registry spelling.
fn resolve_simple_type(name: &str, symbols: &SymbolTable) -> ResolvedType {
    let binding = symbols.lookup(name);
    if let Some(id) = binding
        && symbols.is_generic_binder(id)
    {
        return if symbols.is_signature_binder(id) {
            ResolvedType::TypeVar(name.to_owned())
        } else {
            ResolvedType::Named(name.to_owned())
        };
    }
    if let Some(builtin) = ResolvedType::builtin_simple(name) {
        return builtin;
    }
    match binding.and_then(|id| symbols.get(id)).map(|symbol| &symbol.kind) {
        Some(SymbolKind::RustItem(info)) => match info.binding {
            RustImportBindingKind::CrateRoot => ResolvedType::Unknown,
            RustImportBindingKind::RootedPath | RustImportBindingKind::FromImport => {
                ResolvedType::RustPath(info.path.clone())
            }
        },
        Some(SymbolKind::Type(_) | SymbolKind::Trait(_)) => ResolvedType::Named(name.to_owned()),
        _ => ResolvedType::TypeVar(name.to_owned()),
    }
}

/// The base a structured application of the Rust item `info` keeps: the name its import bound for a `Box` or a source
/// facade, else the item's canonical path.
pub(crate) fn rust_generic_base<'a>(name: &'a str, info: &'a RustItemInfo) -> &'a str {
    if rust_generic_preserves_nominal_ir(info) || is_wrapped_field_surface(name) {
        name
    } else {
        &info.path
    }
}

/// Whether `name` spells a source facade whose field access reads the value it wraps.
fn is_wrapped_field_surface(name: &str) -> bool {
    surface_types::from_str(name).is_some_and(surface_types::field_access_reads_wrapped_value)
}

/// Return whether one compiler-owned Rust generic keeps its structured semantic IR representation.
///
/// `Box[T]` participates in receiver/method semantics that consume `ResolvedType::Generic`. Other Rust applications,
/// without source-owned arguments retain their complete canonical display. Source-owned arguments instead stay
/// structural so their declaring identity crosses native generic boundaries.
pub(super) fn rust_generic_preserves_nominal_ir(info: &RustItemInfo) -> bool {
    let definition = info
        .metadata
        .as_deref()
        .and_then(|item| item.definition_path.as_deref())
        .unwrap_or(&info.path);
    incan_lang::interop::is_box_carrier_path(definition)
}

/// Look for a source nominal in a native argument using the caller's checked naming scope.
pub(crate) fn source_nominal_argument(ty: &ResolvedType, owns: &impl Fn(&str) -> bool) -> bool {
    let nested = |argument| source_nominal_argument(argument, owns);
    match ty {
        ResolvedType::Named(name) => owns(name),
        ResolvedType::Generic(name, arguments) => owns(name) || arguments.iter().any(nested),
        ResolvedType::Tuple(elements) => elements.iter().any(nested),
        ResolvedType::Ref(inner)
        | ResolvedType::RefMut(inner)
        | ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner)
        | ResolvedType::TypeToken(inner) => nested(inner),
        ResolvedType::FrozenDict(key, value) => nested(key) || nested(value),
        _ => false,
    }
}

/// Render one checked type as a Rust generic argument without retaining source-only collection spellings.
pub fn render_resolved_type_as_rust_arg(ty: &ResolvedType) -> String {
    render_rust_arg(ty, None, false)
}

/// Render checked signature substitutions without dropping a selected provider's qualified spelling.
pub(crate) fn render_rust_signature_argument(ty: &ResolvedType) -> String {
    render_rust_arg(ty, None, true)
}

/// Render the Rust shape while allowing diagnostics to name retained declarations at nominal leaves.
pub(crate) fn render_rust_arg_with_nominal_names<'a>(
    ty: &'a ResolvedType,
    names: Option<&dyn Fn(&'a str) -> &'a str>,
) -> String {
    render_rust_arg(ty, names, false)
}

/// Render nominal leaves in the naming scope chosen by the signature or diagnostic consumer.
fn render_rust_arg<'a>(
    ty: &'a ResolvedType,
    names: Option<&dyn Fn(&'a str) -> &'a str>,
    preserve_provider: bool,
) -> String {
    if let Some(signature) = ty.stored_callable_signature() {
        return render_rust_arg(signature, names, preserve_provider);
    }
    let nested = |ty| render_rust_arg(ty, names, preserve_provider);
    let nominal = |name| names.map_or(name, |spell| spell(name));
    match ty {
        ResolvedType::Never => "!".to_string(),
        ResolvedType::Int => "i64".to_string(),
        ResolvedType::Float => "f64".to_string(),
        ResolvedType::Numeric(id) => numerics::rust_name(*id).to_string(),
        ResolvedType::Bool => "bool".to_string(),
        ResolvedType::Str => "String".to_string(),
        ResolvedType::Bytes => "Vec<u8>".to_string(),
        ResolvedType::FrozenStr => "incan_std_primitives::frozen::FrozenStr".to_string(),
        ResolvedType::FrozenBytes => "incan_std_primitives::frozen::FrozenBytes".to_string(),
        ResolvedType::FrozenList(inner) => format!("incan_std_primitives::frozen::FrozenList<{}>", nested(inner)),
        ResolvedType::FrozenDict(key, value) => format!(
            "incan_std_primitives::frozen::FrozenDict<{}, {}>",
            nested(key),
            nested(value)
        ),
        ResolvedType::FrozenSet(inner) => {
            format!("incan_std_primitives::frozen::FrozenSet<{}>", nested(inner))
        }
        ResolvedType::Unit => "()".to_string(),
        ResolvedType::Named(name) if preserve_provider => name.clone(),
        ResolvedType::Named(name) => {
            let name = nominal(name);
            name.strip_prefix("pub::").unwrap_or(name).to_owned()
        }
        ResolvedType::Trait(identity) => identity.declaration_name.clone(),
        ResolvedType::TypeVar(name) => name.clone(),
        ResolvedType::Generic(name, args) => {
            // Precision and scale constrain source values; Rust sees their one registered decimal carrier.
            if numerics::decimal_constructor_from_str(name).is_some() {
                return RuntimeCarrier::Decimal.path().to_owned();
            }
            if collections::from_str(name.as_str()) == Some(CollectionTypeId::Tuple) {
                return render_rust_tuple(args, nested);
            }
            if args.is_empty() {
                return nominal(name).to_owned();
            }
            if name == "[]"
                && let [element] = args.as_slice()
            {
                return format!("[{}]", nested(element));
            }
            let base = match collections::from_str(name.as_str()) {
                Some(CollectionTypeId::List) => "Vec",
                Some(CollectionTypeId::Dict) => "std::collections::HashMap",
                Some(CollectionTypeId::Set) => "std::collections::HashSet",
                Some(CollectionTypeId::Option) => "Option",
                Some(CollectionTypeId::Result) => "Result",
                Some(CollectionTypeId::FrozenList) => "incan_std_primitives::frozen::FrozenList",
                Some(CollectionTypeId::FrozenDict) => "incan_std_primitives::frozen::FrozenDict",
                Some(CollectionTypeId::FrozenSet) => "incan_std_primitives::frozen::FrozenSet",
                Some(CollectionTypeId::Generator) => "incan_std_primitives::iter::Generator",
                Some(CollectionTypeId::Tuple) | None => nominal(name),
            };
            let rendered_args = args.iter().map(nested).collect::<Vec<_>>().join(", ");
            format!("{base}<{rendered_args}>")
        }
        ResolvedType::Function(params, ret) => {
            let params = params
                .iter()
                .map(|param| nested(&param.ty))
                .collect::<Vec<_>>()
                .join(", ");
            format!("fn({params}) -> {}", nested(ret))
        }
        ResolvedType::TypeToken(inner) => {
            format!("incan_std_primitives::reflection::TypeToken<{}>", nested(inner))
        }
        ResolvedType::Tuple(items) => render_rust_tuple(items, nested),
        ResolvedType::SelfType => "Self".to_string(),
        ResolvedType::Ref(inner) => format!("&{}", nested(inner)),
        ResolvedType::RefMut(inner) => format!("&mut {}", nested(inner)),
        ResolvedType::RustPath(path) => match names {
            Some(spell) => {
                std::fmt::from_fn(|f| incan_semantics_core::write_rust_type_with_nominal_names(f, path, spell))
                    .to_string()
            }
            None => path.clone(),
        },
        ResolvedType::CallSiteInfer | ResolvedType::Unknown => "_".to_string(),
    }
}

/// Render one checked tuple using Rust's single-element trailing-comma rule.
fn render_rust_tuple<'a>(items: &'a [ResolvedType], nested: impl Fn(&'a ResolvedType) -> String) -> String {
    let rendered = items.iter().map(nested).collect::<Vec<_>>();
    match rendered.as_slice() {
        [only] => format!("({only},)"),
        _ => format!("({})", rendered.join(", ")),
    }
}
