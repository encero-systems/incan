//! Borrowed diagnostic relationships for compiler-owned error occurrences.
//!
//! Incan can lend a concrete payload but cannot currently return a heterogeneous borrowed Error trait view
//! (#4609). Generated adapters implement this narrow runtime interface alongside their concrete Incan cases.

use std::any::Any;
use std::fmt::Write as _;

/// The direct diagnostic relationships a compiler-generated error adapter can actually observe.
pub trait DiagnosticError {
    /// Render this occurrence's own message, using the defining case's checked message behavior.
    fn diagnostic_message(&self) -> String;

    /// Lend the active original error when this occurrence is carried through a closed union.
    fn active_diagnostic_case(&self) -> Option<DiagnosticNode<'_>> {
        None
    }

    /// Count declared upstream slots, including absent optional values.
    fn diagnostic_upstream_slots(&self) -> usize {
        0
    }

    /// Lend the upstream error at a declaration-order position.
    fn diagnostic_upstream(&self, index: usize) -> Option<DiagnosticNode<'_>> {
        let _ = index;
        None
    }

    /// Lend the registered failure at a source-order position within this occurrence.
    fn diagnostic_member(&self, index: usize) -> Option<DiagnosticNode<'_>> {
        let _ = index;
        None
    }
}

/// Borrow one member through the original case held by the operation's typed storage.
pub fn registered_diagnostic_member<E: DiagnosticError + 'static>(
    members: &[E],
    index: usize,
) -> Option<DiagnosticNode<'_>> {
    let member = members.get(index)?;
    let mut node = DiagnosticNode::from_error(member);
    node.retained = Some(member);
    Some(node)
}

/// Borrowed inspection of one error occurrence and its two ordered relationship views.
#[derive(Clone, Copy)]
pub struct DiagnosticNode<'error> {
    error: &'error dyn DiagnosticError,
    retained: Option<&'error dyn Any>,
}

impl<'error> DiagnosticNode<'error> {
    /// Lend the original error through its common diagnostic interface.
    pub fn from_error<E: DiagnosticError>(error: &'error E) -> Self {
        error.active_diagnostic_case().unwrap_or(Self { error, retained: None })
    }

    /// Lend the registered failure as its exact checked type. Diagnostic-only nodes have no typed payload.
    pub fn retained<E: 'static>(&self) -> Option<&'error E> {
        self.retained?.downcast_ref()
    }

    /// Read the defining case's message without capturing or copying the error.
    pub fn message(&self) -> String {
        self.error.diagnostic_message()
    }

    /// Borrow the direct upstream errors. A sibling aggregate member never enters this iterator.
    pub fn upstream(&self) -> CauseView<'error> {
        CauseView {
            error: self.error,
            next: 0,
        }
    }

    /// Borrow the operation's registered error members in source order.
    pub fn members(&self) -> AggregateView<'error> {
        AggregateView {
            error: self.error,
            next: 0,
        }
    }
}

/// A cursor lending only the owning error's direct upstream relationships.
pub struct CauseView<'error> {
    error: &'error dyn DiagnosticError,
    next: usize,
}

impl<'error> Iterator for CauseView<'error> {
    type Item = DiagnosticNode<'error>;

    /// Skip absent optional slots while preserving declaration order.
    fn next(&mut self) -> Option<Self::Item> {
        while self.next < self.error.diagnostic_upstream_slots() {
            let index = self.next;
            self.next += 1;
            if let Some(node) = self.error.diagnostic_upstream(index) {
                return Some(node);
            }
        }
        None
    }
}

/// A cursor lending the owning error's registered failures in operation order.
pub struct AggregateView<'error> {
    error: &'error dyn DiagnosticError,
    next: usize,
}

impl<'error> Iterator for AggregateView<'error> {
    type Item = DiagnosticNode<'error>;

    /// Lend the next retained member and leave the cursor in place once exhausted.
    fn next(&mut self) -> Option<Self::Item> {
        let node = self.error.diagnostic_member(self.next)?;
        self.next += 1;
        Some(node)
    }
}

/// A common report that borrows the error and all of the relationships it exposes.
pub struct DiagnosticReport<'error> {
    root: DiagnosticNode<'error>,
}

impl<'error> DiagnosticReport<'error> {
    /// Lend the same root used by the human formatter.
    pub fn root(&self) -> DiagnosticNode<'error> {
        self.root
    }

    /// Render the retained diagnostic graph, visiting each exposed member in its order.
    pub fn render(&self) -> String {
        let mut output = String::new();
        render_node(self.root, &mut output, 0);
        output
    }
}

/// Create a report for the exact owning error without collecting or cloning any relationships.
pub fn diagnostics<E: DiagnosticError>(error: &E) -> DiagnosticReport<'_> {
    DiagnosticReport {
        root: DiagnosticNode::from_error(error),
    }
}

/// Lend direct causes through the same diagnostic root as structured inspection.
pub fn caused_by<E: DiagnosticError>(error: &E) -> CauseView<'_> {
    diagnostics(error).root().upstream()
}

/// Format the same diagnostic graph lent by structured inspection.
pub fn format_error<E: DiagnosticError>(error: &E) -> String {
    diagnostics(error).render()
}

/// Read the concrete message of the checked original case selected by a closed family.
pub fn diagnostic_case_message<E: DiagnosticError>(error: &E) -> String {
    diagnostics(error).root().message()
}

/// Lend an optional cause while retaining its position in the containing error.
pub fn optional_node<E: DiagnosticError>(error: &Option<E>) -> Option<DiagnosticNode<'_>> {
    error.as_ref().map(DiagnosticNode::from_error)
}

impl DiagnosticError for crate::validation::ValidationError {
    /// Render the original validated construction error without moving or copying its payload.
    fn diagnostic_message(&self) -> String {
        self.to_string()
    }
}

/// Render borrowed list members as independent failure graphs, leaving the list intact.
pub fn format_error_list<E: DiagnosticError>(errors: &Vec<E>) -> String {
    format_errors(errors.iter().map(DiagnosticNode::from_error))
}

/// Start a tuple's formatted report with the checked number of independent failures.
pub fn format_group_header(count: usize) -> String {
    format!("{count} failures:")
}

/// Append a tuple member's graph without cloning the member or its relationships.
pub fn format_group_member<E: DiagnosticError>(output: &mut String, error: &E) {
    render_node(DiagnosticNode::from_error(error), output, 2);
}

/// Render each borrowed root as an independent failure, retaining its diagnostic relationships.
pub fn format_errors<'error>(errors: impl IntoIterator<Item = DiagnosticNode<'error>>) -> String {
    let mut body = String::new();
    let mut count = 0;
    for node in errors {
        render_node(node, &mut body, 2);
        count += 1;
    }
    if count == 0 {
        return "0 failures:".into();
    }
    format!("{count} failures:\n{body}")
}

/// Traverse the borrowed relationships the structured reader supplies, indenting each nested message by one level.
fn render_node(node: DiagnosticNode<'_>, output: &mut String, indentation: usize) {
    if !output.is_empty() {
        output.push('\n');
    }
    let _ = write!(output, "{:indentation$}{}", "", node.message());
    let nested_indent = indentation.saturating_add(2);
    for upstream in node.upstream() {
        render_node(upstream, output, nested_indent);
    }
    for member in node.members() {
        render_node(member, output, nested_indent);
    }
}

#[cfg(test)]
mod tests {
    use super::{DiagnosticError, DiagnosticNode, diagnostics, format_errors, registered_diagnostic_member};

    struct FieldFailure {
        path: String,
        expected: &'static str,
    }

    impl DiagnosticError for FieldFailure {
        /// Render the case's own field path and the expected value shape.
        fn diagnostic_message(&self) -> String {
            format!("{} requires {}", self.path, self.expected)
        }
    }

    struct InvalidDocument {
        upstream: FieldFailure,
        failures: Vec<FieldFailure>,
    }

    impl DiagnosticError for InvalidDocument {
        /// Render the operation failure before reporting either kind of relationship.
        fn diagnostic_message(&self) -> String {
            "Document is invalid.".into()
        }

        /// Expose the operation's actual upstream cause independently of the field failures.
        fn diagnostic_upstream(&self, index: usize) -> Option<DiagnosticNode<'_>> {
            (index == 1).then(|| DiagnosticNode::from_error(&self.upstream))
        }

        /// The absent first cause does not hide the present second cause.
        fn diagnostic_upstream_slots(&self) -> usize {
            2
        }

        /// Read the exact same typed field failures from the operation's registered buffer.
        fn diagnostic_member(&self, index: usize) -> Option<DiagnosticNode<'_>> {
            registered_diagnostic_member(&self.failures, index)
        }
    }

    /// Prove runtime-sized registration, borrowed access, source order and the matching formatted hierarchy.
    #[test]
    fn report_borrows_registered_members_in_source_order() -> Result<(), &'static str> {
        let fields = ["query", "limit"];
        let error = InvalidDocument {
            upstream: FieldFailure {
                path: "$".into(),
                expected: "an object",
            },
            failures: fields
                .into_iter()
                .map(|path| FieldFailure {
                    path: path.into(),
                    expected: "a value",
                })
                .collect(),
        };
        let report = diagnostics(&error);
        let root = report.root();
        let original = &error.failures[0];
        let observed = root.members().next().ok_or("missing first registered error")?;
        assert_eq!(original.path, "query");
        assert!(
            observed
                .retained::<FieldFailure>()
                .is_some_and(|member| std::ptr::eq(member, original))
        );
        assert!(observed.retained::<String>().is_none());
        assert!(std::ptr::addr_eq(observed.error, original as &dyn DiagnosticError));
        assert_eq!(
            root.upstream().map(|node| node.message()).collect::<Vec<_>>(),
            ["$ requires an object"]
        );
        assert_eq!(
            root.members().map(|node| node.message()).collect::<Vec<_>>(),
            ["query requires a value", "limit requires a value",]
        );
        assert_eq!(
            report.render(),
            "Document is invalid.\n  $ requires an object\n  query requires a value\n  limit requires a value"
        );
        assert_eq!(
            format_errors(root.members()),
            "2 failures:\n  query requires a value\n  limit requires a value"
        );
        Ok(())
    }
}
