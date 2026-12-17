//! Authored error families, without executable carrier or diagnostic-storage decisions.

use super::{
    Decorator, EnumVariantAliasDecl, Expr, FieldDecl, Ident, MethodDecl, Span, Spanned, TraitBound, Type, TypeParam,
    Visibility,
};

/// A contextual RFC 131 declaration of a closed set of original error cases.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ErrorDecl {
    pub visibility: Visibility,
    pub decorators: Vec<Spanned<Decorator>>,
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub definition: ErrorDefinition,
}

/// Distinguish a family that defines cases from a declaration selecting existing cases.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum ErrorDefinition {
    /// Select the checked cases denoted by the authored singleton or union.
    Composition(Spanned<Type>),
    /// Define local cases and optionally include all cases from one parent.
    Family {
        parent: Option<Spanned<Type>>,
        traits: Vec<Spanned<TraitBound>>,
        docstring: Option<String>,
        members: Vec<Spanned<ErrorMemberDecl>>,
        methods: Vec<Spanned<MethodDecl>>,
    },
}

/// A member of an error namespace, in declaration order.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum ErrorMemberDecl {
    Case(ErrorCaseDecl),
    Alias(EnumVariantAliasDecl),
    Nested(ErrorDecl),
}

/// An immutable named payload, with independently authored rendering and direct causes.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ErrorCaseDecl {
    pub name: Ident,
    pub fields: Vec<Spanned<FieldDecl>>,
    pub message: Option<Spanned<Expr>>,
    pub causes: Vec<Spanned<Expr>>,
    /// Preserve the source form for formatting when the case has only a message.
    pub declaration_body: bool,
}

/// The source role of an alias generated for an error declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ErrorAliasRole {
    /// A closed set that owns a qualified error namespace.
    Family,
    /// An accessible path to one original case's payload type.
    Case,
}

impl ErrorAliasRole {
    /// Project the checked role into the optional case flag carried by declaration records.
    pub fn is_case(self) -> bool {
        self == Self::Case
    }

    /// Restore the role from a flag present only on compiler-projected error aliases.
    pub fn from_is_case(is_case: bool) -> Self {
        if is_case { Self::Case } else { Self::Family }
    }
}

/// The defining source path and declarations retained with a generated payload model.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ErrorCaseModel {
    pub path: Vec<Ident>,
    pub causes: Vec<Spanned<Expr>>,
    /// The generated message declaration, with its own semantic site at the authored case.
    pub message_span: Span,
}
