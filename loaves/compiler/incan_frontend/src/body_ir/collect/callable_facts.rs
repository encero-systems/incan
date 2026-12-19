//! Function default sources, published callable returns and defaults, and local function declarations.

use super::{
    CanonicalSymbolId, FunctionDefaultSource, FunctionDefaultSources, HashMap, HashSet, IncanType,
    LocalFunctionDeclarations, SemanticSourceTargetKind, TypeCheckInfo, ast, bir,
    is_direct_replacement_checked_newtype,
};

/// The key under which a method's parameter defaults are recorded beside the function and constructor ones. A type
/// name never contains a dot, so a method key cannot collide with a function or constructor key.
pub(in crate::body_ir) fn method_default_key(owner: &str, method: &str) -> String {
    format!("{}.{method}", declared_owner_name(owner))
}

/// The declared name of a nominal owner, which a checked type may spell as its encoded carrier key
/// (`__incan_carrier_<kind>_<module length>_<module hex>_<name length>_<name hex>`).
fn declared_owner_name(owner: &str) -> String {
    let Some(rest) = owner.strip_prefix(incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX) else {
        return owner.to_owned();
    };
    let mut parts = rest.split('_');
    let decoded = parts.nth(4).and_then(|hex| {
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|index| {
                hex.get(index..index + 2)
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            })
            .collect::<Option<Vec<u8>>>()?;
        String::from_utf8(bytes).ok()
    });
    decoded.unwrap_or_else(|| owner.to_owned())
}

/// Collect the source expressions a synthesized partial or bound method needs to retain target defaults in Body IR: a
/// function's parameter defaults, a model's or class's field defaults, a plain newtype's required value parameter,
/// and each method's parameter defaults, in declaration order.
pub(in crate::body_ir) fn collect_function_default_sources(
    program: &ast::Program,
    type_info: &TypeCheckInfo,
) -> FunctionDefaultSources {
    let mut sources: FunctionDefaultSources = program
        .declarations
        .iter()
        .filter_map(|decl| match &decl.node {
            ast::Declaration::Function(function) => Some((
                function.name.clone(),
                function
                    .params
                    .iter()
                    .map(|param| FunctionDefaultSource {
                        param_span: param.span,
                        default: param.node.default.clone(),
                    })
                    .collect(),
            )),
            ast::Declaration::Model(model) => Some((model.name.clone(), field_default_sources(&model.fields))),
            ast::Declaration::Class(class) => Some((class.name.clone(), field_default_sources(&class.fields))),
            ast::Declaration::Newtype(newtype)
                if newtype.type_params.is_empty()
                    && is_direct_replacement_checked_newtype(decl.span, newtype, type_info)
                    && type_info
                        .declarations
                        .declaration_identities
                        .get(&decl.span)
                        .is_some_and(|identity| super::partials::plain_newtype_partial(identity, type_info)) =>
            {
                Some((
                    newtype.name.clone(),
                    vec![FunctionDefaultSource {
                        param_span: newtype.underlying.span,
                        default: None,
                    }],
                ))
            }
            _ => None,
        })
        .collect();
    for declaration in &program.declarations {
        let (owner, methods) = match &declaration.node {
            ast::Declaration::Model(model) => (&model.name, &model.methods),
            ast::Declaration::Class(class) => (&class.name, &class.methods),
            ast::Declaration::Newtype(newtype) => (&newtype.name, &newtype.methods),
            _ => continue,
        };
        for method in methods {
            let parameters = method
                .node
                .params
                .iter()
                .map(|param| FunctionDefaultSource {
                    param_span: param.span,
                    default: param.node.default.clone(),
                })
                .collect();
            sources.insert(method_default_key(owner, &method.node.name), parameters);
        }
    }
    sources
}

/// Retain each declared field's default expression in declaration order, as a constructor's parameter defaults.
pub(super) fn field_default_sources(fields: &[ast::Spanned<ast::FieldDecl>]) -> Vec<FunctionDefaultSource> {
    fields
        .iter()
        .map(|field| FunctionDefaultSource {
            param_span: field.span,
            default: field.node.default.clone(),
        })
        .collect()
}

/// Read only a closed, synchronous source method's own checked newtype return binding. Other copies still contribute
/// a denial to conflict detection, so losing this binding cannot make context order decide whether storage is valid.
pub(in crate::body_ir) fn declared_newtype_return_owner(body: &bir::Body) -> Option<&CanonicalSymbolId> {
    if body.is_async || !body.type_parameters.is_empty() {
        return None;
    }
    let IncanType::Named(name) = &body.return_type else {
        return None;
    };
    body.named_type_identities
        .get(name)
        .filter(|owner| owner.kind == SemanticSourceTargetKind::Newtype)
}

/// Collect the exact source spans eligible for same-module direct named-call dispatch.
///
/// The returned map retains declaration authority rather than resolving consumer spellings.
pub(in crate::body_ir) fn collect_local_function_declarations(program: &ast::Program) -> LocalFunctionDeclarations {
    let mut declarations = LocalFunctionDeclarations::new();
    for declaration in &program.declarations {
        let name = match &declaration.node {
            ast::Declaration::Function(function) => &function.name,
            ast::Declaration::Partial(partial) => &partial.name,
            _ => continue,
        };
        declarations.entry(name.clone()).or_default().push(declaration.span);
    }
    declarations
}

/// Retain exact physical function identities whose checked declaration needs no type-argument instantiation.
/// Intrinsic references can omit expression snapshots, but generic or imported declarations cannot use this fallback.
pub(in crate::body_ir) fn collect_local_nongeneric_function_identities(
    program: &ast::Program,
    type_info: &TypeCheckInfo,
) -> HashSet<CanonicalSymbolId> {
    program
        .declarations
        .iter()
        .filter_map(|declaration| {
            let ast::Declaration::Function(function) = &declaration.node else {
                return None;
            };
            if !function.type_params.is_empty() {
                return None;
            }
            type_info
                .declarations
                .function_bindings_by_span
                .get(&declaration.span)
                .and_then(|binding| binding.identity.clone())
        })
        .collect()
}
