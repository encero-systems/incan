//! Executable frames read by the serial native MIR query. Signatures outlive the executable allocations.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Mutex;

use rustc_hir::def::DefKind;

use super::rustc_queries::declared_at_root;
use super::{DriverError, LocalDefId, TyCtxt};
use crate::plan::Function;
use incan_mir_plan_native::FunctionSlot;

/// Which MIR adapter owns a body identifier. Other owners use rustc's normal query.
#[derive(Clone, Copy)]
pub(super) enum MirKind {
    Ordinary,
    GeneratorConstructor,
    Coroutine,
    GeneratorCallback,
    ClosureCallback,
}

/// One frame's executable state, shared only by its exact rustc body owners.
struct Frame {
    function: FunctionSlot,
    remaining: usize,
}

/// One serial rustc session's signatures and its executable frames by checked body owner.
pub(super) struct MirFrames {
    frames: Vec<Mutex<Frame>>,
    queries: HashMap<LocalDefId, (usize, MirKind)>,
}

impl MirFrames {
    /// Select precisely the injected callable or closure bodies that read each frame, preserving stock MIR owners.
    pub(super) fn new(
        tcx: TyCtxt<'_>,
        owners: impl Iterator<Item = LocalDefId>,
        functions: Vec<FunctionSlot>,
        by_name: &HashMap<String, usize>,
        open_method: impl Fn(LocalDefId) -> Option<usize>,
    ) -> Self {
        let readers = functions
            .iter()
            .map(|function| Readers::of(function))
            .collect::<Vec<_>>();
        let mut remaining = vec![0; readers.len()];
        let mut queries = HashMap::new();
        let mut admit = |def, index, kind| {
            if let Some(kind) = kind
                && let Entry::Vacant(slot) = queries.entry(def)
            {
                remaining[index] += 1;
                slot.insert((index, kind));
            }
        };
        let mixed = super::late_hir::active();
        if mixed {
            super::late_hir::visit_mir_owners(|name, def, callback| {
                let Some(&index) = by_name.get(name) else { return };
                admit(def, index, readers[index].root);
                if let Some(callback) = callback {
                    admit(callback, index, readers[index].child);
                }
            });
        }
        // Rustc still enumerates primary closures nested in early declarations.
        for def in owners {
            let kind = tcx.def_kind(def);
            let method = match kind {
                DefKind::Closure => tcx.opt_local_parent(def).and_then(&open_method),
                DefKind::AssocFn => open_method(def),
                _ => None,
            };
            if let Some(index) = method {
                let reader = if kind == DefKind::Closure {
                    readers[index].child
                } else {
                    readers[index].root
                };
                admit(def, index, reader);
                continue;
            }

            let Some((name, kind)) = owner(tcx, def) else {
                continue;
            };
            let Some(&index) = by_name.get(name.as_str()) else {
                continue;
            };
            if kind == DefKind::Closure {
                admit(def, index, readers[index].child);
            } else if !mixed {
                admit(def, index, readers[index].root);
            }
        }
        let frames = functions
            .into_iter()
            .zip(remaining)
            .map(|(mut function, remaining)| {
                if remaining == 0 {
                    function.release_executable();
                }
                Mutex::new(Frame { function, remaining })
            })
            .collect();
        Self { frames, queries }
    }

    /// Count frames still needed by MIR and the exact local and block counts they hold.
    pub(super) fn remaining(&self) -> Result<(usize, usize, usize), DriverError> {
        let mut frames = 0;
        let mut locals = 0;
        let mut blocks = 0;
        for owner in &self.frames {
            let frame = owner.lock().map_err(|_| DriverError::State)?;
            if frame.remaining != 0 {
                frames += 1;
                locals += frame.function.locals.len();
                blocks += frame.function.blocks.len();
            }
        }
        Ok((frames, locals, blocks))
    }

    /// Return the indexed signature even when its last native MIR reader already left.
    pub(super) fn function(&self, index: usize) -> Result<FunctionSlot, DriverError> {
        let frame = self.frames[index].lock().map_err(|_| DriverError::State)?;
        Ok(frame.function.clone())
    }

    /// Lend the executable to one query without holding its lock across nested rustc queries.
    pub(super) fn read(&self, def: LocalDefId) -> Result<Option<MirRead<'_>>, DriverError> {
        let Some(&(index, kind)) = self.queries.get(&def) else {
            return Ok(None);
        };
        let owner = &self.frames[index];
        let frame = owner.lock().map_err(|_| DriverError::State)?;
        if frame.remaining == 0 {
            return Err(DriverError::State);
        }
        Ok(Some(MirRead {
            owner,
            function: frame.function.clone(),
            kind,
        }))
    }
}

/// Identify an injected function or a closure's named parent using the same scope as signature lookup.
pub(super) fn owner(tcx: TyCtxt<'_>, def: LocalDefId) -> Option<(rustc_span::Symbol, DefKind)> {
    let kind = tcx.def_kind(def);
    let callable = if kind == DefKind::Closure {
        tcx.opt_local_parent(def)?
    } else {
        def
    };
    function_name(tcx, callable).map(|name| (name, kind))
}

/// Resolve an injected callable by the mixed bindings or the standalone root's declaration.
pub(super) fn function_name(tcx: TyCtxt<'_>, def: LocalDefId) -> Option<rustc_span::Symbol> {
    if let Some(name) = super::late_hir::adopted_name(def) {
        return Some(name);
    }
    if tcx.def_kind(def) == DefKind::Fn && super::late_hir::owns(def).unwrap_or_else(|| declared_at_root(tcx, def)) {
        return tcx.opt_item_name(def.to_def_id());
    }
    None
}

/// The source shape decides whether native MIR replaces its root, its injected child, or both.
struct Readers {
    root: Option<MirKind>,
    child: Option<MirKind>,
}

impl Readers {
    /// Follow the declarations injected before expansion, including both owners of a captured generator.
    fn of(function: &Function) -> Self {
        let closure = crate::closures::constructor(function).is_some();
        let generator = crate::captured_generators::producer(function).is_some();
        let stock = closure
            || function.is_async
            || function.future_callee.is_some()
            || crate::shared_callables::constructor(function).is_some();
        let root = (!stock).then_some(if generator {
            MirKind::GeneratorConstructor
        } else {
            MirKind::Ordinary
        });
        let child = if function.is_async {
            Some(MirKind::Coroutine)
        } else if generator {
            Some(MirKind::GeneratorCallback)
        } else {
            closure.then_some(MirKind::ClosureCallback)
        };
        Self { root, child }
    }
}

/// One MIR query's temporary executable access and its exact last-reader counter.
pub(super) struct MirRead<'a> {
    owner: &'a Mutex<Frame>,
    function: FunctionSlot,
    kind: MirKind,
}

impl MirRead<'_> {
    /// Return the executable shape the owner uses.
    pub(super) fn kind(&self) -> MirKind {
        self.kind
    }

    /// Borrow the frame until the adapter has transferred its contents into rustc's MIR arena.
    pub(super) fn function(&self) -> &Function {
        &self.function
    }

    /// Release the query handle first, then give back the last reader's executable allocation.
    pub(super) fn finish(self) -> Result<(), DriverError> {
        let Self { owner, function, .. } = self;
        drop(function);
        let mut frame = owner.lock().map_err(|_| DriverError::State)?;
        frame.remaining -= 1;
        if frame.remaining == 0 {
            frame.function.release_executable();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Frame, MirKind, MirRead};
    use crate::plan::{Function, PlanType, Terminator, TerminatorKind};
    use incan_mir_plan_native::{BasicBlock, FunctionSlot, source_span};
    use std::sync::Mutex;

    /// A frame with two MIR readers keeps its executable until both settle. A retained product keeps its own body.
    #[test]
    fn native_frame_retires_at_its_final_mir_reader() -> Result<(), &'static str> {
        let span = source_span("readers.incn", 1, 1);
        let function = Function::new(
            "producer".into(),
            Vec::new(),
            PlanType::Unit,
            Vec::new(),
            vec![BasicBlock {
                statements: Vec::new(),
                terminator: Terminator {
                    kind: TerminatorKind::Return,
                    span: span.clone(),
                },
                cleanup: false,
                span: span.clone(),
            }],
            span,
        );
        let retained: FunctionSlot = function.into();
        let owner = Mutex::new(Frame {
            function: retained.clone(),
            remaining: 2,
        });
        for kind in [MirKind::GeneratorConstructor, MirKind::GeneratorCallback] {
            let frame = owner.lock().map_err(|_| "frame lock failed")?;
            assert_eq!(frame.function.blocks.len(), 1);
            let query = MirRead {
                owner: &owner,
                function: frame.function.clone(),
                kind,
            };
            drop(frame);
            query.finish().map_err(|_| "MIR reader failed to settle")?;
        }
        let frame = owner.lock().map_err(|_| "frame lock failed")?;
        assert_eq!(frame.remaining, 0);
        assert!(frame.function.blocks.is_empty());
        assert_eq!(frame.function.name, retained.name);
        assert_eq!(retained.blocks.len(), 1);
        Ok(())
    }
}
