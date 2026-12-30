//! Select the callable contract exposed by a signature query.

use incan_lang::{interop::capabilities::CallableReceiver, lang::stdlib};
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::library_fact_archive::SignatureDocumentationRead;

use crate::api_metadata::{ApiDeclaration, CheckedApiMetadataPackage, SourceAnchor};
use crate::ast::{Expr, ParamKind, Receiver, Spanned};
use crate::diagnostics::CompileError;
use crate::library_manifest::TypeParamExport;
use crate::symbols::{ResolvedType, SymbolKind};
use crate::typechecker::signature_reflection::{
    CheckedSignatureReflection, ReflectedDocumentation, ReflectedParameter, ReflectedReceiver,
};

use super::{MethodCallSite, TypeChecker};

impl TypeChecker {
    /// Type a zero-argument query with the standard carrier and retain the receiver's checked signature.
    pub(super) fn check_signature_reflection(&mut self, call: &MethodCallSite<'_>) -> ResolvedType {
        self.validate_reflection_magic_call(call.method, call.type_args, call.args, call.span);
        let mut declaration = call.base;
        while let Expr::Paren(inner) = &declaration.node {
            declaration = inner;
        }
        let saved = self.signature_query_receiver.replace(declaration.span);
        let receiver = self.check_expr(call.base);
        self.signature_query_receiver = saved;
        let Some(signature) = self.reflected_signature(declaration, &receiver) else {
            if receiver != ResolvedType::Unknown {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Type '{}' has no checked callable signature",
                        self.diagnostic_type(&receiver)
                    ),
                    call.base.span,
                ));
            }
            return ResolvedType::Unknown;
        };
        let Some(result) = self.reflection_carrier_type(stdlib::signature::SIGNATURE) else {
            self.errors.push(CompileError::type_error(
                "The installed standard library does not publish SignatureInfo".into(),
                call.span,
            ));
            return ResolvedType::Unknown;
        };
        for &carrier in &stdlib::signature::CARRIERS[1..] {
            if self.reflection_carrier_type(carrier).is_none() {
                self.errors.push(CompileError::type_error(
                    format!("The installed standard library does not publish {carrier}"),
                    call.span,
                ));
                return ResolvedType::Unknown;
            }
        }
        self.type_info
            .expressions
            .signature_reflections
            .insert(call.span, signature);
        result
    }

    /// Read the checked function, adoption, or signature promised by the current binder.
    fn reflected_signature(
        &mut self,
        expression: &Spanned<Expr>,
        receiver: &ResolvedType,
    ) -> Option<CheckedSignatureReflection> {
        let nominal = self.reflected_call_method(receiver);
        let generic = self.active_type_param_name(receiver);
        let mut method = None;
        let (shape, access) = if let Some((shape, info)) = nominal {
            let access = if info.receiver == Some(Receiver::Mutable) {
                CallableReceiver::Mutable
            } else {
                CallableReceiver::Shared
            };
            method = Some(info);
            (shape, access)
        } else if let Some(binder) = generic {
            let bounds = self.innermost_type_param_bounds(binder)?;
            let bound = bounds.iter().find(|bound| self.is_callable_bound(bound))?;
            let [shape] = bound.type_args.as_slice() else {
                return None;
            };
            (shape.clone(), CallableReceiver::Shared)
        } else {
            let (shape, access) = self.stored_callable_carrier(expression, receiver)?;
            (shape.into_owned(), access)
        };
        let ResolvedType::Function(parameters, result) = &shape else {
            return None;
        };
        let bound_method = self.type_info.expressions.bound_method_values.get(&expression.span);
        let erased = bound_method.is_none() && (receiver.stored_callable_signature().is_some() || generic.is_some());
        let identity = self
            .type_info
            .resolved_identity(expression.span)
            .cloned()
            .filter(|identity| {
                !erased
                    && matches!(
                        identity.kind,
                        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
                    )
            })
            .or_else(|| method.as_ref()?.identity.clone());
        let binding = if let Some(method) = bound_method {
            Some((
                "bound",
                if method.mutable {
                    CallableReceiver::Mutable
                } else {
                    access
                },
            ))
        } else if !erased && !matches!(receiver, ResolvedType::Function(..)) {
            Some(("value", access))
        } else {
            None
        };
        let receiver = binding.map(|(source, access)| ReflectedReceiver {
            source: source.into(),
            access: match access {
                CallableReceiver::Shared => "read",
                CallableReceiver::Mutable => "mutate",
                CallableReceiver::Consuming => "consume",
            }
            .into(),
        });
        let parameters = parameters
            .iter()
            .map(|slot| ReflectedParameter {
                name: slot.name.clone(),
                ty: self.reflected_type(&slot.ty, erased, slot.surface_type_name.as_deref()),
                kind: parameter_kind(slot.kind).into(),
                required: slot.kind.is_fixed() && !slot.has_default,
                mutable: slot.is_mut,
            })
            .collect();
        let (canonical, doc, mut type_parameters, published_read) = identity.as_ref().map_or_else(
            || (None, ReflectedDocumentation::None, Vec::new(), None),
            |identity| self.reflected_declaration(identity, expression),
        );
        if let Some(method) = method {
            type_parameters = method.type_params;
        }
        let identity_source_read = identity.as_ref().and_then(|identity| {
            self.dependency_source_callables
                .get(identity)
                .map(|metadata| (metadata.module.clone(), metadata.owner.clone()))
                .or_else(|| self.local_signature_documentation_read(identity))
        });
        Some(CheckedSignatureReflection {
            parameters,
            returns: self.reflected_type(result, erased, None),
            receiver,
            name: identity.map(|identity| identity.declaration_name),
            identity: canonical,
            type_parameters,
            doc,
            published_read,
            source_read: identity_source_read,
        })
    }

    /// Attach original declaration metadata only when the checked receiver identifies a named declaration.
    fn reflected_declaration(
        &mut self,
        identity: &CanonicalSymbolId,
        expression: &Spanned<Expr>,
    ) -> (
        Option<String>,
        ReflectedDocumentation,
        Vec<String>,
        Option<SignatureDocumentationRead>,
    ) {
        if self.refuse_source_callable_metadata(identity, expression.span) {
            return (None, ReflectedDocumentation::None, Vec::new(), None);
        }
        if let Some(metadata) = self.dependency_source_callables.get(identity) {
            return (
                Some(metadata.identity.clone()),
                metadata
                    .doc
                    .clone()
                    .map_or(ReflectedDocumentation::None, ReflectedDocumentation::Published),
                metadata.type_parameters.clone(),
                None,
            );
        }
        let stable = self.type_info.declarations.source_identities.get(identity);
        if let SymbolOrigin::Package { library, module_path } = &identity.origin
            && let Some((entry, callable)) = self
                .loaves
                .package_names()
                .filter(|(_, name)| *name == library.as_str())
                .filter_map(|(key, _)| self.loaves.entry(key))
                .find_map(|entry| {
                    let metadata = &entry.artifact.manifest.contract_metadata;
                    let callable = metadata
                        .api
                        .as_ref()
                        .and_then(|api| published_callable(api, module_path, identity));
                    // Methods are declarations inside their owner's API, not root exports of the identity graph.
                    (callable.is_some() || metadata.identity_graph.publishes(identity)).then_some((entry, callable))
                })
        {
            let metadata = &entry.artifact.manifest.contract_metadata;
            let signature = metadata
                .identity_graph
                .function_source_signature(identity)
                .ok()
                .flatten()
                .cloned();
            let canonical = if identity.kind == SemanticSourceTargetKind::Method {
                Some(identity.render_compact())
            } else {
                StableDeclarationId::from_canonical(identity, signature, None).map(|id| id.render_compact())
            };
            if let Some((anchor, parameters)) = callable {
                let (doc, read) = match self.loaves.reflected_docstring(&entry.key, &anchor.id) {
                    Ok(selected) => (
                        selected
                            .doc
                            .map_or(ReflectedDocumentation::None, ReflectedDocumentation::Published),
                        selected.read,
                    ),
                    Err(error) => {
                        self.errors
                            .push(CompileError::type_error(error.to_string(), expression.span));
                        (ReflectedDocumentation::None, None)
                    }
                };
                return (
                    canonical,
                    doc,
                    parameters.iter().map(|param| param.name.clone()).collect(),
                    read,
                );
            }
            return (canonical, ReflectedDocumentation::None, Vec::new(), None);
        }
        let canonical = stable.map(StableDeclarationId::render_compact);
        let doc = stable
            .cloned()
            .map_or(ReflectedDocumentation::None, ReflectedDocumentation::Source);
        let binders = match &expression.node {
            Expr::Ident(name) => self
                .symbols
                .lookup(name)
                .and_then(|id| self.symbols.get(id))
                .and_then(|symbol| match &symbol.kind {
                    SymbolKind::Function(info) => Some(info.type_params.clone()),
                    _ => None,
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        (canonical, doc, binders, None)
    }
}

/// Select the exact callable's anchor and binders in its admitting package API, including overloaded methods.
fn published_callable<'a>(
    api: &'a CheckedApiMetadataPackage,
    module_path: &[String],
    identity: &CanonicalSymbolId,
) -> Option<(&'a SourceAnchor, &'a [TypeParamExport])> {
    let module = api.modules.iter().find(|module| module.module_path == module_path)?;
    for declaration in &module.declarations {
        let methods = match declaration {
            ApiDeclaration::Function(function)
                if identity.kind == SemanticSourceTargetKind::Function
                    && function.name == identity.declaration_name
                    && function.anchor.span == identity.declaration_span =>
            {
                return Some((&function.anchor, &function.type_params));
            }
            ApiDeclaration::Model(item) => &item.methods,
            ApiDeclaration::Class(item) => &item.methods,
            ApiDeclaration::Enum(item) => &item.methods,
            ApiDeclaration::Newtype(item) => &item.methods,
            ApiDeclaration::Trait(item) => &item.methods,
            _ => continue,
        };
        if let Some(method) = methods
            .iter()
            .find(|method| method.canonical.as_ref().is_some_and(|id| id.represents(identity)))
        {
            return Some((&method.anchor, &method.type_params));
        }
    }
    None
}

/// Render the checker's binding role, independently of whether it supplies a name.
fn parameter_kind(kind: ParamKind) -> &'static str {
    match kind {
        ParamKind::Normal => "positional_or_keyword",
        ParamKind::PositionalOnly => "positional_only",
        ParamKind::KeywordOnly => "keyword_only",
        ParamKind::RestPositional => "variadic_positional",
        ParamKind::RestKeyword => "variadic_keyword",
    }
}

#[cfg(test)]
mod tests;
