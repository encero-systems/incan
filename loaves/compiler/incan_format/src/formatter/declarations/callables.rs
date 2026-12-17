//! Function, method and property formatting, receivers, parameters, decorators, fields and bounds.

use incan_syntax::ast::{LifecycleMetadata, RenameMetadata};

use super::{
    Decorator, DecoratorArg, DecoratorArgValue, Expr, FieldDecl, Formatter, FunctionDecl, ImportPath, Literal,
    MadePrivateMetadata, MethodDecl, Param, ParamKind, PropertyDecl, Receiver, ResultSource, Spanned, Statement,
    TraitBound, TypeParam, Visibility,
};

impl Formatter {
    /// Write a declaration or variant's bracketed rename descriptor without discarding history or overrides.
    pub(super) fn format_declaration_rename(&mut self, rename: Option<&RenameMetadata>) {
        if let Some(rename) = rename {
            self.writer.write(" [");
            let entries = [
                ("package", rename.package.as_ref()),
                ("registry", rename.registry.as_ref()),
            ];
            self.format_rename_fact(
                &rename.names,
                rename.names_were_list,
                rename.was_block,
                rename.lifecycle.as_ref(),
                &entries,
            );
            self.writer.write("]");
        }
    }

    /// Write the shared scalar, list or block syntax used by field, declaration and variant rename descriptors.
    fn format_rename_fact(
        &mut self,
        names: &[Spanned<String>],
        names_were_list: bool,
        was_block: bool,
        lifecycle: Option<&LifecycleMetadata>,
        namespace: &[(&str, Option<&Spanned<String>>)],
    ) {
        self.writer.write(if was_block {
            "renamed_from { name="
        } else {
            "renamed_from="
        });
        if names_were_list {
            self.writer.write("[");
        }
        for (index, earlier) in names.iter().enumerate() {
            if index > 0 {
                self.writer.write(", ");
            }
            self.writer.write("\"");
            self.writer.write(&super::escape_value_enum_string(&earlier.node));
            self.writer.write("\"");
        }
        if names_were_list {
            self.writer.write("]");
        }
        if was_block {
            let lifecycle_entries = lifecycle.map(|labels| {
                [
                    ("since", labels.since.as_ref()),
                    ("retire_in", labels.retire_in.as_ref()),
                    ("message", labels.message.as_ref()),
                    ("by", labels.by.as_ref()),
                    ("issue", labels.issue.as_ref()),
                ]
            });
            for (key, value) in namespace.iter().chain(lifecycle_entries.iter().flatten()) {
                if let Some(value) = value {
                    self.writer.write(", ");
                    self.writer.write(key);
                    self.writer.write("=\"");
                    self.writer.write(&super::escape_value_enum_string(&value.node));
                    self.writer.write("\"");
                }
            }
            self.writer.write(" }");
        }
    }

    // ---- Functions and methods ----

    /// Separate a parsed leading string statement from the executable suite for docstring formatting.
    pub(super) fn split_leading_docstring<'a>(
        &self,
        body: &'a [Spanned<Statement>],
    ) -> (Option<&'a str>, &'a [Spanned<Statement>]) {
        let Some(first) = body.first() else {
            return (None, body);
        };

        match &first.node {
            Statement::Expr(expr) => match &expr.node {
                Expr::Literal(Literal::String(doc)) => (Some(doc.as_str()), &body[1..]),
                _ => (None, body),
            },
            _ => (None, body),
        }
    }

    /// Format a function declaration, wrapping its parameter list when the header exceeds the line-length target.
    pub(super) fn format_function(&mut self, func: &FunctionDecl) {
        for dec in &func.decorators {
            self.format_decorator(&dec.node);
        }

        let checkpoint = self.writer.checkpoint();
        self.write_function_prefix(func.visibility, func.is_async(), &func.name, &func.type_params);
        self.writer.write("(");
        self.format_params(&func.params);
        self.writer.write(") -> ");
        self.format_type(&func.return_type.node);
        self.format_result_source(func.result_source.as_ref());
        self.writer.write(":");
        if self.writer.line_length_exceeded() {
            self.writer.restore(checkpoint);
            self.write_function_prefix(func.visibility, func.is_async(), &func.name, &func.type_params);
            self.writer.write("(");
            self.format_params_multiline(None, &func.params);
            self.writer.write(") -> ");
            self.format_type(&func.return_type.node);
            self.format_result_source(func.result_source.as_ref());
            self.writer.write(":");
        }
        self.writer.newline();

        self.writer.indent();

        if func.body.is_empty() {
            self.writer.writeln("pass");
        } else {
            let (docstring, body) = self.split_leading_docstring(&func.body);
            if let Some(docstring) = docstring {
                self.format_docstring(docstring);
            }

            if body.is_empty() && docstring.is_none() {
                self.writer.writeln("pass");
            } else {
                for stmt in body {
                    self.format_statement(stmt);
                }
            }
        }

        self.writer.dedent();
    }

    /// Write the parsed result-source relationship without reconstructing it from a type display.
    pub(super) fn format_result_source(&mut self, source: Option<&Spanned<ResultSource>>) {
        if let Some(source) = source {
            self.writer.write(" from ");
            self.writer.write(&source.node.binding.node);
            for field in &source.node.fields {
                self.writer.write(".");
                self.writer.write(&field.node);
            }
        }
    }

    /// Format a method declaration, wrapping receiver and parameter lines when the header exceeds the target length.
    pub(super) fn format_method(&mut self, method: &MethodDecl) {
        for dec in &method.decorators {
            self.format_decorator(&dec.node);
        }

        let checkpoint = self.writer.checkpoint();
        self.write_method_prefix(method);
        self.writer.write("(");
        self.format_receiver_and_params(method.receiver.as_ref(), &method.params);
        self.writer.write(")");
        self.format_method_trait_target(method);
        self.writer.write(" -> ");
        self.format_type(&method.return_type.node);
        self.format_result_source(method.result_source.as_ref());

        if method.body.is_none() {
            if self.writer.line_length_exceeded() {
                self.writer.restore(checkpoint);
                self.write_method_prefix(method);
                self.writer.write("(");
                self.format_params_multiline(method.receiver.as_ref(), &method.params);
                self.writer.write(")");
                self.format_method_trait_target(method);
                self.writer.write(" -> ");
                self.format_type(&method.return_type.node);
                self.format_result_source(method.result_source.as_ref());
            }
            self.writer.newline();
            return;
        }

        self.writer.write(":");
        if self.writer.line_length_exceeded() {
            self.writer.restore(checkpoint);
            self.write_method_prefix(method);
            self.writer.write("(");
            self.format_params_multiline(method.receiver.as_ref(), &method.params);
            self.writer.write(")");
            self.format_method_trait_target(method);
            self.writer.write(" -> ");
            self.format_type(&method.return_type.node);
            self.format_result_source(method.result_source.as_ref());
            self.writer.write(":");
        }
        self.writer.newline();
        self.writer.indent();

        if let Some(body) = &method.body {
            let (docstring, body) = self.split_leading_docstring(body);
            if let Some(docstring) = docstring {
                self.format_docstring(docstring);
            }

            if body.is_empty() && docstring.is_none() {
                self.writer.writeln("pass");
            } else {
                for stmt in body {
                    self.format_statement(stmt);
                }
            }
        }

        self.writer.dedent();
    }

    /// Format a computed property declaration.
    pub(super) fn format_property(&mut self, property: &PropertyDecl) {
        self.write_visibility(property.visibility);
        self.writer.write("property ");
        self.writer.write(&property.name);
        self.writer.write(" -> ");
        self.format_type(&property.return_type.node);
        self.format_result_source(property.result_source.as_ref());

        if property.body.is_none() {
            self.writer.newline();
            return;
        }

        self.writer.writeln(":");
        self.writer.indent();

        if let Some(body) = &property.body {
            let (docstring, body) = self.split_leading_docstring(body);
            if let Some(docstring) = docstring {
                self.format_docstring(docstring);
            }

            if body.is_empty() && docstring.is_none() {
                self.writer.writeln("pass");
            } else {
                for stmt in body {
                    self.format_statement(stmt);
                }
            }
        }

        self.writer.dedent();
    }

    /// Write the reusable prefix before a function's opening parameter parenthesis.
    pub(super) fn write_function_prefix(
        &mut self,
        visibility: Visibility,
        is_async: bool,
        name: &str,
        type_params: &[TypeParam],
    ) {
        self.write_visibility(visibility);
        if is_async {
            self.writer.write("async ");
        }
        self.writer.write("def ");
        self.writer.write(name);
        self.format_type_params(type_params);
    }

    /// Write the reusable prefix before a method's opening parameter parenthesis.
    pub(super) fn write_method_prefix(&mut self, method: &MethodDecl) {
        self.write_visibility(method.visibility);
        if method.is_async() {
            self.writer.write("async ");
        }
        self.writer.write("def ");
        self.writer.write(&method.name);
        if !method.type_params.is_empty() {
            self.format_type_params(&method.type_params);
        }
    }

    /// Format the optional `for Trait` target before a method return annotation.
    pub(super) fn format_method_trait_target(&mut self, method: &MethodDecl) {
        if let Some(target) = &method.trait_target {
            self.writer.write(" for ");
            self.format_trait_bound(&target.node);
        }
    }

    /// Format an explicit method receiver.
    pub(super) fn format_receiver(&mut self, receiver: &Receiver) {
        match receiver {
            Receiver::Immutable => self.writer.write("self"),
            Receiver::Mutable => self.writer.write("mut self"),
        }
    }

    /// Format an inline method receiver followed by ordinary parameters.
    pub(super) fn format_receiver_and_params(&mut self, receiver: Option<&Receiver>, params: &[Spanned<Param>]) {
        if let Some(receiver) = receiver {
            self.format_receiver(receiver);
            if !params.is_empty() {
                self.writer.write(", ");
            }
        }
        self.format_params(params);
    }

    /// Format a multiline receiver/parameter list inside an already-opened signature.
    pub(super) fn format_params_multiline(&mut self, receiver: Option<&Receiver>, params: &[Spanned<Param>]) {
        let trailing_commas = self.writer.config().trailing_commas;
        self.writer.newline();
        self.writer.indent();
        if let Some(receiver) = receiver {
            self.format_receiver(receiver);
            if trailing_commas || !params.is_empty() {
                self.writer.write(",");
            }
            self.writer.newline();
        }
        let positional_end = params
            .iter()
            .rposition(|param| param.node.kind == ParamKind::PositionalOnly);
        let mut previous = None;
        for (i, param) in params.iter().enumerate() {
            if param.node.kind.starts_bare_keyword_group(previous) {
                self.writer.write("*,");
                self.writer.newline();
            }
            self.format_param(&param.node);
            if trailing_commas || i + 1 < params.len() || positional_end == Some(i) {
                self.writer.write(",");
            }
            self.writer.newline();
            if positional_end == Some(i) {
                self.writer.write(if trailing_commas || i + 1 < params.len() {
                    "/,"
                } else {
                    "/"
                });
                self.writer.newline();
            }
            previous = Some(param.node.kind);
        }
        self.writer.dedent();
    }

    // ---- Decorators ----

    /// Format one declaration decorator, preserving `@name` versus `@name()`.
    pub(super) fn format_decorator(&mut self, dec: &Decorator) {
        self.writer.write("@");
        self.format_decorator_path(&dec.path);
        if !dec.type_args.is_empty() {
            self.writer.write("[");
            for (idx, arg) in dec.type_args.iter().enumerate() {
                if idx > 0 {
                    self.writer.write(", ");
                }
                self.format_type(&arg.node);
            }
            self.writer.write("]");
        }
        if dec.is_call {
            self.writer.write("(");
            for (i, arg) in dec.args.iter().enumerate() {
                if i > 0 {
                    self.writer.write(", ");
                }
                match arg {
                    DecoratorArg::Positional(expr) => self.format_spanned_expr(expr),
                    DecoratorArg::Named(name, value) => {
                        self.writer.write(name);
                        self.writer.write("=");
                        match value {
                            DecoratorArgValue::Type(ty) => self.format_type(&ty.node),
                            DecoratorArgValue::Expr(expr) => self.format_spanned_expr(expr),
                        }
                    }
                }
            }
            self.writer.write(")");
        }
        self.writer.newline();
    }

    /// Write a decorator path with the namespace separators accepted for decorator lookup.
    pub(super) fn format_decorator_path(&mut self, path: &ImportPath) {
        self.format_module_path(path, "crate");
    }

    // ---- Fields and params ----

    /// Render a field with its authored visibility, emitting `pub` only when the field is explicitly public.
    pub(super) fn format_field(&mut self, field: &FieldDecl) {
        self.write_visibility(field.visibility);
        self.writer.write(&field.name);
        let alias = field.metadata.alias.as_deref();
        let description = field.metadata.description.as_deref();
        let use_as_sugar = alias.is_some() && description.is_none();
        let has_bracket_metadata = !use_as_sugar && alias.is_some()
            || description.is_some()
            || field.metadata.renamed_from_key_span.is_some()
            || field.metadata.canonical.is_some()
            || field.metadata.made_private.is_some();

        if has_bracket_metadata {
            self.writer.write(" [");
            let mut wrote = false;
            if !use_as_sugar && let Some(alias) = alias {
                self.writer.write("alias=\"");
                self.writer.write(alias);
                self.writer.write("\"");
                wrote = true;
            }
            if let Some(description) = description {
                if wrote {
                    self.writer.write(", ");
                }
                self.writer.write("description=\"");
                self.writer.write(description);
                self.writer.write("\"");
                wrote = true;
            }
            if field.metadata.renamed_from_key_span.is_some() {
                if wrote {
                    self.writer.write(", ");
                }
                self.format_rename_fact(
                    &field.metadata.renamed_from,
                    field.metadata.renamed_from_was_list,
                    field.metadata.renamed_from_was_block,
                    field.metadata.renamed_from_lifecycle.as_ref(),
                    &[],
                );
                wrote = true;
            }
            if let Some(canonical) = &field.metadata.canonical {
                if wrote {
                    self.writer.write(", ");
                }
                self.writer.write("canonical=");
                self.writer.write(if canonical.node { "true" } else { "false" });
                wrote = true;
            }
            if let Some(made_private) = &field.metadata.made_private {
                if wrote {
                    self.writer.write(", ");
                }
                self.format_made_private_field_metadata(made_private);
            }
            self.writer.write("]");
        }
        if use_as_sugar {
            self.writer.write(" as \"");
            self.writer.write(alias.unwrap_or_default());
            self.writer.write("\"");
        }
        self.writer.write(": ");
        self.format_type(&field.ty.node);
        if let Some(default) = &field.default {
            self.writer.write(" = ");
            self.format_spanned_expr(default);
        }
        self.writer.newline();
    }

    /// Render RFC 150 field lifecycle metadata in its shortest canonical form.
    fn format_made_private_field_metadata(&mut self, metadata: &MadePrivateMetadata) {
        let only_message = metadata.message.is_some()
            && metadata.since.is_none()
            && metadata.retire_in.is_none()
            && metadata.by.is_none()
            && metadata.issue.is_none()
            && metadata.replacement.is_none();
        if only_message {
            self.writer.write("made_private=\"");
            if let Some(message) = &metadata.message {
                self.writer.write(&message.node);
            }
            self.writer.write("\"");
            return;
        }
        let has_lifecycle_facts = metadata.since.is_some()
            || metadata.retire_in.is_some()
            || metadata.message.is_some()
            || metadata.by.is_some()
            || metadata.issue.is_some()
            || metadata.replacement.is_some();
        if !has_lifecycle_facts {
            self.writer.write("made_private=true");
            return;
        }

        self.writer.write("made_private { ");
        let mut wrote = false;
        for (key, value) in [
            ("since", &metadata.since),
            ("retire_in", &metadata.retire_in),
            ("message", &metadata.message),
            ("by", &metadata.by),
            ("issue", &metadata.issue),
        ] {
            let Some(value) = value else {
                continue;
            };
            if wrote {
                self.writer.write(", ");
            }
            self.writer.write(key);
            self.writer.write("=\"");
            self.writer.write(&value.node);
            self.writer.write("\"");
            wrote = true;
        }
        if let Some(replacement) = &metadata.replacement {
            if wrote {
                self.writer.write(", ");
            }
            self.writer.write("replacement=");
            self.format_module_path(&replacement.node, "crate");
        }
        self.writer.write(" }");
    }

    /// Write an inline parameter list, preserving each parameter's default expression spelling.
    pub(in crate::formatter) fn format_params(&mut self, params: &[Spanned<Param>]) {
        let positional_end = params
            .iter()
            .rposition(|param| param.node.kind == ParamKind::PositionalOnly);
        let mut previous = None;
        for (i, param) in params.iter().enumerate() {
            if i > 0 {
                self.writer.write(", ");
            }
            if param.node.kind.starts_bare_keyword_group(previous) {
                self.writer.write("*, ");
            }
            self.format_param(&param.node);
            if positional_end == Some(i) {
                self.writer.write(", /");
            }
            previous = Some(param.node.kind);
        }
    }

    /// Format one function parameter.
    pub(super) fn format_param(&mut self, param: &Param) {
        if param.is_mut {
            self.writer.write("mut ");
        }
        match param.kind {
            ParamKind::Normal | ParamKind::PositionalOnly | ParamKind::KeywordOnly => {}
            ParamKind::RestPositional => self.writer.write("*"),
            ParamKind::RestKeyword => self.writer.write("**"),
        }
        self.writer.write(&param.name);
        self.writer.write(": ");
        self.format_type(&param.ty.node);
        if let Some(default) = &param.default {
            self.writer.write(" = ");
            self.format_spanned_expr(default);
        }
    }

    // ---- Type parameters and trait bounds ----

    /// Write type parameters and inferred trait members with their bounds in declaration order.
    pub(super) fn format_type_params(&mut self, params: &[TypeParam]) {
        if !params.is_empty() {
            self.writer.write("[");
            for (i, param) in params.iter().enumerate() {
                if i > 0 {
                    self.writer.write(", ");
                }
                if param.inferred {
                    self.writer.write("infer ");
                }
                self.writer.write(&param.name);
                self.format_type_param_bounds(&param.bounds);
            }
            let projected = params.iter().flat_map(|param| &param.projected_bounds);
            for (index, obligation) in projected.enumerate() {
                self.writer.write(if index == 0 { " where " } else { ", " });
                self.format_type(&obligation.target.node);
                self.format_type_param_bounds(&obligation.bounds);
            }
            self.writer.write("]");
        }
    }

    /// Write one `with` clause for either a binder or a type operation over a binder.
    fn format_type_param_bounds(&mut self, bounds: &[TraitBound]) {
        match bounds {
            [] => {}
            [bound] => {
                self.writer.write(" with ");
                self.format_trait_bound(bound);
            }
            bounds => {
                self.writer.write(" with (");
                for (index, bound) in bounds.iter().enumerate() {
                    if index > 0 {
                        self.writer.write(", ");
                    }
                    self.format_trait_bound(bound);
                }
                self.writer.write(")");
            }
        }
    }

    /// Write a trait bound and its type arguments using the parsed bound path.
    pub(super) fn format_trait_bound(&mut self, bound: &TraitBound) {
        self.writer.write(&bound.name);
        if !bound.type_args.is_empty() {
            self.writer.write("[");
            for (i, arg) in bound.type_args.iter().enumerate() {
                if i > 0 {
                    self.writer.write(", ");
                }
                self.format_type(&arg.node);
            }
            self.writer.write("]");
        }
    }

    /// Format a comma-separated trait adoption list on the current line.
    pub(super) fn format_trait_bounds_inline(&mut self, bounds: &[Spanned<TraitBound>]) {
        for (i, bound) in bounds.iter().enumerate() {
            if i > 0 {
                self.writer.write(", ");
            }
            self.format_trait_bound(&bound.node);
        }
    }

    /// Format a parenthesized one-bound-per-line trait adoption list.
    pub(super) fn format_trait_bounds_multiline(&mut self, bounds: &[Spanned<TraitBound>]) {
        let trailing_commas = self.writer.config().trailing_commas;
        self.writer.write("(");
        self.writer.newline();
        self.writer.indent();
        for (i, bound) in bounds.iter().enumerate() {
            self.format_trait_bound(&bound.node);
            if trailing_commas || i + 1 < bounds.len() {
                self.writer.write(",");
            }
            self.writer.newline();
        }
        self.writer.dedent();
        self.writer.write(")");
    }
}
