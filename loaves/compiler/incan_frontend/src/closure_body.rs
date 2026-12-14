//! Make a deferred expression available to the ordinary checked callable-body producer.

use crate::ast::{Expr, FunctionDecl, Param, Spanned, Statement, Type, Visibility};
use incan_lang::lang::conventions::RESERVED_COMPILER_NAME_PREFIX;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

/// The reserved name of a closure's nested declaration. Its owner and lexical position distinguish it.
pub(crate) fn name() -> String {
    format!("{RESERVED_COMPILER_NAME_PREFIX}closure")
}

/// Recognize a closure's reserved lexical declaration when recording its containing callable.
pub(crate) fn is_closure(identity: &CanonicalSymbolId) -> bool {
    identity.kind == SemanticSourceTargetKind::Function
        && identity.declaration_name.strip_prefix(RESERVED_COMPILER_NAME_PREFIX) == Some("closure")
}

/// An authored closure's body evaluates its single expression and returns the result. The deferred callable's
/// checked binding owns its signature; this source projection supplies only its parameter tokens and operation.
pub(crate) fn source_function(name: &str, params: &[Spanned<Param>], body: &Spanned<Expr>) -> FunctionDecl {
    FunctionDecl {
        visibility: Visibility::Private,
        decorators: Vec::new(),
        surface_modifiers: Vec::new(),
        name: name.into(),
        type_params: Vec::new(),
        params: params.to_vec(),
        return_type: Spanned::new(Type::Infer, body.span),
        result_source: None,
        body: vec![Spanned::new(Statement::Return(Some(body.clone())), body.span)],
    }
}
