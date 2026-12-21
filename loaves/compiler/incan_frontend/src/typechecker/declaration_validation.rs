//! Alias, partial-preset, newtype-cycle and method alias declaration validation.

use super::{
    CallArg, CompileError, Declaration, DictEntry, Expr, HashMap, HashSet, ListEntry, MethodAliasDecl, MethodDecl,
    MethodPartialDecl, PartialArg, Program, Span, Spanned, Type, TypeChecker, Visibility, declaration_name, errors,
    is_public_decl,
};

/// A single-segment alias or partial in this module's projection graph.
struct ProjectionEdge<'source> {
    target: &'source str,
    span: Span,
    partial: bool,
}

impl TypeChecker {
    /// Validate alias and partial relationships that need declaration-level context before symbol collection flattens
    /// aliases and projected callable presets.
    pub(super) fn validate_alias_declarations(&mut self, program: &Program) {
        let mut public_decls = HashMap::new();
        let mut projection_edges = HashMap::new();
        let mut newtype_names = HashSet::new();
        let mut newtype_underlyings = HashMap::new();

        for decl in &program.declarations {
            if let Some(name) = declaration_name(decl) {
                public_decls.insert(name.to_string(), is_public_decl(decl));
            }
            if let Declaration::Newtype(nt) = &decl.node {
                newtype_names.insert(nt.name.clone());
            }
        }

        for decl in &program.declarations {
            match &decl.node {
                Declaration::Alias(_) | Declaration::Partial(_) => {
                    self.collect_checked_projection_target(decl, &public_decls, &mut projection_edges);
                }
                Declaration::Model(model) => {
                    self.validate_member_name_collisions(
                        &model.name,
                        &model.fields,
                        &model.method_aliases,
                        &model.method_partials,
                        &model.properties,
                        &model.methods,
                    );
                    self.validate_automatic_clone_field(&model.name, decl.span, &model.fields, &model.methods);
                    self.validate_method_alias_declarations(&model.name, &model.method_aliases, &model.methods);
                    self.validate_method_partial_declarations(
                        &model.name,
                        &model.method_aliases,
                        &model.method_partials,
                        &model.methods,
                    );
                }
                Declaration::Class(class) => {
                    self.validate_member_name_collisions(
                        &class.name,
                        &class.fields,
                        &class.method_aliases,
                        &class.method_partials,
                        &class.properties,
                        &class.methods,
                    );
                    self.validate_automatic_clone_field(&class.name, decl.span, &class.fields, &class.methods);
                    self.validate_method_alias_declarations(&class.name, &class.method_aliases, &class.methods);
                    self.validate_method_partial_declarations(
                        &class.name,
                        &class.method_aliases,
                        &class.method_partials,
                        &class.methods,
                    );
                }
                Declaration::Trait(tr) => {
                    self.validate_member_name_collisions(
                        &tr.name,
                        &[],
                        &tr.method_aliases,
                        &tr.method_partials,
                        &tr.properties,
                        &tr.methods,
                    );
                    self.validate_method_alias_declarations(&tr.name, &tr.method_aliases, &tr.methods);
                    self.validate_method_partial_declarations(
                        &tr.name,
                        &tr.method_aliases,
                        &tr.method_partials,
                        &tr.methods,
                    );
                }
                Declaration::Newtype(nt) => {
                    self.validate_member_name_collisions(
                        &nt.name,
                        &[],
                        &nt.method_aliases,
                        &nt.method_partials,
                        &[],
                        &nt.methods,
                    );
                    self.validate_method_alias_declarations(&nt.name, &nt.method_aliases, &nt.methods);
                    self.validate_method_partial_declarations(
                        &nt.name,
                        &nt.method_aliases,
                        &nt.method_partials,
                        &nt.methods,
                    );
                    if let Type::Simple(target) = &nt.underlying.node {
                        newtype_underlyings.insert(nt.name.clone(), (target.clone(), nt.underlying.span));
                    }
                }
                Declaration::Enum(en) => {
                    self.validate_enum_member_name_collisions(&en.name, &en.variants, &en.variant_aliases, &en.methods);
                }
                _ => {}
            }
        }

        self.validate_projection_cycles(&projection_edges);
        self.validate_newtype_underlying_cycles(&newtype_underlyings, &newtype_names);
    }

    /// Collect local alias or partial targets and reject public projections of private declarations before cycle
    /// checks.
    fn collect_checked_projection_target<'source>(
        &mut self,
        decl: &'source Spanned<Declaration>,
        public_decls: &HashMap<String, bool>,
        edges: &mut HashMap<&'source str, ProjectionEdge<'source>>,
    ) {
        match &decl.node {
            Declaration::Alias(alias) => {
                if let [target] = alias.target.segments.as_slice() {
                    edges
                        .entry(&alias.name)
                        .and_modify(|edge| {
                            if !edge.partial {
                                *edge = ProjectionEdge {
                                    target,
                                    span: decl.span,
                                    partial: false,
                                };
                            }
                        })
                        .or_insert(ProjectionEdge {
                            target,
                            span: decl.span,
                            partial: false,
                        });
                    if matches!(alias.visibility, Visibility::Public)
                        && public_decls.get(target).is_some_and(|is_public| !*is_public)
                    {
                        self.errors.push(CompileError::type_error(
                            format!(
                                "Public alias '{}' targets private symbol '{}'",
                                alias.name,
                                alias.target.segments.join(".")
                            ),
                            decl.span,
                        ));
                    }
                }
            }
            Declaration::Partial(partial) => {
                if let [target] = partial.target.segments.as_slice() {
                    edges.insert(
                        &partial.name,
                        ProjectionEdge {
                            target,
                            span: decl.span,
                            partial: true,
                        },
                    );
                    if matches!(partial.visibility, Visibility::Public)
                        && public_decls.get(target).is_some_and(|is_public| !*is_public)
                    {
                        self.errors.push(CompileError::type_error(
                            format!(
                                "Public partial '{}' targets private symbol '{}'",
                                partial.name,
                                partial.target.segments.join(".")
                            ),
                            decl.span,
                        ));
                    }
                }
                if matches!(partial.visibility, Visibility::Public) {
                    self.validate_public_partial_presets_do_not_reference_private_symbols(
                        &partial.name,
                        &partial.args,
                        public_decls,
                    );
                }
            }
            _ => {}
        }
    }

    /// Classify each local projection cycle once. Completed vertices never enter a later path, and the active
    /// path index identifies the cycle without a search along each edge.
    fn validate_projection_cycles(&mut self, edges: &HashMap<&str, ProjectionEdge<'_>>) {
        use std::collections::hash_map::Entry;

        let mut positions = HashMap::new();
        let mut path = Vec::new();
        let mut cycles = Vec::new();
        for &start in edges.keys() {
            let mut current = start;
            while let Some(edge) = edges.get(current) {
                match positions.entry(current) {
                    Entry::Occupied(visit) => {
                        if let Some(repeated) = *visit.get() {
                            cycles.push(Self::projection_cycle_diagnostic(&mut path[repeated..], edges));
                        }
                        break;
                    }
                    Entry::Vacant(slot) => {
                        slot.insert(Some(path.len()));
                        path.push(current);
                        current = edge.target;
                    }
                }
            }
            for member in path.drain(..) {
                positions.insert(member, None);
            }
        }
        cycles.sort_by_key(|error| error.span);
        self.errors.extend(cycles);
    }

    /// Anchor the diagnostic at the first authored member. Any partial in the cycle makes it a partial cycle.
    fn projection_cycle_diagnostic(cycle: &mut [&str], edges: &HashMap<&str, ProjectionEdge<'_>>) -> CompileError {
        let first = cycle
            .iter()
            .enumerate()
            .min_by_key(|(_, name)| edges[**name].span)
            .map_or(0, |(index, _)| index);
        cycle.rotate_left(first);
        let kind = if cycle.iter().any(|name| edges[name].partial) {
            "Partial"
        } else {
            "Alias"
        };
        let mut route = cycle.join(" -> ");
        route.push_str(" -> ");
        route.push_str(cycle[0]);
        CompileError::type_error(format!("{kind} cycle detected: {route}"), edges[cycle[0]].span)
    }

    /// Public partial provenance must remain checkable for consumers without private module state.
    pub(super) fn validate_public_partial_presets_do_not_reference_private_symbols(
        &mut self,
        partial_name: &str,
        args: &[PartialArg],
        public_decls: &HashMap<String, bool>,
    ) {
        for arg in args {
            self.validate_public_partial_preset_expr(partial_name, &arg.name, &arg.value, public_decls);
        }
    }

    /// Recursively reject private roots used by public partial preset values.
    pub(super) fn validate_public_partial_preset_expr(
        &mut self,
        partial_name: &str,
        preset_name: &str,
        expr: &Spanned<Expr>,
        public_decls: &HashMap<String, bool>,
    ) {
        if let Some(root) = preset_private_root(expr, public_decls) {
            self.errors.push(CompileError::type_error(
                format!("Public partial '{partial_name}' preset '{preset_name}' references private symbol '{root}'"),
                expr.span,
            ));
        }

        match &expr.node {
            Expr::Paren(inner) => {
                self.validate_public_partial_preset_expr(partial_name, preset_name, inner, public_decls)
            }
            Expr::List(entries) => {
                for entry in entries {
                    match entry {
                        ListEntry::Element(value) | ListEntry::Spread(value) => {
                            self.validate_public_partial_preset_expr(partial_name, preset_name, value, public_decls);
                        }
                    }
                }
            }
            Expr::Dict(entries) => {
                for entry in entries {
                    match entry {
                        DictEntry::Pair(key, value) => {
                            self.validate_public_partial_preset_expr(partial_name, preset_name, key, public_decls);
                            self.validate_public_partial_preset_expr(partial_name, preset_name, value, public_decls);
                        }
                        DictEntry::Spread(value) => {
                            self.validate_public_partial_preset_expr(partial_name, preset_name, value, public_decls);
                        }
                    }
                }
            }
            Expr::Call(_, _, args) => {
                for arg in args {
                    match arg {
                        CallArg::Positional(value)
                        | CallArg::Named(_, value)
                        | CallArg::PositionalUnpack(value)
                        | CallArg::KeywordUnpack(value) => {
                            self.validate_public_partial_preset_expr(partial_name, preset_name, value, public_decls)
                        }
                    }
                }
            }
            Expr::Constructor(_, args) => {
                for arg in args {
                    match arg {
                        CallArg::Positional(value)
                        | CallArg::Named(_, value)
                        | CallArg::PositionalUnpack(value)
                        | CallArg::KeywordUnpack(value) => {
                            self.validate_public_partial_preset_expr(partial_name, preset_name, value, public_decls)
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Reject direct and indirect cycles in newtype underlying declarations before coercion planning.
    pub(super) fn validate_newtype_underlying_cycles(
        &mut self,
        newtype_underlyings: &HashMap<String, (String, Span)>,
        newtype_names: &HashSet<String>,
    ) {
        let mut reported = HashSet::new();
        for (name, (_, span)) in newtype_underlyings {
            let mut path = Vec::new();
            let mut current = name.clone();
            while let Some((target, _)) = newtype_underlyings.get(&current) {
                if !newtype_names.contains(target) {
                    break;
                }
                if let Some(cycle_start) = path.iter().position(|seen| seen == &current) {
                    let mut cycle = path[cycle_start..].to_vec();
                    cycle.push(current.clone());
                    let key = cycle.join(" -> ");
                    if reported.insert(key.clone()) {
                        self.errors.push(errors::newtype_coercion_cycle(&key, *span));
                    }
                    break;
                }
                path.push(current);
                current = target.clone();
            }
        }
    }

    /// Validate same-type method alias names and targets for one method-bearing declaration.
    pub(super) fn validate_method_alias_declarations(
        &mut self,
        owner: &str,
        aliases: &[Spanned<MethodAliasDecl>],
        methods: &[Spanned<MethodDecl>],
    ) {
        let method_names: HashSet<&str> = methods
            .iter()
            .filter(|method| self.member_binding_is_active(method.span))
            .map(|method| method.node.name.as_str())
            .collect();
        let mut alias_targets = HashMap::new();

        for alias in aliases {
            if !self.member_binding_is_active(alias.span) {
                continue;
            }
            if !method_names.contains(alias.node.target.as_str()) {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Method alias '{}.{}' targets unknown method '{}'",
                        owner, alias.node.name, alias.node.target
                    ),
                    alias.span,
                ));
            }
            alias_targets.insert(alias.node.name.clone(), (alias.node.target.clone(), alias.span));
        }

        self.validate_method_alias_cycles(owner, &alias_targets);
    }

    /// Reject direct and indirect cycles between method aliases on one owner type.
    pub(super) fn validate_method_alias_cycles(
        &mut self,
        owner: &str,
        alias_targets: &HashMap<String, (String, Span)>,
    ) {
        let mut reported = HashSet::new();
        for (name, (_, span)) in alias_targets {
            let mut path = Vec::new();
            let mut current = name.clone();
            while let Some((target, _)) = alias_targets.get(&current) {
                if let Some(cycle_start) = path.iter().position(|seen| seen == &current) {
                    let mut cycle = path[cycle_start..].to_vec();
                    cycle.push(current.clone());
                    let key = cycle.join(" -> ");
                    if reported.insert(key.clone()) {
                        self.errors.push(CompileError::type_error(
                            format!("Method alias cycle detected on '{owner}': {key}"),
                            *span,
                        ));
                    }
                    break;
                }
                path.push(current);
                current = target.clone();
            }
        }
    }

    /// Validate same-type method partial names and targets before collection turns them into method metadata.
    pub(super) fn validate_method_partial_declarations(
        &mut self,
        owner: &str,
        aliases: &[Spanned<MethodAliasDecl>],
        partials: &[Spanned<MethodPartialDecl>],
        methods: &[Spanned<MethodDecl>],
    ) {
        let method_names: HashSet<&str> = methods
            .iter()
            .filter(|method| self.member_binding_is_active(method.span))
            .map(|method| method.node.name.as_str())
            .collect();
        let alias_names: HashSet<&str> = aliases
            .iter()
            .filter(|alias| self.member_binding_is_active(alias.span))
            .map(|alias| alias.node.name.as_str())
            .collect();

        for partial in partials {
            if !self.member_binding_is_active(partial.span) {
                continue;
            }
            if !method_names.contains(partial.node.target.as_str())
                && !alias_names.contains(partial.node.target.as_str())
            {
                self.errors.push(CompileError::type_error(
                    format!(
                        "Method partial '{}.{}' targets unknown method '{}'",
                        owner, partial.node.name, partial.node.target
                    ),
                    partial.span,
                ));
            }
        }
    }
}

/// Return the private top-level root named by a declaration-safe preset expression, if any.
pub(super) fn preset_private_root(expr: &Spanned<Expr>, public_decls: &HashMap<String, bool>) -> Option<String> {
    match &expr.node {
        Expr::Ident(name) => public_decls
            .get(name)
            .is_some_and(|is_public| !*is_public)
            .then(|| name.clone()),
        Expr::Field(base, _) => preset_private_root(base, public_decls),
        Expr::Paren(inner) => preset_private_root(inner, public_decls),
        Expr::Call(callee, _, _) => preset_private_root(callee, public_decls),
        Expr::Constructor(name, _) => public_decls
            .get(name)
            .is_some_and(|is_public| !*is_public)
            .then(|| name.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod projection_tests {
    use std::fmt::Write as _;

    use super::TypeChecker;

    /// A reverse chain resolves through a partial. Cycles report their first written member once, even with feeders.
    #[test]
    fn projections_resolve_forward_and_report_each_cycle_once() -> Result<(), Box<dyn std::error::Error>> {
        let mut forward = String::new();
        for index in 0..64 {
            writeln!(forward, "link_{index} = alias link_{}", index + 1)?;
        }
        forward.push_str(
            "link_64 = partial source(value=3)\n\ndef source(value: int) -> int:\n    return value\n\ndef main() -> None:\n    result: int = link_0()\n",
        );
        let tokens = crate::lexer::lex(&forward).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        TypeChecker::new()
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;

        let cyclic =
            "feeder = alias right\nleft = alias right\nright = alias left\na = partial b(value=1)\nb = alias a\n";
        let tokens = crate::lexer::lex(cyclic).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let errors = TypeChecker::new()
            .check_test_program(&program)
            .err()
            .ok_or("projection cycles were accepted")?;
        let cycles: Vec<_> = errors
            .iter()
            .filter(|error| error.message.contains("cycle detected"))
            .map(|error| (error.span.start, error.message.as_str()))
            .collect();
        assert_eq!(
            cycles,
            [
                (
                    cyclic.find("left =").ok_or("missing alias")?,
                    "Alias cycle detected: left -> right -> left"
                ),
                (
                    cyclic.find("a =").ok_or("missing partial")?,
                    "Partial cycle detected: a -> b -> a"
                ),
            ],
        );
        Ok(())
    }
}
