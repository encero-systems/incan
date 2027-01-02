// Canonical selector/shape grammar. Public rendering is explicit; internal consumers retain fragment plans.

use std::borrow::Cow;

use fragments::FragmentGraph;

/// Return the selector spelling N only when a caller explicitly requests text.
pub fn selector_spelling(node: &Node) -> Option<String> {
    selector_plan(node)?.render()
}

/// Return the structural spelling S only when a caller explicitly requests text.
pub fn shape_spelling(node: &Node) -> Option<String> {
    spelling_plan(node, false, None).ok()?.render()
}

/// Validate N and retain exact fragments for framing, comparison or hashing without expanded text.
pub fn selector_plan(node: &Node) -> Option<SpellingPlan<'_>> {
    spelling_plan(node, true, None).ok()
}

/// Validate S without constructing the structural text that admission will discard.
pub fn valid_shape(node: &Node) -> bool {
    spelling_plan(node, false, None).is_ok()
}

/// Build one validated root while keeping all request-only indexes private to the grammar traversal.
fn spelling_plan<'input>(
    node: &'input Node,
    nominal: bool,
    budget: Option<&mut super::columns::Budget>,
) -> Result<SpellingPlan<'input>, super::columns::Refused> {
    let mut builder = SpellingBuilder::new(budget);
    let root = builder.spell(node, nominal, &mut Vec::new())?;
    Ok(builder.graph.finish(root))
}

/// Build K as byte fragments so internal ordering does not retain its expanded argument spellings.
pub(super) fn closed_selector_plan<'input>(
    node: &'input Node,
    budget: Option<&mut super::columns::Budget>,
) -> Result<SpellingPlan<'input>, super::columns::Refused> {
    let mut builder = SpellingBuilder::new(budget);
    let root = builder.closed_key(node)?;
    Ok(builder.graph.finish(root))
}

include!("tasks.rs");

/// One grammar traversal owns its exact interning graph and optionally settles a caller's resource allowance.
struct SpellingBuilder<'input, 'budget> {
    graph: FragmentGraph<'input>,
    budget: Option<&'budget mut super::columns::Budget>,
}

impl<'input, 'budget> SpellingBuilder<'input, 'budget> {
    /// Retain the allowance for this traversal only; all fragment data borrows the independently owned input.
    fn new(budget: Option<&'budget mut super::columns::Budget>) -> Self {
        Self {
            graph: FragmentGraph::new(),
            budget,
        }
    }

    /// Frame K with the same graph as N/S, keeping every argument's exact bytes without retaining its text.
    fn closed_key(&mut self, node: &'input Node) -> Result<usize, &'static str> {
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.elements(1)?;
            budget.enter()?;
        }
        let result = self.closed_key_inner(node);
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.leave();
        }
        result
    }

    /// Validate the outer nominal and close each argument once before retaining its shortest length frame.
    fn closed_key_inner(&mut self, node: &'input Node) -> Result<usize, &'static str> {
        let Node::Nominal(_, identity, arguments) = node else {
            return Err("invalid_cell");
        };
        if identity.len() != 6 {
            return Err("invalid_cell");
        }
        let capacity = arguments
            .len()
            .checked_mul(2)
            .and_then(|count| count.checked_add(2))
            .ok_or("limit_exceeded")?;
        self.allocate(capacity, std::mem::size_of::<usize>())?;
        let mut children = Vec::with_capacity(capacity);
        children.push(self.atom(Cow::Borrowed(identity))?);
        children.push(self.count(arguments.len())?);
        for argument in arguments {
            let root = self.spell(argument, true, &mut Vec::new())?;
            children.push(self.count(self.graph.len(root))?);
            children.push(root);
        }
        self.group(children)
    }

    /// Produce a shortest-U token for a known length or argument count.
    fn count(&mut self, count: usize) -> Result<usize, &'static str> {
        let mut bytes = Vec::new();
        unsigned(&mut bytes, wide_count(count));
        self.atom(Cow::Owned(bytes))
    }

    /// Settle literal metadata before interning; borrowed input tokens never acquire an owned copy.
    fn atom(&mut self, value: Cow<'input, [u8]>) -> Result<usize, &'static str> {
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.bytes(value.len())?;
            // Bound the shared payload, Arc header, graph slot and interning-map entry before allocation.
            budget.bytes(128usize)?;
            budget.elements(1)?;
        }
        Ok(self.graph.literal(value))
    }

    /// Settle retained child indices and compare exact identities before sharing immutable concatenations.
    fn group(&mut self, children: Vec<usize>) -> Result<usize, &'static str> {
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.bytes(
                children
                    .len()
                    .checked_mul(std::mem::size_of::<usize>())
                    .ok_or("limit_exceeded")?,
            )?;
            // Bound the shared payload, Arc header, graph slot and interning-map entry before allocation.
            budget.bytes(128usize)?;
            budget.elements(1)?;
        }
        self.graph.group(children).ok_or("limit_exceeded")
    }

    /// Refuse oversized declaration scratch before allocating its index or reference table.
    fn allocate(&mut self, count: usize, width: usize) -> Result<(), &'static str> {
        if let Some(budget) = self.budget.as_deref_mut() {
            budget.bytes(count.checked_mul(width).ok_or("limit_exceeded")?)?;
            budget.elements(count)?;
        }
        Ok(())
    }

    /// Compose bounded grammar punctuation and child references without joining their expanded text.
    fn compose(&mut self, prefix: &str, parts: &[usize], separator: &str, suffix: &str) -> Result<usize, &'static str> {
        let capacity = parts
            .len()
            .checked_mul(2)
            .and_then(|count| count.checked_add(2))
            .ok_or("limit_exceeded")?;
        self.allocate(capacity, std::mem::size_of::<usize>())?;
        let mut children = Vec::with_capacity(capacity);
        if !prefix.is_empty() {
            children.push(self.atom(Cow::Owned(prefix.as_bytes().to_vec()))?);
        }
        for (index, part) in parts.iter().enumerate() {
            if index != 0 && !separator.is_empty() {
                children.push(self.atom(Cow::Owned(separator.as_bytes().to_vec()))?);
            }
            children.push(*part);
        }
        if !suffix.is_empty() {
            children.push(self.atom(Cow::Owned(suffix.as_bytes().to_vec()))?);
        }
        self.group(children)
    }
}
