//! Propagate checked static reads and assignments through the initializer's selected call graph.

use std::collections::{BTreeSet, VecDeque};

use super::static_initializer_effects::{Effect, EffectCollector, LocalEffects};
use super::{CompileError, Declaration, HashMap, Program, Span, StaticDecl, SymbolOrigin, TypeChecker, errors};

/// The syntax of one actively registered static, in module initialization order.
struct StaticRoot<'source> {
    declaration: &'source StaticDecl,
    span: Span,
}

/// One checked initializer graph, retaining only reached owners and their effect readers.
struct StaticGraph<'check, 'source> {
    checker: &'check TypeChecker,
    program: &'source Program,
    origin: SymbolOrigin,
    statics: HashMap<Span, usize>,
    callables: HashMap<Span, Option<usize>>,
    effects: Vec<LocalEffects>,
    readers: Vec<Vec<usize>>,
}

impl<'check, 'source> StaticGraph<'check, 'source> {
    /// Seed the graph with authored initializers. A callable's syntax is opened only if an already reached node
    /// references its checked identity.
    fn new(checker: &'check TypeChecker, program: &'source Program, roots: &[StaticRoot<'_>]) -> Self {
        let mut graph = Self {
            checker,
            program,
            origin: checker.symbols.declaration_origin(),
            statics: roots
                .iter()
                .enumerate()
                .map(|(index, root)| (root.span, index))
                .collect(),
            callables: HashMap::new(),
            effects: Vec::with_capacity(roots.len()),
            readers: Vec::new(),
        };
        for root in roots {
            let mut collector = graph.collector();
            collector.expression(&root.declaration.value);
            graph.effects.push(collector.effects);
        }
        graph.readers.resize_with(graph.effects.len(), Vec::new);
        graph
    }

    /// The AST lends syntax, while the finished body or replay supplies the exact binding facts.
    fn collector(&self) -> EffectCollector<'_> {
        EffectCollector {
            info: &self.checker.type_info,
            origin: &self.origin,
            statics: &self.statics,
            effects: LocalEffects::default(),
        }
    }

    /// Open each checked source callable once and retain only the reached readers of its effects.
    fn collect_edges(&mut self) {
        let mut next = 0;
        while next < self.effects.len() {
            for target in std::mem::take(&mut self.effects[next].calls) {
                if let Some(callee) = self.collect_callable(target) {
                    self.readers[callee].push(next);
                }
            }
            next += 1;
        }
    }

    /// Reuse a previous inventory for shared or recursive callees. Dynamic or external targets do not select local
    /// syntax. A valid local target is bound to the same callable directory as its checker products.
    fn collect_callable(&mut self, target: Span) -> Option<usize> {
        if let Some(&known) = self.callables.get(&target) {
            return known;
        }
        let Some(body) = self.checker.callable_source_body(self.program, target) else {
            self.callables.insert(target, None);
            return None;
        };
        let mut collector = self.collector();
        collector.body(body);
        let index = self.effects.len();
        self.effects.push(collector.effects);
        self.readers.push(Vec::new());
        self.callables.insert(target, Some(index));
        Some(index)
    }

    /// Propagate each newly proven effect once to each exact reader, including across recursive calls. Every
    /// (owner, effect) pair enters the queue only on the first proof, so shared paths cannot duplicate a diagnostic.
    fn close(mut self, roots: usize) -> Vec<BTreeSet<Effect>> {
        self.collect_edges();
        let mut queue: VecDeque<_> = self
            .effects
            .iter()
            .enumerate()
            .flat_map(|(owner, effects)| effects.direct.iter().map(move |&effect| (owner, effect)))
            .collect();
        while let Some((owner, effect)) = queue.pop_front() {
            for &reader in &self.readers[owner] {
                if self.effects[reader].direct.insert(effect) {
                    queue.push_back((reader, effect));
                }
            }
        }
        self.effects.into_iter().take(roots).map(|local| local.direct).collect()
    }
}

impl TypeChecker {
    /// Check RFC 052 after the exact binding facts have settled and before publishing the module. Collection alone
    /// cannot distinguish a shadowing parameter from a static or resolve the overload an initializer invokes.
    pub(super) fn validate_static_dependencies(&mut self, program: &Program) {
        if self.local_static_declarations.is_empty() {
            return;
        }
        let roots: Vec<_> = program
            .declarations
            .iter()
            .filter_map(|decl| match &decl.node {
                Declaration::Static(declaration) if self.local_static_declarations.contains(&decl.span) => {
                    Some(StaticRoot {
                        declaration,
                        span: decl.span,
                    })
                }
                _ => None,
            })
            .collect();
        let effects = StaticGraph::new(self, program, &roots).close(roots.len());
        let mut dependencies = Vec::with_capacity(roots.len());
        for (index, current) in effects.into_iter().enumerate() {
            let root = &roots[index].declaration;
            let mut reads = Vec::new();
            for effect in current {
                match effect {
                    Effect::Read(target) => {
                        reads.push(target);
                        if target >= index {
                            self.errors.push(errors::static_initializer_requires_earlier_static(
                                &roots[target].declaration.name,
                                &root.name,
                                root.value.span,
                            ));
                        }
                    }
                    Effect::Write(target, span) => {
                        self.errors.push(errors::static_initializer_static_write_not_allowed(
                            &root.name,
                            &roots[target].declaration.name,
                            span,
                        ))
                    }
                }
            }
            dependencies.push(reads);
        }
        self.errors.extend(static_cycles(&roots, &dependencies));
    }
}

/// Follow static dependency edges in source order. The active path provides cycle coordinates independently of
/// callable recursion, which has already settled by this point.
fn static_cycles(roots: &[StaticRoot<'_>], dependencies: &[Vec<usize>]) -> Vec<CompileError> {
    let mut diagnostics = Vec::new();
    let mut finished = vec![false; roots.len()];
    let mut active = vec![None; roots.len()];
    let mut stack = Vec::<(usize, usize)>::new();
    for start in 0..roots.len() {
        if finished[start] {
            continue;
        }
        active[start] = Some(0);
        stack.push((start, 0));
        while let Some(&(owner, position)) = stack.last() {
            let Some(&target) = dependencies[owner].get(position) else {
                active[owner] = None;
                finished[owner] = true;
                stack.pop();
                continue;
            };
            let last = stack.len() - 1;
            stack[last].1 += 1;
            if let Some(first) = active[target] {
                let cycle = stack[first..]
                    .iter()
                    .map(|&(member, _)| roots[member].declaration.name.as_str())
                    .chain(std::iter::once(roots[target].declaration.name.as_str()))
                    .collect::<Vec<_>>()
                    .join(" -> ");
                diagnostics.push(errors::static_dependency_cycle(&cycle, roots[target].span));
            } else if !finished[target] {
                active[target] = Some(stack.len());
                stack.push((target, 0));
            }
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::TypeChecker;

    /// Checked identity exposes alias calls and selected overloads, and excludes shadowed static spellings.
    #[test]
    fn static_effects_follow_selected_callables() -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            (
                "static cell: int = 0\nstatic root: int = forward()\nforward = alias helper\ndef helper() -> int:\n    cell = 1\n    return cell\n",
                Some("Static initializer for 'root' cannot assign to static 'cell'"),
            ),
            (
                "static root: int = pick(1)\nstatic later: int = 3\ndef pick(value: int) -> int:\n    return later\ndef pick(value: str) -> int:\n    return 0\n",
                Some("Static 'root' cannot reference 'later' before it is initialized"),
            ),
            (
                "static root: int = helper(1)\nstatic later: int = 3\ndef helper(later: int) -> int:\n    return later\n",
                None,
            ),
            (
                "static cell: int = 0\nstatic root: int = left() + right()\ndef left() -> int:\n    return finish()\ndef right() -> int:\n    return finish()\ndef finish() -> int:\n    cell = 1\n    return cell\n",
                Some("Static initializer for 'root' cannot assign to static 'cell'"),
            ),
        ];
        for (source, expected) in cases {
            let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
            let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            let result = TypeChecker::new().check_test_program(&program);
            match expected {
                Some(message) => {
                    let errors = result.err().ok_or("expected an initializer diagnostic")?;
                    let actual: Vec<_> = errors.iter().map(|error| error.message.as_str()).collect();
                    assert_eq!(actual, [message], "{source}");
                }
                None => result.map_err(|errors| format!("{errors:?}"))?,
            }
        }
        Ok(())
    }
}
