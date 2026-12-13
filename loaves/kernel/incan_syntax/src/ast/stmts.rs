//! Statement AST types: assignments, control flow, assertions, and surface statements.

use incan_semantics_core::SurfaceFeatureKey;

use super::{BinaryOp, Decorator, Expr, Ident, Param, Pattern, Span, Spanned, Type};

// ============================================================================
// Statements
// ============================================================================

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum Statement {
    /// `x = value` or `let x = value` or `mut x = value`
    Assignment(AssignmentStmt),
    /// `obj.field = value` or `self.field = value`
    FieldAssignment(FieldAssignmentStmt),
    /// `obj[index] = value`
    IndexAssignment(IndexAssignmentStmt),
    /// `return expr`
    Return(Option<Spanned<Expr>>),
    /// `if expr: ... [else: ...]`
    If(IfStmt),
    /// `loop: ...`
    Loop(LoopStmt),
    /// `while expr: ...`
    While(WhileStmt),
    /// `for x in expr: ...`
    For(ForStmt),
    /// `unsafe: ...`
    Unsafe(UnsafeStmt),
    /// Expression statement
    Expr(Spanned<Expr>),
    /// DSL-owned expression-list item with declared trailing keyword metadata.
    VocabExpressionItem(VocabExpressionItemStmt),
    /// `assert expr`, `assert expr, msg`, `assert call() raises Error`, or `assert value is Pattern`.
    Assert(AssertStmt),
    /// `pass` or `...`
    Pass,
    /// `break` / `break expr` - exit the innermost loop, optionally producing a loop-expression value
    Break(Option<Spanned<Expr>>),
    /// `continue` - skip to next iteration
    Continue,
    /// Compound assignment: `x += value`, `x -= value`, etc.
    CompoundAssignment(CompoundAssignmentStmt),
    /// Tuple unpacking: `a, b = expr` or `let a, b = expr`
    TupleUnpack(TupleUnpackStmt),
    /// Tuple assignment to lvalues: `arr[i], arr[j] = arr[j], arr[i]`
    TupleAssign(TupleAssignStmt),
    /// Chained assignment: `x = y = z = value`
    ChainedAssignment(ChainedAssignmentStmt),
    /// Generic surface statement routed to semantics handlers.
    Surface(SurfaceStmt),
    /// Raw library vocab block preserved for post-parse desugaring.
    VocabBlock(VocabBlockStmt),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AssignmentStmt {
    pub binding: BindingKind,
    pub name: Ident,
    /// Exact source span of `name`.
    pub name_span: Span,
    pub ty: Option<Spanned<Type>>,
    pub value: Spanned<Expr>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FieldAssignmentStmt {
    /// Span of the assignment target (e.g. `self.field`).
    pub target_span: Span,
    pub object: Spanned<Expr>,
    pub field: Ident,
    /// Surface compound operator when the parser desugared `obj.field <op>= value`.
    pub compound_op: Option<CompoundOp>,
    pub value: Spanned<Expr>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IndexAssignmentStmt {
    pub object: Spanned<Expr>,
    pub index: Spanned<Expr>,
    /// Surface compound operator when the parser desugared `obj[index] <op>= value`.
    pub compound_op: Option<CompoundOp>,
    pub value: Spanned<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum BindingKind {
    /// Plain `x = value` - first assignment (becomes `let` in Rust)
    Inferred,
    /// `let x = value`
    Let,
    /// `mut x = value`
    Mutable,
    /// Reassignment to existing mutable variable (no `let` in Rust)
    Reassign,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CompoundAssignmentStmt {
    pub name: Ident,
    /// Exact source span of `name`.
    pub name_span: Span,
    pub op: CompoundOp,
    pub value: Spanned<Expr>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ChainedAssignmentStmt {
    pub binding: BindingKind,
    pub targets: Vec<Ident>,
    /// Exact source spans aligned one-to-one with `targets`.
    pub target_spans: Vec<Span>,
    pub value: Spanned<Expr>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TupleUnpackStmt {
    pub binding: BindingKind,
    pub names: Vec<Ident>,
    /// Exact source spans aligned one-to-one with `names`.
    pub name_spans: Vec<Span>,
    pub value: Spanned<Expr>,
}

/// Tuple assignment to lvalue expressions: `arr[i], arr[j] = arr[j], arr[i]` Used for swaps and multi-target
/// assignments where targets are not new bindings.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TupleAssignStmt {
    /// Left-hand side lvalue expressions (index, field, or identifier references)
    pub targets: Vec<Spanned<Expr>>,
    /// Right-hand side expression (typically a tuple)
    pub value: Spanned<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CompoundOp {
    Add,      // +=
    Sub,      // -=
    Mul,      // *=
    Div,      // /=
    FloorDiv, // //=
    Mod,      // %=
    MatMul,   // @=
    BitAnd,   // &=
    BitOr,    // |=
    BitXor,   // ^=
    Shl,      // <<=
    Shr,      // >>=
}

impl CompoundOp {
    /// Return this operator's source-level augmented-assignment spelling.
    #[must_use]
    pub const fn source_spelling(self) -> &'static str {
        match self {
            Self::Add => "+=",
            Self::Sub => "-=",
            Self::Mul => "*=",
            Self::Div => "/=",
            Self::FloorDiv => "//=",
            Self::Mod => "%=",
            Self::MatMul => "@=",
            Self::BitAnd => "&=",
            Self::BitOr => "|=",
            Self::BitXor => "^=",
            Self::Shl => "<<=",
            Self::Shr => ">>=",
        }
    }

    /// Return the ordinary binary operator used when this assignment is desugared.
    #[must_use]
    pub const fn binary_op(self) -> BinaryOp {
        match self {
            Self::Add => BinaryOp::Add,
            Self::Sub => BinaryOp::Sub,
            Self::Mul => BinaryOp::Mul,
            Self::Div => BinaryOp::Div,
            Self::FloorDiv => BinaryOp::FloorDiv,
            Self::Mod => BinaryOp::Mod,
            Self::MatMul => BinaryOp::MatMul,
            Self::BitAnd => BinaryOp::BitAnd,
            Self::BitOr => BinaryOp::BitOr,
            Self::BitXor => BinaryOp::BitXor,
            Self::Shl => BinaryOp::Shl,
            Self::Shr => BinaryOp::Shr,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum Condition {
    /// Ordinary boolean condition: `if expr:` / `while expr:`
    Expr(Spanned<Expr>),
    /// Pattern condition: `if let PATTERN = VALUE:` / `while let PATTERN = VALUE:`
    Let {
        pattern: Spanned<Pattern>,
        value: Spanned<Expr>,
    },
}

impl Condition {
    /// Return the source span that covers the full control-flow condition.
    ///
    /// For `if let` / `while let`, this spans from the pattern start through the scrutinee expression so downstream
    /// diagnostics and tooling can treat the let-pattern condition as one surface unit.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Expr(expr) => expr.span,
            Self::Let { pattern, value } => Span::new(pattern.span.start, value.span.end),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IfStmt {
    /// A `with` suite evaluates its context expression and unconditionally enters the suite.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub with_context: bool,
    pub condition: Condition,
    pub then_body: Vec<Spanned<Statement>>,
    pub elif_branches: Vec<(Condition, Vec<Spanned<Statement>>)>,
    pub else_body: Option<Vec<Spanned<Statement>>>,
}

impl IfStmt {
    /// Visit each tested branch in source order. The unconditional fallback is stored separately.
    pub fn branches(&self) -> impl Iterator<Item = (&Condition, &[Spanned<Statement>])> {
        std::iter::once((&self.condition, self.then_body.as_slice())).chain(
            self.elif_branches
                .iter()
                .map(|(condition, body)| (condition, body.as_slice())),
        )
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct WhileStmt {
    pub condition: Condition,
    pub body: Vec<Spanned<Statement>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LoopStmt {
    pub body: Vec<Spanned<Statement>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ForStmt {
    pub pattern: Spanned<Pattern>,
    pub iter: Spanned<Expr>,
    pub body: Vec<Spanned<Statement>>,
}

/// A scoped acknowledgment region for operations that require explicit authorization.
///
/// The block does not introduce a separate Incan scope; it records only the acknowledgment boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct UnsafeStmt {
    pub body: Vec<Spanned<Statement>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AssertStmt {
    /// Structured assertion form selected by the parser.
    pub kind: AssertKind,
    /// Optional failure message after the assertion payload.
    pub message: Option<Spanned<Expr>>,
}

/// Parser-owned shape of RFC 018 assertion syntax.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum AssertKind {
    /// Ordinary boolean assertion: `assert expr`.
    Condition(Spanned<Expr>),
    /// Pattern assertion: `assert value is Some(name)`.
    IsPattern {
        /// Value being matched by the assertion pattern.
        value: Spanned<Expr>,
        /// Limited Option/Result pattern accepted by RFC 018.
        pattern: Spanned<Pattern>,
    },
    /// Runtime-error assertion: `assert call() raises ErrorType`.
    Raises {
        /// Call expected to raise the requested runtime error type.
        call: Spanned<Expr>,
        /// Runtime error type named after `raises`.
        error_type: Spanned<Type>,
    },
}

/// Generic surface statement node emitted by parser handoff.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SurfaceStmt {
    #[serde(serialize_with = "super::serialize_debug")]
    pub key: SurfaceFeatureKey,
    pub payload: SurfaceStmtPayload,
}

/// Parser metadata describing how a raw vocab block keyword was resolved.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VocabKeywordBinding {
    /// Whether the rich imported DSL metadata declares this nested block as a clause owned by its parent declaration.
    ///
    /// Low-level keyword surface kinds only select parser entrypoints. The public vocab AST must preserve this richer
    /// ownership fact so desugaring does not confuse compatibility registrations with nested declarations.
    pub is_declaration_owned_clause: bool,
    pub dependency_key: String,
    pub activation_namespace: String,
    #[serde(serialize_with = "super::serialize_debug")]
    pub surface_kind: incan_vocab::KeywordSurfaceKind,
    pub compound_tokens: Vec<String>,
    #[serde(serialize_with = "super::serialize_debug")]
    pub placement: incan_vocab::KeywordPlacement,
    #[serde(serialize_with = "super::serialize_debug")]
    pub clause_body_kind: Option<incan_vocab::ClauseBodyKind>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VocabExpressionItemStmt {
    pub expr: Spanned<Expr>,
    pub alias: Option<Ident>,
    pub modifiers: Vec<VocabExpressionItemModifierStmt>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VocabExpressionItemModifierStmt {
    pub keyword: String,
    pub value: Spanned<Expr>,
    pub span: Span,
}

/// Raw vocab block statement captured before desugaring.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VocabBlockStmt {
    pub keyword: String,
    pub keyword_binding: VocabKeywordBinding,
    pub decorators: Vec<Spanned<Decorator>>,
    /// Function-like head facts when the activated declaration surface requests a signature head.
    pub signature_head: Option<VocabSignatureHead>,
    pub header_args: Vec<Spanned<Expr>>,
    pub body: Vec<Spanned<Statement>>,
    pub body_item_trailing_commas: Vec<bool>,
    /// Whether unattended analysis retained this block without running its untrusted provider.
    ///
    /// The typechecker treats such a block as an opaque placeholder. Ordinary compilation must never set this bit:
    /// a trusted or explicit request either expands the block or reports the provider failure that prevented it.
    #[serde(skip)]
    pub not_checked: bool,
}

/// Generic function-like vocabulary declaration head.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct VocabSignatureHead {
    pub name: Ident,
    pub parameters: Vec<Spanned<Param>>,
    pub return_type: Option<Spanned<Type>>,
}

/// Surface statement payload variants.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum SurfaceStmtPayload {
    /// Generic keyword statement args: `kw expr[, expr]`.
    KeywordArgs(Vec<Spanned<Expr>>),
}
