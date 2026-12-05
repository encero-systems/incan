//! RFC 120 member-name collisions and source-ordered member bindings.

use super::{
    BindingRegistration, CompileError, EnumVariantAliasDecl, FieldDecl, HashMap, HashSet, MemberBindingKind,
    MemberBindingSurface, MethodAliasDecl, MethodDecl, MethodPartialDecl, PropertyDecl, Span, Spanned, TypeChecker,
    VariantDecl, errors, register_binding,
};

impl TypeChecker {
    /// Register every authored member spelling through one source-ordered first-wins collision mechanism.
    ///
    /// Model/class fields and properties occupy the instance surface. Receiverless methods occupy the type surface,
    /// so their spelling may match an instance member without becoming ambiguous at either use site. Method aliases
    /// and partials inherit the surface of the method they project.
    pub(super) fn validate_member_name_collisions(
        &mut self,
        owner: &str,
        fields: &[Spanned<FieldDecl>],
        aliases: &[Spanned<MethodAliasDecl>],
        partials: &[Spanned<MethodPartialDecl>],
        properties: &[Spanned<PropertyDecl>],
        methods: &[Spanned<MethodDecl>],
    ) {
        let mut method_surfaces: HashMap<String, HashSet<MemberBindingSurface>> = HashMap::new();
        for method in methods {
            method_surfaces
                .entry(method.node.name.clone())
                .or_default()
                .insert(MemberBindingSurface::for_method(&method.node));
        }
        let mut alias_surfaces: HashMap<String, HashSet<MemberBindingSurface>> = HashMap::new();
        for alias in aliases {
            if let Some(surfaces) = method_surfaces.get(&alias.node.target) {
                alias_surfaces.insert(alias.node.name.clone(), surfaces.clone());
            }
        }

        let mut declarations =
            Vec::with_capacity(fields.len() + aliases.len() + partials.len() + properties.len() + methods.len());
        declarations.extend(fields.iter().map(|field| {
            (
                field.node.name.clone(),
                MemberBindingKind::Field,
                MemberBindingSurface::Instance,
                field.span,
            )
        }));
        declarations.extend(methods.iter().map(|method| {
            (
                method.node.name.clone(),
                MemberBindingKind::Method,
                MemberBindingSurface::for_method(&method.node),
                method.span,
            )
        }));
        declarations.extend(properties.iter().map(|property| {
            (
                property.node.name.clone(),
                MemberBindingKind::Property,
                MemberBindingSurface::Instance,
                property.span,
            )
        }));
        for alias in aliases {
            let surfaces = alias_surfaces
                .get(&alias.node.name)
                .cloned()
                .unwrap_or_else(|| HashSet::from([MemberBindingSurface::Instance]));
            declarations.extend(surfaces.into_iter().map(|surface| {
                (
                    alias.node.name.clone(),
                    MemberBindingKind::MethodAlias,
                    surface,
                    alias.span,
                )
            }));
        }
        for partial in partials {
            let surfaces = method_surfaces
                .get(&partial.node.target)
                .or_else(|| alias_surfaces.get(&partial.node.target))
                .cloned()
                .unwrap_or_else(|| HashSet::from([MemberBindingSurface::Instance]));
            declarations.extend(surfaces.into_iter().map(|surface| {
                (
                    partial.node.name.clone(),
                    MemberBindingKind::MethodPartial,
                    surface,
                    partial.span,
                )
            }));
        }
        self.register_source_ordered_member_bindings(owner, declarations);
    }

    /// Register enum variants, their aliases, and enum methods through the shared member-namespace mechanism.
    pub(super) fn validate_enum_member_name_collisions(
        &mut self,
        owner: &str,
        variants: &[Spanned<VariantDecl>],
        aliases: &[Spanned<EnumVariantAliasDecl>],
        methods: &[Spanned<MethodDecl>],
    ) {
        let mut declarations = Vec::with_capacity(variants.len() + aliases.len() + methods.len());
        declarations.extend(variants.iter().map(|variant| {
            (
                variant.node.name.clone(),
                MemberBindingKind::Variant,
                MemberBindingSurface::Type,
                variant.span,
            )
        }));
        declarations.extend(aliases.iter().map(|alias| {
            (
                alias.node.name.clone(),
                MemberBindingKind::VariantAlias,
                MemberBindingSurface::Type,
                alias.span,
            )
        }));
        declarations.extend(methods.iter().map(|method| {
            (
                method.node.name.clone(),
                MemberBindingKind::Method,
                MemberBindingSurface::for_method(&method.node),
                method.span,
            )
        }));
        self.register_source_ordered_member_bindings(owner, declarations);
    }

    /// Apply the one source-ordered, first-wins collision decision shared by every member-bearing declaration.
    pub(super) fn register_source_ordered_member_bindings(
        &mut self,
        owner: &str,
        mut declarations: Vec<(String, MemberBindingKind, MemberBindingSurface, Span)>,
    ) {
        declarations.sort_by_key(|(_, _, _, span)| *span);

        let mut seen = HashMap::new();
        for (name, kind, surface, span) in declarations {
            match register_binding(&mut seen, (name.clone(), surface), (kind, span)) {
                BindingRegistration::Registered => {
                    self.record_member_declaration_identity(&name, kind, span);
                }
                BindingRegistration::Collision {
                    existing: (MemberBindingKind::Method, _),
                } if kind == MemberBindingKind::Method => {
                    // Same-name methods form one overload binding.
                    self.record_member_declaration_identity(&name, kind, span);
                }
                BindingRegistration::Collision {
                    existing: (previous_kind, previous_span),
                } => {
                    self.reject_member_name_collision(owner, &name, (previous_kind, previous_span), (kind, span));
                }
            }
        }
    }

    /// Check the auto-derived instance method with the same spelling as a stored field. A written instance method
    /// already occupies the same slot and has its collision reported by the authored registry.
    pub(super) fn validate_automatic_clone_field(
        &mut self,
        owner: &str,
        owner_span: Span,
        fields: &[Spanned<FieldDecl>],
        methods: &[Spanned<MethodDecl>],
    ) {
        use incan_lang::lang::surface::methods::clone_methods::{self, CloneMethodId};
        let name = clone_methods::as_str(CloneMethodId::Clone);
        if let Some(field) = fields.iter().find(|field| field.node.name == name)
            && !methods.iter().any(|method| {
                method.node.name == name
                    && MemberBindingSurface::for_method(&method.node) == MemberBindingSurface::Instance
            })
        {
            self.validate_provided_field_collision(owner, field, owner_span);
        }
    }

    /// Check an already selected instance method supplied by the owning type or an adoption against its stored field.
    /// The source of a provided method is the type header or adoption that brings it onto the instance surface.
    pub(super) fn validate_provided_field_collision(
        &mut self,
        owner: &str,
        field: &Spanned<FieldDecl>,
        method_span: Span,
    ) {
        if !self.member_binding_is_active(field.span) {
            return;
        }
        let field_binding = (MemberBindingKind::Field, field.span);
        let method_binding = (MemberBindingKind::Method, method_span);
        let (first, second) = if method_span.start <= field.span.start {
            (method_binding, field_binding)
        } else {
            (field_binding, method_binding)
        };
        self.reject_member_name_collision(owner, &field.node.name, first, second);
    }

    /// Refuse the later binding in a source-ordered collision and give both declarations to the common diagnostic.
    fn reject_member_name_collision(
        &mut self,
        owner: &str,
        name: &str,
        (first_kind, first_span): (MemberBindingKind, Span),
        (kind, span): (MemberBindingKind, Span),
    ) {
        self.rejected_member_bindings.insert(span);
        self.record_member_name_collision(owner, name, first_kind, first_span, kind, span);
    }

    /// Return whether one member declaration survived the shared first-wins registry.
    pub(crate) fn member_binding_is_active(&self, span: Span) -> bool {
        !self.rejected_member_bindings.contains(&span)
    }

    /// Export one accepted source-owned member declaration from the shared member registry.
    pub(super) fn record_member_declaration_identity(&mut self, name: &str, kind: MemberBindingKind, span: Span) {
        let Some(kind) = kind.declaration_kind() else {
            // Aliases and partials introduce bindings to an existing method declaration; they do not mint one.
            return;
        };
        let identity = self.symbols.member_declaration_identity(name, kind, span);
        self.type_info
            .declarations
            .member_declaration_identities
            .insert(span, identity);
    }

    /// Render one collision already decided by the shared member registration.
    pub(super) fn record_member_name_collision(
        &mut self,
        owner: &str,
        name: &str,
        previous_kind: MemberBindingKind,
        previous_span: Span,
        kind: MemberBindingKind,
        span: Span,
    ) {
        if matches!(
            previous_kind,
            MemberBindingKind::Variant | MemberBindingKind::VariantAlias
        ) && matches!(kind, MemberBindingKind::Variant | MemberBindingKind::VariantAlias)
        {
            self.errors.push(errors::duplicate_binding(name, previous_span, span));
            return;
        }

        let message = match kind {
            MemberBindingKind::MethodAlias => {
                format!("Duplicate method alias '{}' on '{}'", name, owner)
            }
            MemberBindingKind::MethodPartial => {
                format!("Duplicate method partial '{}.{}'", owner, name)
            }
            _ => format!(
                "Duplicate member '{}.{}' declared as both {} and {}",
                owner,
                name,
                previous_kind.label(),
                kind.label()
            ),
        };
        self.errors
            .push(CompileError::type_error(message, span).with_note(format!(
                "First declaration span: {}..{}",
                previous_span.start, previous_span.end
            )));
    }
}

#[cfg(test)]
mod tests {
    use crate::typechecker::TypeChecker;

    /// A declaration keeps one instance member per spelling and labels the second written binding.
    #[test]
    fn stored_fields_and_receiver_methods_collide_in_source_order() -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            (
                "model",
                "    callback: int\n\n    def callback(self) -> int:\n        return 7",
                "def callback",
                "field and method",
            ),
            (
                "class",
                "    def callback(self) -> int:\n        return 7\n\n    callback: int",
                "callback: int",
                "method and field",
            ),
        ];
        for (kind, body, second, names) in cases {
            let source = format!("{kind} Operation:\n{body}\n");
            let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
            let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            let errors = TypeChecker::new()
                .check_test_program(&program)
                .err()
                .ok_or("accepted both instance members")?;
            let error = errors.first().ok_or("missing collision")?;
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(error.message.contains(names), "{error:?}");
            assert!(error.message.contains("Operation.callback"), "{error:?}");
            let second_start = source.find(second).ok_or("bad source fixture")?;
            assert_eq!(error.span.start, second_start, "{error:?}");
        }
        Ok(())
    }
}
