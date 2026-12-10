//! Authenticate the source of a physically stored local element reference.

use super::{SourceAccesses, flow};
use crate::ast::AssignmentStmt;
use crate::symbols::ResolvedType;
use incan_semantics_core::CanonicalSymbolId;

impl SourceAccesses<'_, '_> {
    /// Validate the dependency of a native reference local against the checked element path and evaluation.
    pub(super) fn local_element_reference(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
    ) -> Result<bool, &'static str> {
        let facts = self.proof.facts;
        if assignment.ty.is_none()
            || root.declaration_span != assignment.name_span
            || !matches!(
                facts.resolved_write_type(assignment.name_span, &assignment.name),
                Some(ResolvedType::Ref(_))
            )
            || !matches!(facts.local_element_borrow(&assignment.value), Some(Ok(())))
        {
            return Ok(false);
        }
        let Some(loans) = self.proof.graph.dependent_locals.get(root) else {
            return Err("local element reference has no retained dependency");
        };
        let [id] = loans.as_slice() else {
            return Err("local element reference needs one source loan");
        };
        let id = *id;
        let source = self.place(&assignment.value)?;
        let loan = self
            .proof
            .graph
            .loans
            .get(id.0)
            .ok_or("local element reference has no source loan")?;
        if loan.span != assignment.value.span
            || loan.kind != flow::LoanKind::Shared
            || source
                .as_ref()
                .is_none_or(|(place, parent)| place != &loan.source || *parent != loan.parent)
        {
            return Err("local element reference differs from its checked storage");
        }
        self.known.insert(flow::Root::Binding(root.clone()));
        self.place_evaluation(&assignment.value)?;
        Ok(true)
    }
}
