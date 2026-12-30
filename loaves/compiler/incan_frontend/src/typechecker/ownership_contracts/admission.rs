//! Source-profile eligibility is separate from a successfully constructed ownership graph. A complete graph may
//! describe a source shape whose native storage or cleanup is still deliberately unavailable.

use super::CallableSource;
use crate::ast::{Condition, Expr, FunctionDecl, MatchBody, MethodDecl, Param, ParamKind, Spanned, Statement};
use crate::ast_walk::any_expr_in_body;
use crate::typechecker::{CheckedInputBody, TypeCheckInfo};
use incan_lang::lang::decorators::{self, DecoratorId};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind};

/// Source functions with statically bound parameters are executable under explicit ownership. Generic binders and
/// ordinary defaults retain the same frame and declaration-owned contract; decorators remain outside this boundary
/// because they can replace the visible signature.
pub(in crate::typechecker) fn direct_function_boundary(function: &FunctionDecl) -> bool {
    function.decorators.is_empty() && statically_bound_parameters(&function.params)
}

/// Concrete methods share the function frame boundary; generic binders and defaults preserve it, while the receiver
/// remains a borrowed slot of its own checked with the method's receiver mode.
pub(in crate::typechecker) fn direct_method_boundary(method: &MethodDecl) -> bool {
    method.body.is_some() && method_input_header(method)
}

/// Abstract trait slots declare the same input obligations as concrete methods. Builtin static and class
/// decorators select the receiver shape without replacing the fixed parameter frame.
pub(in crate::typechecker) fn method_input_header(method: &MethodDecl) -> bool {
    method.decorators.iter().all(|decorator| {
        matches!(
            decorators::from_segments(&decorator.node.path.segments),
            Some(DecoratorId::StaticMethod | DecoratorId::ClassMethod)
        )
    }) && statically_bound_parameters(&method.params)
}

/// Every parameter has one statically known slot; omission through a default does not change that slot identity.
fn statically_bound_parameters(parameters: &[Spanned<Param>]) -> bool {
    parameters
        .iter()
        .all(|parameter| parameter.node.kind == ParamKind::Normal)
}

/// The frame boundary of either callable form.
fn callable_boundary(callable: CallableSource<'_>) -> bool {
    match callable {
        CallableSource::Function(function) => direct_function_boundary(function),
        CallableSource::Method(method) => direct_method_boundary(method),
        CallableSource::Property(property, _) => property.body.is_some(),
    }
}

/// Recursive source shape only: full CFG/event coverage remains the authority for every retained operation.
fn input_statements_supported(body: &[Spanned<Statement>], conditionals: bool) -> bool {
    body.iter().all(|statement| match &statement.node {
        // A match's arms are paths of the conditional profile, like an `if`'s branches.
        Statement::Expr(Spanned {
            node: Expr::Match(_, arms),
            ..
        }) => {
            conditionals
                && arms.iter().all(|arm| match &arm.node.body {
                    MatchBody::Expr(_) => true,
                    MatchBody::Block(body) => input_statements_supported(body, true),
                })
        }
        Statement::Pass
        | Statement::Assignment(_)
        | Statement::FieldAssignment(_)
        | Statement::IndexAssignment(_)
        | Statement::CompoundAssignment(_)
        | Statement::Expr(_)
        | Statement::Return(_)
        | Statement::ChainedAssignment(_)
        | Statement::TupleUnpack(_)
        | Statement::Assert(_) => true,
        Statement::If(branch) if conditionals => {
            matches!(branch.condition, Condition::Expr(_))
                && input_statements_supported(&branch.then_body, true)
                && branch.elif_branches.iter().all(|(condition, body)| {
                    matches!(condition, Condition::Expr(_)) && input_statements_supported(body, true)
                })
                && branch
                    .else_body
                    .as_ref()
                    .is_none_or(|body| input_statements_supported(body, true))
        }
        // Loops share the conditional profile: each exit and back edge is a path of the same flow graph.
        Statement::While(loop_) if conditionals => {
            matches!(loop_.condition, Condition::Expr(_)) && input_statements_supported(&loop_.body, true)
        }
        Statement::Loop(loop_) if conditionals => input_statements_supported(&loop_.body, true),
        Statement::For(loop_) if conditionals => input_statements_supported(&loop_.body, true),
        Statement::Break(None) | Statement::Continue if conditionals => true,
        _ => false,
    })
}

/// Whether a body has control flow of its own, which only the conditional profile can execute: branches, loops,
/// match arms and `?` propagation.
fn has_control_flow(body: &[Spanned<Statement>]) -> bool {
    body.iter().any(|statement| {
        matches!(
            statement.node,
            Statement::If(_) | Statement::While(_) | Statement::Loop(_) | Statement::For(_)
        )
    }) || any_expr_in_body(body, |expression| matches!(expression, Expr::Try(_) | Expr::Match(..)))
}

impl TypeCheckInfo {
    /// Authenticate complete source flow and the currently implemented storage profile together. An unavailable
    /// body cannot borrow permission from its callee's signature or a previous declaration's successful check.
    pub(crate) fn direct_input_admission<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        function: &FunctionDecl,
    ) -> Result<Option<CheckedInputBody<'a>>, &'static str> {
        self.input_projection(owner, CallableSource::Function(function), false)
    }

    /// Admit a concrete method body under the same straight-line profile; its receiver is checked as a borrowed
    /// slot with the method's receiver mode.
    pub(crate) fn method_input_admission<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        method: &MethodDecl,
    ) -> Result<Option<CheckedInputBody<'a>>, &'static str> {
        self.input_projection(owner, CallableSource::Method(method), false)
    }

    /// The executable profile of a function body: profile 1 for a straight-line body, else profile 2 when its
    /// statement-ifs project completely. The checker's execution gate and Body IR select the same profile.
    pub(crate) fn executable_function_input<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        function: &FunctionDecl,
    ) -> Result<Option<(u32, CheckedInputBody<'a>)>, &'static str> {
        self.executable_input(owner, CallableSource::Function(function))
    }

    /// The executable profile of a concrete method body, selected as for functions.
    pub(crate) fn executable_method_input<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        method: &MethodDecl,
    ) -> Result<Option<(u32, CheckedInputBody<'a>)>, &'static str> {
        self.executable_input(owner, CallableSource::Method(method))
    }

    /// A property's immutable receiver and zero parameters select the method execution boundary.
    pub(crate) fn executable_property_input<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        property: &crate::ast::PropertyDecl,
    ) -> Result<Option<(u32, CheckedInputBody<'a>)>, &'static str> {
        let receiver = crate::ast::Spanned::new("self".to_string(), owner.declaration_span);
        self.executable_input(owner, CallableSource::Property(property, &receiver))
    }

    /// A body whose straight-line projection is refused executes under profile 2 only if it has control flow of its
    /// own (statement-ifs or loops) and its conditional projection is complete. A body without control flow reports
    /// the straight-line refusal; one with control flow reports why its conditional projection is refused.
    pub(in crate::typechecker) fn executable_input<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        callable: CallableSource<'_>,
    ) -> Result<Option<(u32, CheckedInputBody<'a>)>, &'static str> {
        let reason = match self.input_projection(owner, callable, false) {
            Ok(proof) => return Ok(proof.map(|proof| (1, proof))),
            Err(reason) => reason,
        };
        if !has_control_flow(callable.body()) {
            return Err(reason);
        }
        match self.input_projection(owner, callable, true) {
            Ok(Some(proof)) => Ok(Some((2, proof))),
            Ok(None) => Err(reason),
            Err(conditional) => Err(conditional),
        }
    }

    /// Retain a fully authenticated conditional source projection, the version-2 profile of a body with
    /// statement-ifs. `executable_function_input` selects it when the straight-line profile is refused.
    pub(crate) fn conditional_input_projection<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        function: &FunctionDecl,
    ) -> Result<Option<CheckedInputBody<'a>>, &'static str> {
        self.input_projection(owner, CallableSource::Function(function), true)
    }

    /// Both representations require the same source/storage authority; only statement-if structure differs.
    /// Method calls are admitted only as checked invocations: a complete source graph carries one for each.
    fn input_projection<'a>(
        &'a self,
        owner: &CanonicalSymbolId,
        callable: CallableSource<'_>,
        conditionals: bool,
    ) -> Result<Option<CheckedInputBody<'a>>, &'static str> {
        if self.ordinary_place_body(owner) {
            return Ok(None);
        }
        let Some(proof) = self.checked_input_body(owner)? else {
            return Ok(None);
        };
        if !callable_boundary(callable) {
            return Err("explicit inputs require a synchronous fixed source-callable boundary");
        }
        proof.validate_local_storage()?;
        if !input_statements_supported(callable.body(), conditionals)
            || any_expr_in_body(callable.body(), |expression| {
                !conditionals && matches!(expression, Expr::Try(_) | Expr::Match(..))
            })
        {
            return Err("explicit inputs require direct straight-line source access in this implementation stage");
        }
        proof.validate_direct_call_storage()?;
        proof.validate_operation_coverage(callable)?;
        Ok(Some(proof))
    }
}

impl CheckedInputBody<'_> {
    /// Local aliases preserve existing storage. Owned locals use their exact initializer relationship: a whole
    /// non-Copy owner may transfer, and so may a field of a local the frame owns, whose other fields keep their
    /// scope-exit drop (DD-0018). Any other projected transfer is refused.
    fn validate_local_storage(&self) -> Result<(), &'static str> {
        for (local, mode) in self.facts.protocols.explicit_local_modes.of(self.canonical_owner()) {
            if mode.mode == incan_lang::lang::types::ownership::OwnershipMode::Owned {
                let initializer = self
                    .graph
                    .owned_locals
                    .get(local)
                    .ok_or("owned local has no checked initializer")?;
                let retained = self.owned_local(local, initializer.initializer)?;
                let copy = self
                    .facts
                    .checked_input_copy_value(self.canonical_owner(), retained.value_type)?;
                if !copy
                    && initializer
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.projection.is_empty() && !owned_local_field(source))
                {
                    return Err("explicit projected transfer requires checked drop obligations");
                }
                continue;
            }
            if !matches!(
                mode.mode,
                incan_lang::lang::types::ownership::OwnershipMode::Borrowed
                    | incan_lang::lang::types::ownership::OwnershipMode::BorrowedMut
            ) {
                return Err("explicit returned local needs its own storage projection");
            }
            let loan = self
                .graph
                .local_loans
                .get(local)
                .and_then(|id| self.graph.loans.get(id.0))
                .ok_or("explicit local alias has no checked source loan")?;
            self.local_loan(local, loan.span)?;
        }
        Ok(())
    }

    /// Require the exact carriers consumed by the first direct-call materializer. A richer source graph is useful
    /// for diagnostics but does not authorize an indexed adaptation or implicit non-Copy repair. A method receiver
    /// is borrowed from existing owner storage; a temporary receiver needs its own bounded owner.
    fn validate_direct_call_storage(&self) -> Result<(), &'static str> {
        for (span, invocation) in &self.graph.invocations {
            if let Some(receiver) = invocation.receiver {
                let loan = self
                    .graph
                    .loans
                    .get(receiver.0)
                    .ok_or("explicit method receiver has no checked loan")?;
                let valid = match &loan.source.root {
                    super::flow::Root::Binding(_) => true,
                    super::flow::Root::DeferredEnvironment { .. } => false,
                    super::flow::Root::Temporary {
                        owner,
                        expression,
                        invocation,
                    } => {
                        owner == self.canonical_owner()
                            && *expression == loan.span
                            && invocation == span
                            && loan.source.projection.is_empty()
                    }
                };
                if !valid {
                    return Err("explicit method receiver has no bounded owner storage");
                }
            }
            let call = self
                .facts
                .protocols
                .explicit_input_calls
                .get(span)
                .ok_or("missing explicit call facts")?;
            for argument in &invocation.arguments {
                let parameter = call
                    .parameters
                    .get(argument.slot)
                    .ok_or("missing explicit call parameter")?;
                let value_type = self
                    .facts
                    .checked_function_input(&parameter.ty)
                    .map_or(&parameter.ty, |(_, value)| value);
                let copy = if matches!(argument.access, IncanInputAccess::Owned | IncanInputAccess::Inferred) {
                    self.facts
                        .checked_input_copy_value(self.canonical_owner(), value_type)?
                } else {
                    false
                };
                if argument.access == IncanInputAccess::Inferred
                    && !copy
                    && argument.source.as_ref().is_some_and(|source| {
                        matches!(
                            &source.root,
                            super::flow::Root::Binding(identity)
                                if identity.kind == SemanticSourceTargetKind::Parameter
                        ) && (source.projection.is_empty()
                            || source
                                .projection
                                .iter()
                                .any(|projection| !matches!(projection, super::flow::Projection::Field(_))))
                    })
                    && !argument.closed_enum_parameter_observer
                    && !super::projection::closure_argument(self.graph, argument)
                    // A classified stored read supplies a copy of one element; the parameter is not passed on.
                    && !self
                        .graph
                        .value_uses
                        .get(&argument.span)
                        .is_some_and(|value_use| value_use.kind == super::flow::ValueUseKind::Read)
                {
                    return Err("ordinary non-Copy input requires its inferred access proof");
                }
                if argument.access == IncanInputAccess::Owned
                    && !copy
                    && argument
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.projection.is_empty() && !owned_local_field(source))
                {
                    return Err("explicit projected transfer requires checked drop obligations");
                }
            }
        }
        Ok(())
    }
}

/// Whether a transfer reads stored fields of a local the frame owns, not of a parameter, a receiver or a temporary.
///
/// The source graph records the transfer as a move of that field place, so a later read of the field or of the
/// whole local meets the move, a loop-pattern local is replaced before each pass, and the local's remaining fields
/// keep its scope-exit drop, which rustc elaborates (DD-0018).
fn owned_local_field(source: &super::flow::Place) -> bool {
    matches!(&source.root, super::flow::Root::Binding(identity) if identity.kind == SemanticSourceTargetKind::Local)
        && source
            .projection
            .iter()
            .all(|projection| matches!(projection, super::flow::Projection::Field(_)))
}
