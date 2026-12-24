//! Standard-library type usage, type reference identities, and qualified type annotations.

use super::{
    CanonicalSymbolId, Declaration, HashSet, HirSourceSpan, ImportPath, Program, QualifiedTypeReferenceInfo,
    ResolvedType, RustImportBindingKind, SemanticSourceTargetKind, Span, Spanned, Symbol, SymbolKind, SymbolNamespace,
    SymbolOrigin, Type, TypeChecker, TypeInfo, TypeParam, canonical_public_library_type_name, errors, surface_types,
};
use crate::{symbols::ScopeKind, typechecker::ResolvedNamespaceMemberKind};

impl TypeChecker {
    /// Bind declared type parameters in the current lexical scope using their declaration identities.
    pub(super) fn define_type_parameter_bindings(&mut self, params: &[TypeParam]) {
        for param in params {
            self.symbols.define_with_target_kind(
                Symbol {
                    name: param.name.clone(),
                    kind: SymbolKind::Type(TypeInfo::Builtin),
                    span: param.span,
                    scope: 0,
                },
                SemanticSourceTargetKind::GenericBinder,
            );
        }
    }

    /// Collect annotations with the same lexical binder precedence as declaration checking.
    /// The callback returns signature metadata; the declaration itself is registered in the enclosing scope.
    pub(super) fn with_signature_binders<T>(
        &mut self,
        scope: ScopeKind,
        params: &[TypeParam],
        collect: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if params.is_empty() {
            return collect(self);
        }
        self.symbols.enter_signature_scope(scope);
        self.define_type_parameter_bindings(params);
        let result = collect(self);
        self.symbols.exit_scope();
        result
    }

    /// Validate the stdlib-owned type names anywhere inside one written annotation, reporting each that no binding in
    /// scope provides.
    pub(super) fn validate_stdlib_type_usage(&mut self, ty: &Spanned<Type>) {
        self.validate_stdlib_type_usage_inner(&ty.node, ty.span);
    }

    /// Validate stdlib-owned type names recursively inside a type annotation.
    pub(super) fn validate_stdlib_type_usage_inner(&mut self, ty: &Type, span: Span) {
        match ty {
            Type::Simple(name) => self.validate_stdlib_type_name(name, span),
            Type::Qualified(segments) => {
                if let Some(first) = segments.first() {
                    self.validate_stdlib_type_name(first, span);
                }
            }
            Type::Dotted(_) => {}
            Type::Generic(name, args) => {
                self.validate_stdlib_type_name(name, span);
                for arg in args {
                    self.validate_stdlib_type_usage_inner(&arg.node, arg.span);
                }
            }
            Type::DottedGeneric(_, args) => {
                for arg in args {
                    self.validate_stdlib_type_usage_inner(&arg.node, arg.span);
                }
            }
            Type::ConstrainedPrimitive(name, _) => self.validate_stdlib_type_name(name, span),
            Type::Function(params, ret) => {
                for param in params {
                    self.validate_stdlib_type_usage_inner(&param.node, param.span);
                }
                self.validate_stdlib_type_usage_inner(&ret.node, ret.span);
            }
            Type::SignatureParameter(parameter) => {
                self.validate_stdlib_type_usage_inner(&parameter.ty.node, parameter.ty.span);
            }
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) | Type::AsyncFunction(inner) => {
                self.validate_stdlib_type_usage_inner(&inner.node, inner.span);
            }
            Type::Tuple(elems) => {
                for elem in elems {
                    self.validate_stdlib_type_usage_inner(&elem.node, elem.span);
                }
            }
            Type::IntLiteral(_) | Type::Unit | Type::SelfType | Type::Infer => {}
        }
    }

    /// Report a stdlib surface type name (`Response`, `FieldInfo`, ...) that no binding in scope provides.
    ///
    /// A name the program declares at module scope is its own type and never the stdlib's, whether or not the
    /// declaration has been collected yet when this annotation is resolved: a model's own method signatures are
    /// collected before the model itself (#1795).
    pub(super) fn validate_stdlib_type_name(&mut self, name: &str, span: Span) {
        let Some(id) = surface_types::from_str(name) else {
            return;
        };
        if surface_types::stdlib_module_path(id).is_some()
            && !self.module_declared_type_names.contains(name)
            && self.symbols.lookup(name).is_none()
        {
            self.errors.push(errors::unknown_symbol(name, span));
        }
    }

    /// Collect the type names one program declares at module scope: models, classes, enums, newtypes, traits and
    /// type aliases.
    pub(super) fn collect_module_declared_type_names(program: &Program) -> HashSet<String> {
        program
            .declarations
            .iter()
            .filter_map(|decl| match &decl.node {
                Declaration::Model(model) => Some(model.name.clone()),
                Declaration::Class(class) => Some(class.name.clone()),
                Declaration::Enum(enum_decl) => Some(enum_decl.name.clone()),
                Declaration::Newtype(newtype) => Some(newtype.name.clone()),
                Declaration::Trait(trait_decl) => Some(trait_decl.name.clone()),
                Declaration::TypeAlias(alias) => Some(alias.name.clone()),
                _ => None,
            })
            .collect()
    }

    /// Record every compiler-proven declaration identity referenced by one source type annotation.
    ///
    /// Generic constructors and their arguments are independent reference sites, so the walk retains each AST
    /// node's own span. Qualified paths resolve through the checked import metadata rather than being reconstructed
    /// from their written spelling. `Self` records the enclosing concrete nominal declaration in methods and the
    /// enclosing trait declaration in an abstract trait signature.
    pub(super) fn record_type_reference_identities(&mut self, ty: &Spanned<Type>) {
        match &ty.node {
            Type::Simple(name) | Type::ConstrainedPrimitive(name, _) => {
                self.record_named_type_reference_identity(name, ty.span);
            }
            Type::Generic(name, args) => {
                self.record_named_type_reference_identity(name, ty.span);
                for arg in args {
                    self.record_type_reference_identities(arg);
                }
            }
            Type::DottedGeneric(segments, args) => {
                self.record_dotted_type_reference_identity(segments, ty.span);
                for arg in args {
                    self.record_type_reference_identities(arg);
                }
            }
            Type::Function(params, ret) => {
                for param in params {
                    self.record_type_reference_identities(param);
                }
                self.record_type_reference_identities(ret);
            }
            Type::SignatureParameter(parameter) => self.record_type_reference_identities(&parameter.ty),
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) | Type::AsyncFunction(inner) => {
                self.record_type_reference_identities(inner)
            }
            Type::Tuple(items) => {
                for item in items {
                    self.record_type_reference_identities(item);
                }
            }
            Type::SelfType => {
                if let Some(owner) = self
                    .current_method_owner
                    .clone()
                    .or_else(|| self.current_trait_name.clone())
                {
                    self.record_named_type_reference_identity(&owner, ty.span);
                }
            }
            Type::Qualified(segments) => self.record_qualified_rust_type_reference_identity(segments, ty.span),
            Type::Dotted(segments) => self.record_dotted_type_reference_identity(segments, ty.span),
            Type::IntLiteral(_) | Type::Unit | Type::Infer => {}
        }
    }

    /// Record one Rust item reached through an already-resolved `rust::` module binding.
    ///
    /// The import collector owns the root's canonical crate path. Appending the syntactically checked suffix yields
    /// the same target identity as a direct `from rust::... import Item` binding; no native Rust spelling or local
    /// alias is consulted.
    pub(super) fn record_qualified_rust_type_reference_identity(&mut self, segments: &[String], span: Span) {
        let Some((root, suffix)) = segments.split_first() else {
            return;
        };
        let Some(info) = self.lookup_symbol(root).and_then(|symbol| match &symbol.kind {
            SymbolKind::RustItem(info) if info.binding != RustImportBindingKind::FromImport => Some(info),
            _ => None,
        }) else {
            return;
        };
        let mut canonical_path = info.path.split("::").map(str::to_string).collect::<Vec<_>>();
        canonical_path.extend(suffix.iter().cloned());
        let Some(declaration_name) = canonical_path.last().cloned() else {
            return;
        };
        self.type_info.record_resolved_identity(
            span,
            CanonicalSymbolId {
                namespace: SymbolNamespace::OrdinaryLexical,
                origin: SymbolOrigin::RustCrate(canonical_path),
                declaration_name,
                kind: SemanticSourceTargetKind::RustItem,
                scope_discriminant: None,
                declaration_span: HirSourceSpan::new(0, 0),
            },
        );
    }

    /// Record one type reached through an already-resolved Incan module binding.
    ///
    /// The spelling was resolved by [`Self::resolve_qualified_type_annotations`] before this walk; this only attaches
    /// that proven identity to the reference site's own span.
    pub(super) fn record_dotted_type_reference_identity(&mut self, segments: &[String], span: Span) {
        let spelling = segments.join(".");
        if let Some(identity) = self
            .type_info
            .qualified_type_reference(&spelling)
            .map(|reference| reference.identity.clone())
        {
            self.type_info.record_resolved_identity(span, identity);
        }
    }

    /// Resolve every module-qualified spelling (`mod.Type`, `mod.Box[T]`) inside one annotation before the
    /// annotation itself is resolved.
    ///
    /// The shared type resolver only sees the symbol table, while a qualified spelling resolves through the module
    /// member registry, the stdlib cache, or a public library's checked manifest. So the checker proves each spelling
    /// here first and records the result keyed by the spelling; the resolver then reads that fact, and so does
    /// lowering when it places the nominal type. Nothing is reported here: the validation walk owns the diagnostic
    /// for a spelling that did not resolve, so it fires once in the checking pass like the other annotation
    /// diagnostics, while the facts are needed during declaration collection as well.
    pub(super) fn resolve_qualified_type_annotations(&mut self, ty: &Spanned<Type>) {
        match &ty.node {
            Type::Dotted(segments) => self.resolve_qualified_type_annotation(segments),
            Type::DottedGeneric(segments, args) => {
                self.resolve_qualified_type_annotation(segments);
                for arg in args {
                    self.resolve_qualified_type_annotations(arg);
                }
            }
            Type::Generic(_, args) | Type::Tuple(args) => {
                for arg in args {
                    self.resolve_qualified_type_annotations(arg);
                }
            }
            Type::Function(params, ret) => {
                for param in params {
                    self.resolve_qualified_type_annotations(param);
                }
                self.resolve_qualified_type_annotations(ret);
            }
            Type::SignatureParameter(parameter) => self.resolve_qualified_type_annotations(&parameter.ty),
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) | Type::AsyncFunction(inner) => {
                self.resolve_qualified_type_annotations(inner)
            }
            Type::Simple(_)
            | Type::Qualified(_)
            | Type::ConstrainedPrimitive(..)
            | Type::IntLiteral(_)
            | Type::Unit
            | Type::SelfType
            | Type::Infer => {}
        }
    }

    /// Resolve one module-qualified type spelling and retain the proof under that spelling.
    ///
    /// A spelling is a module-scope fact -- its root is a module binding and its tail names a member of that module --
    /// so every occurrence in one module resolves the same way. It is still resolved afresh each time rather than
    /// memoized: dependency interfaces are collected through this same path before the consumer's facts are reset,
    /// and two dependencies can spell `errors.T` against different `errors` bindings, so a remembered answer could
    /// outlive the binding it was proven against. A failed resolution removes any earlier entry for the same reason.
    pub(super) fn resolve_qualified_type_annotation(&mut self, segments: &[String]) {
        let spelling = segments.join(".");
        match self.qualified_type_declaration(segments) {
            Some(reference) => {
                self.type_info
                    .declarations
                    .qualified_type_references
                    .insert(spelling, reference);
            }
            None => {
                self.type_info.declarations.qualified_type_references.remove(&spelling);
            }
        }
    }

    /// Resolve the declaration a module-qualified type spelling names, if the checker can prove one.
    ///
    /// The root must be an Incan module binding; the remaining segments walk nested modules and end at a member that
    /// declares a type or trait. A Loaf module answers through its checked manifest and a source module through the
    /// module member registry, each the way the matching direct import would. The resolved type is the one that direct
    /// import would have bound -- the declaration's own name, the target of a non-generic source type alias, or the
    /// Loaf-qualified spelling -- so values checked against either spelling of the same declaration are compatible.
    /// `None` means no type was proven; it never means "assume the written path".
    pub(super) fn qualified_type_declaration(&mut self, segments: &[String]) -> Option<QualifiedTypeReferenceInfo> {
        let name = segments.last()?;
        let member = self.resolve_qualified_name(segments).ok()?;
        let identity = member.canonical?;
        let module_path = member.namespace_path.clone();
        let resolved = match member.kind {
            ResolvedNamespaceMemberKind::SurfaceType(surface) => {
                incan_semantics_core::body_ir::native_nominal_item(&identity).map_or_else(
                    || ResolvedType::Named(surface_types::as_str(surface).to_string()),
                    ResolvedType::RustPath,
                )
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::RustItem(info)) => ResolvedType::RustPath(info.path),
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Type(TypeInfo::TypeAlias))
                if member.public_library.is_none() =>
            {
                let import = ImportPath::simple(module_path.clone());
                self.dependency_member_type_alias_for_path(&import, name)
                    .filter(|alias| alias.type_params.is_empty())
                    .map_or_else(|| ResolvedType::Named(name.clone()), |alias| alias.target)
            }
            ResolvedNamespaceMemberKind::Symbol(SymbolKind::Type(_) | SymbolKind::Trait(_)) => {
                if let Some(library) = member.public_library.as_deref() {
                    let root_len = self.loaf_binding_root(library).len();
                    let mut source_type_path = member
                        .source_module_path
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .skip(root_len)
                        .cloned()
                        .collect::<Vec<_>>();
                    source_type_path.push(member.source_name);
                    ResolvedType::Named(canonical_public_library_type_name(
                        library,
                        &source_type_path.join("::"),
                    ))
                } else {
                    ResolvedType::Named(member.source_name)
                }
            }
            ResolvedNamespaceMemberKind::Symbol(_) | ResolvedNamespaceMemberKind::Method(_) => return None,
        };
        Some(QualifiedTypeReferenceInfo {
            identity,
            module_path,
            resolved,
        })
    }

    /// Return the canonical carrier proven for a module-qualified nominal spelling.
    ///
    /// Declaration collection records annotation proofs before body checking. Expression and pattern sites consume
    /// that same proof when present; a spelling used only in a body resolves through the same namespace boundary once
    /// instead. Neither path reconstructs declaration ownership from source text.
    pub(in crate::typechecker) fn qualified_nominal_carrier(&mut self, segments: &[String]) -> Option<String> {
        let spelling = segments.join(".");
        let identity = match self.type_info.qualified_type_reference(&spelling) {
            Some(reference) => reference.identity.clone(),
            None => self.qualified_type_declaration(segments)?.identity,
        };
        incan_semantics_core::body_ir::nominal_carrier_key(&identity)
    }

    /// Record one type-like lexical binding without guessing an identity from its source spelling.
    pub(super) fn record_named_type_reference_identity(&mut self, name: &str, span: Span) {
        if let Some(identity) = self.named_type_reference_identity(name) {
            self.type_info.record_resolved_identity(span, identity);
        }
    }

    /// Return the identity already assigned to a checked type binding; lexical names select bindings only here.
    pub(super) fn named_type_reference_identity(&self, name: &str) -> Option<CanonicalSymbolId> {
        self.symbols.lookup(name).and_then(|symbol_id| {
            let symbol = self.symbols.get(symbol_id)?;
            let type_like = matches!(symbol.kind, SymbolKind::Type(_) | SymbolKind::Trait(_))
                || matches!(
                    &symbol.kind,
                    SymbolKind::RustItem(info) if info.binding != RustImportBindingKind::CrateRoot
                );
            if !type_like {
                return None;
            }
            self.symbols.identity_of(symbol_id).cloned()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ResolvedType, TypeChecker, TypeInfo};
    use crate::{ast::Program, lexer, parser};
    use incan_lang::lang::types::collections::CollectionTypeId;

    /// Parse a source fixture while preserving lexer and parser errors.
    fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        Ok(parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
    }

    #[test]
    fn stdlib_spellings_are_generic_binders_in_collected_annotations() -> Result<(), Box<dyn std::error::Error>> {
        let program = parse(
            "pub model Input[Request]:\n    pub value: Request\n\n\
             pub class Output[Response]:\n    pub values: list[Response]\n\n\
             pub def identity[Request](value: Request) -> Request:\n    return value\n",
        )?;
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let Some(TypeInfo::Model(model)) = checker.lookup_type_info("Input") else {
            return Err("missing Input model".into());
        };
        let Some(TypeInfo::Class(class)) = checker.lookup_type_info("Output") else {
            return Err("missing Output class".into());
        };
        let request = ResolvedType::TypeVar("Request".into());
        let response = ResolvedType::TypeVar("Response".into());
        assert_eq!(model.fields.get("value").ok_or("missing value field")?.ty, request);
        assert_eq!(
            class.fields.get("values").ok_or("missing values field")?.ty,
            ResolvedType::builtin_generic(CollectionTypeId::List, vec![response])
        );
        let identity = checker
            .type_info
            .declarations
            .function_bindings
            .get("identity")
            .ok_or("missing function")?;
        assert_eq!(identity.params[0].ty, request);
        assert_eq!(identity.return_type, request);
        Ok(())
    }

    #[test]
    fn stdlib_spelling_still_requires_an_import_outside_its_binder() -> Result<(), Box<dyn std::error::Error>> {
        let source = "model Input[Request]:\n    value: Request\n\n\
                      model Unbound:\n    value: Request\n";
        let program = parse(source)?;
        let errors = TypeChecker::new()
            .check_test_program(&program)
            .err()
            .ok_or("expected an unknown symbol")?;
        let unbound = source.rfind("Request").ok_or("missing annotation")?;
        assert!(!errors.is_empty());
        for error in errors {
            assert_eq!(error.message, "Unknown symbol 'Request'");
            assert_eq!(error.span.start, unbound);
            assert_eq!(error.hints(), ["Did you forget to import it or define it?"]);
        }
        Ok(())
    }
}
