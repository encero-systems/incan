//! Replay the payload accesses of checked matches without treating payload reads as local replacements.

use super::{SourceAccesses, flow};
use crate::ast::{Expr, MatchArm, MatchBody, Pattern, PatternArg, Spanned};
use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind};

/// The stored scrutinee or one of its checked payload slots.
#[derive(Clone)]
struct MatchPlace {
    place: flow::Place,
    through: Option<flow::LoanId>,
}

impl MatchPlace {
    /// Keep the source loan while narrowing its storage path to a component selected by a pattern.
    fn projected(&self, projection: flow::Projection) -> Self {
        let mut child = self.clone();
        child.place.projection.push(projection);
        child
    }
}

impl SourceAccesses<'_, '_> {
    /// A carrier in stored aggregate storage is observed, then each matching payload is read from its selected slot.
    /// Any transfer of a guarded payload is checked after the guard, on the success path.
    pub(super) fn match_statement(
        &mut self,
        scrutinee: &Spanned<Expr>,
        arms: &[Spanned<MatchArm>],
    ) -> Result<bool, &'static str> {
        self.match_access(scrutinee, arms, false)
    }

    /// A match used as an owned result consumes its selected arm's value under the same stored-value contract
    /// as the producer. Pattern selection, guards and source loans retain the statement match's exact order.
    pub(super) fn match_value(
        &mut self,
        scrutinee: &Spanned<Expr>,
        arms: &[Spanned<MatchArm>],
    ) -> Result<(), &'static str> {
        self.match_access(scrutinee, arms, true).map(|_| ())
    }

    /// Replay one match's source accesses, distinguishing an owning result from a discarded statement value.
    fn match_access(
        &mut self,
        scrutinee: &Spanned<Expr>,
        arms: &[Spanned<MatchArm>],
        consume_results: bool,
    ) -> Result<bool, &'static str> {
        let carrier = self.proof.carrier_loan(scrutinee).is_some();
        let source = if carrier || self.proof.graph.dependent_locals.is_empty() {
            None
        } else {
            self.place(scrutinee)?
                .filter(|(place, _)| !self.proof.graph.stored_dependencies(place).is_empty())
                .map(|(place, through)| MatchPlace { place, through })
        };
        let consumes = source.is_none() && !carrier && !fresh_match_scrutinee(scrutinee);
        self.expression(scrutinee, consumes)?;
        let mut reaches = false;
        for arm in arms {
            let mut guarded_reads = Vec::new();
            let guarded = arm.node.guard.is_some();
            self.match_pattern(&arm.node.pattern, source.as_ref(), guarded, &mut guarded_reads)?;
            if let Some(guard) = &arm.node.guard {
                self.expression(guard, false)?;
                let graph = self.proof.graph;
                for (span, source) in guarded_reads {
                    self.access_at(span, &source.place, source.through, flow::Access::Read, |index| {
                        graph.pattern_reads.get(&index) == Some(&span)
                    })?;
                }
            }
            reaches |= match &arm.node.body {
                MatchBody::Expr(value) => {
                    self.expression(value, consume_results)?;
                    true
                }
                MatchBody::Block(body) => self.block(body)?,
            };
        }
        Ok(reaches)
    }

    /// Follow the pattern's checked member path. A name can initialize its local and read a separate scrutinee slot
    /// at the same token, so the two roles must name their different owners.
    fn match_pattern(
        &mut self,
        pattern: &Spanned<Pattern>,
        source: Option<&MatchPlace>,
        guarded: bool,
        guarded_reads: &mut Vec<(HirSourceSpan, MatchPlace)>,
    ) -> Result<(), &'static str> {
        match &pattern.node {
            Pattern::Binding(name) | Pattern::MutBinding(name) => {
                self.match_binding(pattern.span, name, source, guarded, guarded_reads)
            }
            Pattern::Group(inner) => self.match_pattern(inner, source, guarded, guarded_reads),
            Pattern::Tuple(elements) => {
                for (index, element) in elements.iter().enumerate() {
                    let child = source.map(|source| source.projected(flow::Projection::TupleSlot(index)));
                    self.match_pattern(element, child.as_ref(), guarded, guarded_reads)?;
                }
                Ok(())
            }
            Pattern::Constructor(constructor, arguments) => {
                for (index, argument) in arguments.iter().enumerate() {
                    let (element, child) = match argument {
                        PatternArg::Positional(element) => {
                            let child = source.map(|source| source.projected(flow::Projection::TupleSlot(index)));
                            (element, child)
                        }
                        PatternArg::Named(name, element) => {
                            let child = source
                                .map(|source| -> Result<_, &'static str> {
                                    let field = self
                                        .proof
                                        .facts
                                        .pattern_field_projection(constructor.span, name)
                                        .ok_or("pattern field lacks checked stored identity")?;
                                    Ok(source.projected(field))
                                })
                                .transpose()?;
                            (element, child)
                        }
                    };
                    self.match_pattern(element, child.as_ref(), guarded, guarded_reads)?;
                }
                Ok(())
            }
            Pattern::Or(elements) => {
                for element in elements {
                    self.match_pattern(element, source, guarded, guarded_reads)?;
                }
                Ok(())
            }
            Pattern::Literal(_) | Pattern::Wildcard => Ok(()),
        }
    }

    /// Require any replacement to target this arm's own binding, and any payload observation to name its source.
    fn match_binding(
        &mut self,
        span: HirSourceSpan,
        name: &str,
        source: Option<&MatchPlace>,
        guarded: bool,
        guarded_reads: &mut Vec<(HirSourceSpan, MatchPlace)>,
    ) -> Result<(), &'static str> {
        let graph = self.proof.graph;
        let identity = self
            .proof
            .facts
            .resolved_write_identity(span, name)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Local);
        if source.is_none() && !self.by_span.contains_key(&span) {
            return Ok(());
        }
        let identity = identity.ok_or("match initializer has no canonical local")?;
        let local = flow::Place {
            root: flow::Root::Binding(identity.clone()),
            projection: Vec::new(),
        };
        if self.by_span.get(&span).into_iter().flatten().any(|&index| {
            matches!(&graph.nodes[index].event,
                flow::Event::Access { place, access: flow::Access::Replace, through: None } if place == &local)
        }) {
            self.known.insert(local.root.clone());
            self.access(span, &local, None, flow::Access::Replace)?;
        }
        if let Some(source) = source {
            let span = identity.declaration_span;
            self.access_at(span, &source.place, source.through, flow::Access::Read, |index| {
                !guarded || !graph.pattern_reads.contains_key(&index)
            })?;
            if guarded
                && self
                    .by_span
                    .get(&span)
                    .into_iter()
                    .flatten()
                    .any(|index| graph.pattern_reads.get(index) == Some(&span))
            {
                guarded_reads.push((span, source.clone()));
            }
        }
        Ok(())
    }
}

/// Calls, methods and literals produce fresh match inputs. Only a stored place consumes its checked value route.
fn fresh_match_scrutinee(scrutinee: &Spanned<Expr>) -> bool {
    match &scrutinee.node {
        Expr::Call(..) | Expr::MethodCall(..) | Expr::Literal(_) => true,
        Expr::Paren(inner) => fresh_match_scrutinee(inner),
        _ => false,
    }
}
