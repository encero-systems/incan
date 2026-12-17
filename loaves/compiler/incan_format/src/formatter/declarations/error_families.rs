//! Format the authored error declaration without changing payload, message, or cause syntax.

use incan_lang::lang::keywords::ERROR_FAMILY;
use incan_syntax::ast::{ErrorCaseDecl, ErrorDecl, ErrorDefinition, ErrorMemberDecl};

use super::Formatter;

impl Formatter {
    /// Write one error family or composition, preserving the authored order of its namespace.
    pub(super) fn format_error_family(&mut self, error: &ErrorDecl, top_level: bool) {
        for decorator in &error.decorators {
            self.format_decorator(&decorator.node);
        }
        if top_level {
            self.write_visibility(error.visibility);
        }
        self.writer.write(ERROR_FAMILY);
        self.writer.write(" ");
        self.writer.write(&error.name);
        self.format_type_params(&error.type_params);
        match &error.definition {
            ErrorDefinition::Composition(selection) => {
                self.writer.write(" = ");
                self.format_type(&selection.node);
                self.writer.newline();
            }
            ErrorDefinition::Family {
                parent,
                traits,
                docstring,
                members,
                methods,
            } => {
                if let Some(parent) = parent {
                    self.writer.write(" extends ");
                    self.format_type(&parent.node);
                }
                if !traits.is_empty() {
                    self.writer.write(" with ");
                    self.format_trait_bounds_inline(traits);
                }
                self.writer.writeln(":");
                self.writer.indent();
                if let Some(docstring) = docstring {
                    self.format_docstring(docstring);
                    self.writer.newline();
                }
                for member in members {
                    match &member.node {
                        ErrorMemberDecl::Case(case) => self.format_error_case(case),
                        ErrorMemberDecl::Alias(alias) => self.format_enum_variant_alias(alias),
                        ErrorMemberDecl::Nested(nested) => self.format_error_family(nested, false),
                    }
                }
                self.format_methods_with_spacing(methods, !members.is_empty());
                self.writer.dedent();
            }
        }
    }

    /// Keep all fields in the case header and keep authored cause expressions independent of its own message.
    fn format_error_case(&mut self, case: &ErrorCaseDecl) {
        self.writer.write(&case.name);
        if !case.fields.is_empty() {
            self.writer.write("(");
            for (index, field) in case.fields.iter().enumerate() {
                if index > 0 {
                    self.writer.write(", ");
                }
                self.writer.write(&field.node.name);
                self.writer.write(": ");
                self.format_type(&field.node.ty.node);
                if let Some(default) = &field.node.default {
                    self.writer.write(" = ");
                    self.format_expr(&default.node);
                }
            }
            self.writer.write(")");
        }
        if case.declaration_body {
            self.writer.writeln(":");
            self.writer.indent();
            if let Some(message) = &case.message {
                self.writer.write("message = ");
                self.format_expr(&message.node);
                self.writer.newline();
            }
            if !case.causes.is_empty() {
                self.writer.write("caused_by = ");
                for (index, cause) in case.causes.iter().enumerate() {
                    if index > 0 {
                        self.writer.write(", ");
                    }
                    self.format_expr(&cause.node);
                }
                self.writer.newline();
            }
            self.writer.dedent();
        } else {
            if let Some(message) = &case.message {
                self.writer.write(" = ");
                self.format_expr(&message.node);
            }
            self.writer.newline();
        }
    }
}
