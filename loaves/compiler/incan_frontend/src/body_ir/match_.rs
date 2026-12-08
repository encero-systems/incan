//! Lowering for `match` expressions and their patterns.

use std::collections::{BTreeMap, BTreeSet};

use super::control_flow::intersect_local_states;
use super::primitives::{is_optional_union, lower_checked_literal, result_type_parts, result_variant_kind};
use super::reads::{count_reads_in_match_arm, count_reads_in_stmts};
use super::refusals::{match_pattern_is_supported, tuple_element_types};
use super::{
    BodyBuilder, CanonicalSymbolId, CollectionTypeId, ConstructorId, DeriveId, HashMap, HashSet, HirSourceSpan,
    IncanType, SemanticSourceTargetKind, ast, bir, constructors, derives, hir_span, nominal_carriers, parameter_types,
};

mod match_lowering;
mod pattern_lowering;

/// How a pattern may access the parts of its checked scrutinee.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PatternAccess {
    /// Keep the ordinary Copy, clone, or owned-payload rules.
    Ordinary,
    /// Project through a local alias without taking ownership of its payload.
    SharedAlias,
    /// Reborrow the subject so changes through its pattern bindings reach the original place.
    InPlace,
}

/// Read the requested pattern and tuple binding facts from a settled source body. Multiple lowered occurrences of
/// one authored binding agree or leave it unresolved. The graph never infers ownership from local storage.
pub(crate) fn settled_pattern_accesses(
    body: &bir::Body,
    bindings: &BTreeSet<HirSourceSpan>,
) -> BTreeMap<HirSourceSpan, Option<bir::OwnershipFact>> {
    let mut facts = BTreeMap::new();
    super::shared_reads::walk(&body.block.stmts, &mut |statement| {
        let bir::StatementKind::Assign { place, rvalue } = &statement.kind else {
            return;
        };
        let mut record = |local: &bir::LocalDecl, fact| {
            if bindings.contains(&local.span) {
                facts
                    .entry(local.span)
                    .and_modify(|previous| {
                        if *previous != Some(fact) {
                            *previous = None;
                        }
                    })
                    .or_insert(Some(fact));
            }
        };
        match rvalue {
            bir::Rvalue::Match { arms, .. } => {
                for arm in arms {
                    visit_pattern_bindings(&arm.pattern, &mut |binding| {
                        if let Some(local) = body.locals.get(binding.local.index()) {
                            record(local, binding.fact);
                        }
                    });
                }
            }
            bir::Rvalue::Use(bir::Operand::Place(value))
                if place.projection.is_empty() && !value.place.projection.is_empty() =>
            {
                if let Some(local) = place.local_id().and_then(|id| body.locals.get(id.index()))
                    && statement.span.start <= local.span.start
                    && local.span.end <= statement.span.end
                {
                    record(local, value.fact);
                }
            }
            _ => {}
        }
    });
    facts
}

/// Visit the Body IR leaves that carry the settled access of a pattern name.
fn visit_pattern_bindings(pattern: &bir::Pattern, visit: &mut impl FnMut(&bir::PatternBinding)) {
    match pattern {
        bir::Pattern::Var(binding) => visit(binding),
        bir::Pattern::Tuple(items)
        | bir::Pattern::Or(items)
        | bir::Pattern::Result { fields: items, .. }
        | bir::Pattern::Enum { fields: items, .. }
        | bir::Pattern::UnionMember { fields: items, .. } => {
            for item in items {
                visit_pattern_bindings(item, visit);
            }
        }
        bir::Pattern::Struct { fields, .. } | bir::Pattern::Nominal { fields, .. } => {
            for (_, field) in fields {
                visit_pattern_bindings(field, visit);
            }
        }
        bir::Pattern::Wildcard | bir::Pattern::Literal(_) | bir::Pattern::FieldlessEnumVariant(_) => {}
    }
}

/// Where the names a pattern binds can still be read once that pattern has matched.
///
/// [`BodyBuilder::lower_match_pattern`] seeds each fresh binding's last-use countdown from this, and its two
/// callers disagree about what "afterwards" means. A `match` arm's bindings are visible only inside that arm, so
/// its guard and body are the whole live range. An `assert value is P` binding instead stays live for the rest of
/// the enclosing block, so its live range is the statement suffix following the assertion. Passing the counting
/// context in rather than hard-coding one keeps a single pattern lowerer serving both.
pub(super) enum PatternReadScope<'ast> {
    /// A `match` arm: its guard plus its body.
    MatchArm(&'ast ast::MatchArm),
    /// The statement suffix following an `assert value is P` in its enclosing block.
    FollowingStatements(&'ast [ast::Spanned<ast::Statement>]),
}

impl PatternReadScope<'_> {
    /// Count reads of `name` reachable from this scope, using the same source-order over-approximation
    /// [`count_reads_in_stmts`] documents.
    fn count_reads(&self, name: &str) -> usize {
        match self {
            Self::MatchArm(arm) => count_reads_in_match_arm(name, arm),
            Self::FollowingStatements(stmts) => count_reads_in_stmts(name, stmts),
        }
    }
}

/// The same constructor pattern with its one payload binding replaced by `_`, for an arm whose name is bound elsewhere.
fn without_payload_binding(pattern: &ast::Spanned<ast::Pattern>) -> ast::Spanned<ast::Pattern> {
    let mut pattern = pattern.clone();
    if let ast::Pattern::Constructor(_, arguments) = &mut pattern.node
        && let [ast::PatternArg::Positional(payload)] = arguments.as_mut_slice()
    {
        payload.node = ast::Pattern::Wildcard;
    }
    pattern
}

/// Whether storage of type `ty` can hold a reference at any depth; a type still open counts, since it may become one.
fn storage_names_reference(ty: &IncanType) -> bool {
    match ty {
        IncanType::Ref(_)
        | IncanType::RefMut(_)
        | IncanType::Function { .. }
        | IncanType::TypeVar(_)
        | IncanType::SelfType
        | IncanType::Infer
        | IncanType::Unknown
        | IncanType::Unsupported(_) => true,
        IncanType::Generic { args, .. } | IncanType::Tuple(args) => args.iter().any(storage_names_reference),
        IncanType::NativeArray { element, .. } => storage_names_reference(element),
        _ => false,
    }
}

/// Name a model pattern's field by its declared canonical name rather than the spelling the pattern wrote.
///
/// An RFC 021 alias (`Plan(type="premium")` for a field declared `type_`) resolves through the checker to the declared
/// field's identity, so that identity selects the canonical name a consumer finds in the declaration's layout. A field
/// whose identity the checker did not record keeps its written spelling, which a consumer then refuses as unproven.
fn canonical_pattern_field(
    declaration: &bir::NominalDeclaration,
    identity: Option<&CanonicalSymbolId>,
    written: &str,
) -> String {
    identity
        .and_then(|identity| {
            declaration
                .field_identities
                .iter()
                .position(|candidate| candidate == identity)
        })
        .and_then(|slot| declaration.fields.get(slot))
        .map_or_else(|| written.to_string(), Clone::clone)
}
