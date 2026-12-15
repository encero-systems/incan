//! Source spans occupied by checked documentation rather than native code.

use crate::ast::{Declaration, Program, Span};
use crate::typechecker::canonical_nodes::nominal_methods;

use super::decorator_metadata::leading_docstring;

/// Locate documentation that a native library's source map may omit without losing code positions.
/// A sole string expression can be the callable's result and remains in its source map.
pub fn native_documentation_spans(program: &Program) -> Vec<Span> {
    let mut documentation = program.declaration_documentation.clone();
    for declaration in &program.declarations {
        match &declaration.node {
            Declaration::Docstring(_) => documentation.push(declaration.span),
            Declaration::Function(function) => {
                if function.body.len() > 1 {
                    documentation.extend(leading_docstring(&function.body).map(|literal| literal.span));
                }
            }
            _ => {}
        }
        for method in nominal_methods(&declaration.node) {
            if let Some(body) = &method.node.body
                && body.len() > 1
            {
                documentation.extend(leading_docstring(body).map(|literal| literal.span));
            }
        }
    }
    documentation
}
