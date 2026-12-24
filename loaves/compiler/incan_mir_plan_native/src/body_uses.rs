//! Indexed references to the declaration effects of one positioned native frame.

use crate::body::{
    Callee, CalleeKind, Constant, Operand, OperandKind, RvalueKind, StatementKind, TerminatorKind, Unwind, block, place,
};
use crate::plan::Function;
use crate::types::PlanType;

/// One selected native declaration effect, lent in the order the frame owns it.
pub enum NativeBodyUse<'a> {
    /// A named Rust constant whose path must bind in this unit.
    RustItem(&'a str),
    /// An exact native operation with a preflight declaration or metadata obligation.
    Call(&'a Callee),
}

/// Positions are meaningful only within the immutable native product that owns this index.
#[derive(Clone, Default)]
pub(crate) struct NativeBodyUseIndex(Vec<Site>);

#[derive(Clone, Copy)]
struct Site {
    block: usize,
    statement: Option<usize>,
}

impl NativeBodyUseIndex {
    /// Index an existing positioned product whose wire bytes do not carry the process-local index.
    pub(crate) fn for_body(body: &Function) -> Self {
        let mut uses = Self::default();
        let has_parameters = !body.parameters.is_empty();
        let open = !body.open_parameters.is_empty();
        for (block, data) in body.blocks.iter().enumerate() {
            for (position, statement) in data.statements.iter().enumerate() {
                uses.note_statement(block, position, &statement.kind);
            }
            uses.note_exit(block, &data.terminator.kind, has_parameters, open);
        }
        uses
    }

    /// Record a statement that selects a Rust item, or a nominal's callable view, for the unit to declare.
    pub(crate) fn note_statement(&mut self, block: usize, position: usize, statement: &StatementKind) {
        if rust_item(statement).is_some() || callable_view(statement).is_some() {
            self.0.push(Site {
                block,
                statement: Some(position),
            });
        }
    }

    /// Record a call only when native preflight needs its declaration.
    pub(crate) fn note_exit(&mut self, block: usize, exit: &TerminatorKind, has_parameters: bool, open: bool) {
        if let TerminatorKind::Call(callee, ..) = exit
            && selects_declaration(&callee.kind, has_parameters, open)
        {
            self.0.push(Site { block, statement: None });
        }
    }

    /// Lend the selected declarations without a block or statement traversal at the preflight boundary.
    pub(crate) fn uses<'a>(&'a self, body: &'a Function) -> impl Iterator<Item = NativeBodyUse<'a>> {
        self.0.iter().filter_map(|site| {
            let block = &body.blocks[site.block];
            if let Some(position) = site.statement {
                rust_item(&block.statements[position].kind).map(NativeBodyUse::RustItem)
            } else if let TerminatorKind::Call(callee, ..) = &block.terminator.kind {
                Some(NativeBodyUse::Call(callee))
            } else {
                None
            }
        })
    }
}

impl Function {
    /// The declaration this function makes: its complete ABI and local carriers, and one block for each native use
    /// or callable view it selects. [`FunctionSlot::native_uses`](crate::FunctionSlot::native_uses) and
    /// [`callable_views`](Self::callable_views) lend the same uses, in the same order, from this declaration and from
    /// the whole function.
    pub fn declaration(&self) -> Self {
        let blocks = NativeBodyUseIndex::for_body(self)
            .0
            .iter()
            .map(|site| {
                let source = &self.blocks[site.block];
                let span = &source.terminator.span;
                match (site.statement, &source.terminator.kind) {
                    (Some(position), _) => {
                        block(vec![source.statements[position].clone()], TerminatorKind::Return, span)
                    }
                    (None, TerminatorKind::Call(callee, ..)) => {
                        let call =
                            TerminatorKind::Call(callee.clone(), Vec::new(), place(0, span), 0, Unwind::Continue);
                        block(Vec::new(), call, span)
                    }
                    (None, _) => block(Vec::new(), TerminatorKind::Return, span),
                }
            })
            .collect();
        Self {
            name: self.name.clone(),
            parameters: self.parameters.clone(),
            return_type: self.return_type.clone(),
            locals: self.locals.clone(),
            blocks,
            span: self.span.clone(),
            is_async: self.is_async,
            future_callee: self.future_callee.clone(),
            attributes: self.attributes.clone(),
            signature_lifetimes: self.signature_lifetimes.clone(),
            generic_loans: self.generic_loans.clone(),
            retained_result_source: self.retained_result_source,
            open_parameters: self.open_parameters.clone(),
            open_owner: self.open_owner.clone(),
        }
    }

    /// List each nominal this function boxes into a callable view, with the signature the view calls it by.
    pub fn callable_views(&self) -> impl Iterator<Item = (i64, &[PlanType])> {
        let statements = self.blocks.iter().flat_map(|block| &block.statements);
        statements.filter_map(|statement| callable_view(&statement.kind))
    }
}

/// Read the nominal an assignment boxes into a callable view, with the signature the view calls it by.
fn callable_view(statement: &StatementKind) -> Option<(i64, &[PlanType])> {
    let StatementKind::Assign(_, value) = statement else {
        return None;
    };
    match &value.kind {
        RvalueKind::UnsizeTraitObject(
            _,
            PlanType::Boxed(referent),
            PlanType::Closure(signature) | PlanType::ExclusiveClosure(signature),
        ) => match referent.as_slice() {
            [PlanType::Model(owner, _)] => Some((*owner, signature)),
            _ => None,
        },
        _ => None,
    }
}

/// Read the exact constant path of the assignment responsible for a Rust declaration use.
fn rust_item(statement: &StatementKind) -> Option<&str> {
    let StatementKind::Assign(_, value) = statement else {
        return None;
    };
    match &value.kind {
        RvalueKind::Use(Operand {
            kind: OperandKind::Literal(Constant::RustItem(path, _)),
            ..
        }) => Some(path),
        _ => None,
    }
}

/// Keep generic calls that affect library MIR reachability and generated spawns that need an explicit callback.
fn selects_declaration(callee: &CalleeKind, has_parameters: bool, open: bool) -> bool {
    match callee {
        CalleeKind::SpawnGenerator(..) => has_parameters,
        CalleeKind::Instantiated(path, _) => open && path.starts_with("crate::"),
        CalleeKind::StaticLoad(_)
        | CalleeKind::StaticMethod(..)
        | CalleeKind::LinkedStaticMethod(..)
        | CalleeKind::ClosureBody(..)
        | CalleeKind::ClosureBodyOnce(..)
        | CalleeKind::SharedCallableBody(_)
        | CalleeKind::FormatValue(..)
        | CalleeKind::FieldMetadata(..)
        | CalleeKind::ShapeMetadata(..)
        | CalleeKind::InstallPanicHook(_)
        | CalleeKind::Foreign(_)
        | CalleeKind::CloneEnum(..)
        | CalleeKind::CloneModel(..) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::NativeBodyUse;
    use crate::{
        Callee, CalleeKind, Constant, Function, Operand, OperandKind, Plan, PlanType, RvalueKind, TerminatorKind,
        Unwind, assign, block, carrier_index, fold_carrier_positions, place, source_span,
    };

    /// Placement, wire restore and copy-on-write mutations retain only their exact declaration effects.
    #[test]
    fn positioned_body_uses_follow_their_immutable_placement() -> Result<(), String> {
        let span = source_span("test.incn", 1, 1);
        let destination = place(0, &span);
        let source = Operand {
            kind: OperandKind::Literal(Constant::RustItem("dep::VALUE".into(), PlanType::Int)),
            span: span.clone(),
        };
        let callee = Callee {
            kind: CalleeKind::CloneEnum(carrier_index(2), "Option[int]".into()),
            span: span.clone(),
        };
        let body = Function::new(
            "test".into(),
            Vec::new(),
            PlanType::Int,
            Vec::new(),
            vec![block(
                vec![assign(destination.clone(), RvalueKind::Use(source), &span)],
                TerminatorKind::Call(callee, Vec::new(), destination, 0, Unwind::Continue),
                &span,
            )],
            span.clone(),
        );
        let plan = fold_carrier_positions(Plan::new(Vec::new(), Vec::new(), vec![body], Vec::new(), span), 3)?;
        let encoded = postcard::to_allocvec(&plan).map_err(|why| why.to_string())?;
        let reopened: Plan = postcard::from_bytes(&encoded).map_err(|why| why.to_string())?;
        for slot in [&plan.functions[0], &reopened.functions[0]] {
            let mut uses = slot.native_uses();
            assert!(matches!(uses.next(), Some(NativeBodyUse::RustItem("dep::VALUE"))));
            assert!(
                matches!(uses.next(), Some(NativeBodyUse::Call(callee)) if matches!(callee.kind, CalleeKind::CloneEnum(5, _)))
            );
            assert!(uses.next().is_none());
        }
        let mut changed = plan.functions[0].clone();
        changed.make_mut().blocks[0].terminator.kind = TerminatorKind::Return;
        assert_eq!(changed.native_uses().count(), 1);
        assert_eq!(plan.functions[0].native_uses().count(), 2);
        Ok(())
    }

    /// A frame's declaration keeps its ABI, its locals and exactly the uses the whole body selects, in body order.
    #[test]
    fn a_declaration_selects_the_uses_of_its_body() {
        let span = source_span("test.incn", 1, 1);
        let item = Operand {
            kind: OperandKind::Literal(Constant::RustItem("dep::VALUE".into(), PlanType::Int)),
            span: span.clone(),
        };
        let call = |kind| {
            let callee = Callee {
                kind,
                span: span.clone(),
            };
            TerminatorKind::Call(callee, vec![item.clone()], place(0, &span), 1, Unwind::Continue)
        };
        let mut body = Function::new(
            "test".into(),
            Vec::new(),
            PlanType::Int,
            Vec::new(),
            vec![
                block(
                    vec![assign(place(0, &span), RvalueKind::Use(item.clone()), &span)],
                    call(CalleeKind::StaticLoad(4)),
                    &span,
                ),
                block(Vec::new(), call(CalleeKind::Planned("sibling".into())), &span),
                block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span.clone(),
        );
        body.locals = vec![crate::Local {
            ty: PlanType::Int,
            span: span.clone(),
        }];
        body.retained_result_source = 3;
        let declared = body.declaration();
        let uses = |function: &Function| {
            crate::FunctionSlot::from(function.clone())
                .native_uses()
                .map(|used| match used {
                    NativeBodyUse::RustItem(path) => path.to_owned(),
                    NativeBodyUse::Call(callee) => format!("{:?}", callee.kind),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(uses(&declared), uses(&body));
        assert_eq!(uses(&declared).len(), 2);
        assert!(declared.locals == body.locals && declared.retained_result_source == 3);
        assert!(declared.blocks.len() == 2 && declared.declaration() == declared);
    }
}
