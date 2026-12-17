//! Abstract Syntax Tree definitions for Incan
//!
//! This module defines all AST node types for the Incan language, following the grammar defined in our RFCs. The types
//! are organized into submodules by language component; everything is re-exported here so callers can continue to use
//! `use incan_syntax::ast::*`.

mod core;
mod decls;
mod error_decls;
mod exprs;
mod imports;
mod stmts;
mod types;
mod visitor;

pub(crate) use self::core::serialize_debug;
pub use self::core::{Declaration, Ident, Program, Span, Spanned, Visibility};
pub use decls::{
    AliasDecl, AssociatedTypeDecl, CapabilityDecl, CapabilityScopeDim, ClassDecl, Decorator, DecoratorArg,
    DecoratorArgValue, EnumDecl, EnumVariantAliasDecl, FieldDecl, FieldMetadata, FunctionDecl, InteropAdapterKind,
    InteropDirection, InteropEdgeDecl, LifecycleMetadata, MadePrivateMetadata, MethodAliasDecl, MethodDecl,
    MethodPartialDecl, ModelDecl, NewtypeDecl, Param, PartialDecl, ProjectedTypeBound, PropertyDecl, RebindingDecl,
    Receiver, RenameMetadata, ResultSource, SurfaceModifier, TestModuleDecl, TraitBound, TraitDecl, TypeAliasDecl,
    TypeParam, ValueEnumLiteral, ValueEnumType, VariantDecl,
};
pub use error_decls::{ErrorAliasRole, ErrorCaseDecl, ErrorCaseModel, ErrorDecl, ErrorDefinition, ErrorMemberDecl};
pub use exprs::{
    BinaryOp, CallArg, ComprehensionClause, DecimalLiteral, DictComp, DictEntry, EmbeddedAttr, EmbeddedDeclaration,
    EmbeddedElement, EmbeddedFragmentExpr, EmbeddedNode, EmbeddedOwnership, EmbeddedStyleRule, EmbeddedTypeShape,
    EmbeddedValue, Expr, FStringFormat, FStringPart, FloatLiteral, ForwardingSuite, GeneratorExpr, IfExpr, IntLiteral,
    ListComp, ListEntry, Literal, LoopExpr, MatchArm, MatchBody, PartialArg, PartialExpr, Pattern, PatternArg,
    RaceForArm, RaceForBody, RaceForExpr, ScopedSurfaceOwner, SliceExpr, SurfaceExpr, SurfaceExprPayload, UnaryOp,
};
pub use imports::{ConstDecl, ImportDecl, ImportItem, ImportKind, ImportPath, StaticDecl};
pub use incan_lang::lang::callables::ParamKind;
pub use stmts::{
    AssertKind, AssertStmt, AssignmentStmt, BindingKind, ChainedAssignmentStmt, CompoundAssignmentStmt, CompoundOp,
    Condition, FieldAssignmentStmt, ForStmt, IfStmt, IndexAssignmentStmt, LoopStmt, Statement, SurfaceStmt,
    SurfaceStmtPayload, TupleAssignStmt, TupleUnpackStmt, UnsafeStmt, VocabBlockStmt, VocabExpressionItemModifierStmt,
    VocabExpressionItemStmt, VocabKeywordBinding, VocabSignatureHead, WhileStmt,
};
pub use types::{SignatureParameter, Type, TypeConstraint, TypeConstraintKey};
pub use visitor::Visitor;
