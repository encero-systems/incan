//! Indexed references to the declaration effects of one positioned native frame.

use crate::body::{
    Callee, CalleeKind, Constant, Operand, OperandKind, RvalueKind, StatementKind, TerminatorKind, Unwind, assign,
    block, place,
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
    /// A statement position, or the block's exit when absent.
    statement: Option<usize>,
    /// A constant operand position; absence selects the statement's callable view or the exit's callee.
    operand: Option<usize>,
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
        if callable_view(statement).is_some() {
            self.0.push(Site {
                block,
                statement: Some(position),
                operand: None,
            });
            return;
        }
        for (index, operand) in (0..).map_while(|index| statement_operand(statement, index).map(|value| (index, value)))
        {
            if rust_item(operand).is_some() {
                self.0.push(Site {
                    block,
                    statement: Some(position),
                    operand: Some(index),
                });
            }
        }
    }

    /// Record every native constant operand, and a call only when native preflight needs its declaration.
    pub(crate) fn note_exit(&mut self, block: usize, exit: &TerminatorKind, has_parameters: bool, open: bool) {
        for (index, operand) in (0..).map_while(|index| exit_operand(exit, index).map(|value| (index, value))) {
            if rust_item(operand).is_some() {
                self.0.push(Site {
                    block,
                    statement: None,
                    operand: Some(index),
                });
            }
        }
        if let TerminatorKind::Call(callee, ..) = exit
            && selects_declaration(&callee.kind, has_parameters, open)
        {
            self.0.push(Site {
                block,
                statement: None,
                operand: None,
            });
        }
    }

    /// Lend the selected declarations without a block or statement traversal at the preflight boundary.
    pub(crate) fn uses<'a>(&'a self, body: &'a Function) -> impl Iterator<Item = NativeBodyUse<'a>> {
        self.0.iter().filter_map(|site| {
            let block = &body.blocks[site.block];
            if let Some(operand) = site.operand(body) {
                rust_item(operand).map(NativeBodyUse::RustItem)
            } else if site.statement.is_some() {
                None
            } else if let TerminatorKind::Call(callee, ..) = &block.terminator.kind {
                Some(NativeBodyUse::Call(callee))
            } else {
                None
            }
        })
    }
}

impl Site {
    /// Lend the indexed operand, or a callable view's sole source operand, without scanning its operation again.
    fn operand<'a>(&self, body: &'a Function) -> Option<&'a Operand> {
        let block = &body.blocks[self.block];
        match self.statement {
            Some(position) => statement_operand(&block.statements[position].kind, self.operand.unwrap_or(0)),
            None => exit_operand(&block.terminator.kind, self.operand?),
        }
    }
}

impl Function {
    /// The declaration this function makes: its complete ABI and local carriers, and one block for each native use
    /// or callable view it selects. [`FunctionSlot::native_uses`](crate::FunctionSlot::native_uses) and
    /// [`callable_views`](Self::callable_views) lend the same uses, in the same order, from this declaration and from
    /// the whole function. Constant dependencies normalize to `Use` assignments, independently of their original
    /// operand position; declaration blocks describe dependencies and are never executable bodies.
    pub fn declaration(&self) -> Self {
        // ---- Indexed dependency blocks ----
        let blocks = NativeBodyUseIndex::for_body(self)
            .0
            .iter()
            .map(|site| {
                let source = &self.blocks[site.block];
                let span = &source.terminator.span;
                if site.operand.is_some()
                    && let Some(operand) = site.operand(self)
                {
                    let span = &operand.span;
                    let use_item = assign(place(0, span), RvalueKind::Use(operand.clone()), span);
                    return block(vec![use_item], TerminatorKind::Return, span);
                }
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

        // ---- ABI and local storage ----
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

/// Read a constant's exact native identity, wherever the operation receives that operand.
fn rust_item(operand: &Operand) -> Option<&str> {
    match &operand.kind {
        OperandKind::Literal(Constant::RustItem(path, _)) => Some(path),
        _ => None,
    }
}

/// Lend one rvalue operand by its fixed position. Frozen payloads contain evaluated source data, not native items.
fn statement_operand(statement: &StatementKind, index: usize) -> Option<&Operand> {
    let StatementKind::Assign(_, value) = statement else {
        return None;
    };
    match &value.kind {
        RvalueKind::Use(value)
        | RvalueKind::NativeAlias(value, ..)
        | RvalueKind::FrozenText(value)
        | RvalueKind::Unary(_, value)
        | RvalueKind::NumericCast(value, ..)
        | RvalueKind::IntToFloat(value)
        | RvalueKind::FloatToInt(value)
        | RvalueKind::BoolToInt(value)
        | RvalueKind::TagToInt(value)
        | RvalueKind::UnsizeSlice(value)
        | RvalueKind::UnsizeTraitObject(value, ..)
        | RvalueKind::ReifyFunction(value)
        | RvalueKind::FunctionAddress(value)
        | RvalueKind::PointerCast(value, _)
        | RvalueKind::PointerAddress(value) => (index == 0).then_some(value),
        RvalueKind::Binary(_, left, right) | RvalueKind::PointerOffset(left, right) => {
            [left, right].get(index).copied()
        }
        RvalueKind::Array(values)
        | RvalueKind::Enum(_, _, values)
        | RvalueKind::Model(_, values)
        | RvalueKind::OpenModel(_, values)
        | RvalueKind::Tuple(values)
        | RvalueKind::Range(values) => values.get(index),
        RvalueKind::FunctionItem(callee) => match &callee.kind {
            CalleeKind::Value(value) => (index == 0).then_some(value),
            _ => None,
        },
        RvalueKind::UnitFunction(_)
        | RvalueKind::FrozenBytes(_)
        | RvalueKind::FrozenCollection(..)
        | RvalueKind::Discriminant(_)
        | RvalueKind::Borrow(_)
        | RvalueKind::MutBorrow(_)
        | RvalueKind::ClosureObject(_)
        | RvalueKind::IsVariant(..)
        | RvalueKind::RawAddressOf(..) => None,
    }
}

/// Lend call arguments and control operands independently of whether the callee needs a declaration of its own.
fn exit_operand(exit: &TerminatorKind, index: usize) -> Option<&Operand> {
    match exit {
        TerminatorKind::Call(callee, arguments, ..) => match &callee.kind {
            CalleeKind::Value(value) if index == 0 => Some(value),
            CalleeKind::Value(_) => arguments.get(index - 1),
            _ => arguments.get(index),
        },
        TerminatorKind::SwitchBool(value, ..) => (index == 0).then_some(value),
        TerminatorKind::AssertOverflow(flag, _, left, right, ..) => [flag, left, right].get(index).copied(),
        TerminatorKind::Goto(_)
        | TerminatorKind::Drop(..)
        | TerminatorKind::Await(..)
        | TerminatorKind::CoroutineDrop
        | TerminatorKind::Return
        | TerminatorKind::Unreachable
        | TerminatorKind::UnwindResume => None,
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

    /// A frame's declaration keeps its ABI, locals and every constant dependency, including call arguments and
    /// multiple aggregate fields; product restoration preserves the same uses without another source read.
    #[test]
    fn a_declaration_selects_the_uses_of_its_body() -> Result<(), String> {
        // ---- Constant uses in assignments, aggregate fields and call arguments ----
        let span = source_span("test.incn", 1, 1);
        let constant = |path: &str| Operand {
            kind: OperandKind::Literal(Constant::RustItem(path.into(), PlanType::Int)),
            span: span.clone(),
        };
        let item = constant("dep::VALUE");
        let call = |kind| {
            let callee = Callee {
                kind,
                span: span.clone(),
            };
            TerminatorKind::Call(callee, vec![item.clone()], place(0, &span), 1, Unwind::Continue)
        };
        let boxed = PlanType::Boxed(vec![PlanType::Model(0, "CallableOwner".into())]);
        let view = Operand {
            kind: OperandKind::Literal(Constant::RustItem("dep::VIEW".into(), boxed.clone())),
            span: span.clone(),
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
                block(
                    vec![
                        assign(
                            place(0, &span),
                            RvalueKind::Tuple(vec![constant("dep::LEFT"), constant("dep::RIGHT")]),
                            &span,
                        ),
                        assign(
                            place(0, &span),
                            RvalueKind::UnsizeTraitObject(view, boxed, PlanType::Closure(vec![PlanType::Unit])),
                            &span,
                        ),
                    ],
                    call(CalleeKind::Planned("sibling".into())),
                    &span,
                ),
                block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span.clone(),
        );
        body.locals = vec![crate::Local {
            ty: PlanType::Int,
            span: span.clone(),
        }];
        body.retained_result_source = 3;

        // ---- Declaration equivalence and idempotence ----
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
        assert_eq!(
            uses(&declared),
            vec![
                "dep::VALUE",
                "dep::VALUE",
                "StaticLoad(4)",
                "dep::LEFT",
                "dep::RIGHT",
                "dep::VIEW",
                "dep::VALUE"
            ],
            "constant call arguments must declare their native provider even when the call needs no declaration",
        );
        assert!(declared.locals == body.locals && declared.retained_result_source == 3);
        assert!(declared.blocks.len() == 7 && declared.declaration() == declared);
        assert!(declared.callable_views().eq(body.callable_views()));

        // ---- Restored product dependencies ----
        let encoded = postcard::to_allocvec(&body).map_err(|why| why.to_string())?;
        let reopened: Function = postcard::from_bytes(&encoded).map_err(|why| why.to_string())?;
        assert_eq!(uses(&reopened), uses(&declared));
        Ok(())
    }
}
