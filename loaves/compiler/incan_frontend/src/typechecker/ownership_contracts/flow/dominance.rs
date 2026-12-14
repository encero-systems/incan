//! Dominance of loan origins in a validated, reachable source graph.

use super::Graph;

const UNREACHED: usize = usize::MAX;

/// A node dominates exactly the subtree enclosed by its depth-first interval.
pub(super) struct Dominance {
    entered: Vec<usize>,
    exited: Vec<usize>,
}

impl Dominance {
    /// Intersect predecessor paths in reverse postorder, then index the immediate dominator tree.
    /// The index uses linear space even when a body declares many loans.
    pub(super) fn build(graph: &Graph) -> Self {
        let order = reverse_postorder(graph);
        let mut rank = vec![UNREACHED; graph.nodes.len()];
        let mut predecessors = vec![Vec::new(); graph.nodes.len()];
        for (index, &node) in order.iter().enumerate() {
            rank[node] = index;
            for &successor in &graph.nodes[node].successors {
                predecessors[successor].push(node);
            }
        }

        let mut parent = vec![UNREACHED; graph.nodes.len()];
        parent[graph.entry] = graph.entry;
        loop {
            let mut changed = false;
            for &node in &order[1..] {
                let mut known = predecessors[node]
                    .iter()
                    .copied()
                    .filter(|&predecessor| parent[predecessor] != UNREACHED);
                let Some(first) = known.next() else { continue };
                let common = known.fold(first, |left, right| intersect(left, right, &parent, &rank));
                changed |= parent[node] != common;
                parent[node] = common;
            }
            if !changed {
                break;
            }
        }

        let mut children = vec![Vec::new(); graph.nodes.len()];
        for &node in &order[1..] {
            children[parent[node]].push(node);
        }
        Self::index_tree(graph.entry, &children)
    }

    /// Record the half-open subtree interval for each reachable node.
    fn index_tree(entry: usize, children: &[Vec<usize>]) -> Self {
        let mut entered = vec![UNREACHED; children.len()];
        let mut exited = vec![0; children.len()];
        let mut next = 0;
        let mut pending = vec![(entry, false)];
        while let Some((node, leaving)) = pending.pop() {
            if leaving {
                exited[node] = next;
            } else {
                entered[node] = next;
                next += 1;
                pending.push((node, true));
                pending.extend(children[node].iter().rev().map(|&child| (child, false)));
            }
        }
        Self { entered, exited }
    }

    /// An origin outside the reachable tree cannot dominate a use inside it.
    pub(super) fn contains(&self, origin: usize, node: usize) -> bool {
        (self.entered[origin]..self.exited[origin]).contains(&self.entered[node])
    }
}

/// Visit each reachable node once without growing the native stack with user control flow.
fn reverse_postorder(graph: &Graph) -> Vec<usize> {
    let mut seen = vec![false; graph.nodes.len()];
    let mut order = Vec::new();
    let mut pending = vec![(graph.entry, false)];
    while let Some((node, leaving)) = pending.pop() {
        if leaving {
            order.push(node);
        } else if !std::mem::replace(&mut seen[node], true) {
            pending.push((node, true));
            pending.extend(graph.nodes[node].successors.iter().rev().map(|&next| (next, false)));
        }
    }
    order.reverse();
    order
}

/// Parent links always precede their children in reverse postorder, so the two paths meet at the common ancestor.
fn intersect(mut left: usize, mut right: usize, parent: &[usize], rank: &[usize]) -> usize {
    while left != right {
        if rank[left] > rank[right] {
            left = parent[left];
        } else {
            right = parent[right];
        }
    }
    left
}
