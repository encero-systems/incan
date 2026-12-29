//! Source graph builder places, roots, events, branches, blocks and returned views.

use super::super::flow::ReadOnlyIndex;
use super::{
    Builder, CanonicalSymbolId, Condition, Event, Expr, IfStmt, Node, OwnershipMode, Param, Path, Permission, Place,
    Projection, ResolvedType, Root, SemanticSourceTargetKind, Span, Spanned, Statement, Unavailable, taken_carrier,
    view_error,
};

impl Builder<'_> {
    /// Select a prepared local binding by its canonical identity and exact declaration token. During body checking
    /// the declaration output may not be joined yet, so only the still-active exact frame may supply that identity.
    pub(super) fn binding_root(
        &self,
        name: &str,
        span: Span,
        kind: SemanticSourceTargetKind,
    ) -> Result<CanonicalSymbolId, Unavailable> {
        self.checker
            .type_info
            .resolved_write_identity(span, name)
            .or_else(|| {
                let selected = self.checker.symbols.lookup(name)?;
                let identity = self.checker.symbols.identity_of(selected)?;
                (identity.kind == kind && identity.declaration_span == span).then_some(identity)
            })
            .cloned()
            .ok_or(Unavailable {
                span,
                reason: "missing prepared parameter identity".into(),
            })
    }

    /// Parameter slot contracts describe permissions independently of body use or the spelling of a shadowed mode.
    pub(super) fn inputs(
        &mut self,
        parameters: &[Spanned<Param>],
        identity: &CanonicalSymbolId,
    ) -> Result<(), Unavailable> {
        for (slot, parameter) in parameters.iter().enumerate() {
            let root = self.binding_root(
                &parameter.node.name,
                parameter.span,
                SemanticSourceTargetKind::Parameter,
            )?;
            // A native reference parameter is the same borrow as its explicit spelling (RFC 164): `&T` is a shared and
            // `&mut T` an exclusive borrowed input, though it carries no contract mode of its own.
            let mode = self.checker.callable_parameter_mode(identity, slot);
            let writable = parameter.node.is_mut && mode.is_none_or(|mode| mode != OwnershipMode::Borrowed);
            let exclusive = mode.map_or(writable, |mode| {
                mode == OwnershipMode::BorrowedMut || (mode == OwnershipMode::Owned && writable)
            });
            self.graph.permissions.insert(
                Root::Binding(root.clone()),
                Permission {
                    exclusive,
                    writable,
                    transferable: mode.is_none_or(|mode| mode == OwnershipMode::Owned),
                    caller_visible: writable && mode != Some(OwnershipMode::Owned),
                },
            );
            if mode.is_some() {
                if mode.is_some_and(|mode| matches!(mode, OwnershipMode::Borrowed | OwnershipMode::BorrowedMut)) {
                    self.borrowed_inputs.insert(Root::Binding(root.clone()));
                }
                let root = Root::Binding(root);
                self.declared_constrained_inputs.insert(root.clone());
                self.constrained.insert(root);
            }
        }
        Ok(())
    }

    /// Register the enclosing values as owned invocation inputs. Captures retain the same declared-input membership
    /// as an owned parameter, so constructor storage and call adaptation cannot mistake them for reusable locals.
    pub(super) fn captured_inputs(&mut self, span: Span) {
        for capture in self.checker.closure_captures(span).into_iter().flatten() {
            if let Some(identity) = &capture.identity {
                let root = Root::Binding(identity.clone());
                self.graph.permissions.insert(
                    root.clone(),
                    Permission {
                        exclusive: false,
                        writable: false,
                        transferable: true,
                        caller_visible: false,
                    },
                );
                self.declared_constrained_inputs.insert(root.clone());
                self.constrained.insert(root);
            }
        }
    }

    /// A non-Copy place owned by this invocation's captured environment must transfer when stored. Ordinary
    /// copy adaptation cannot silently duplicate it; an authored clone is a fresh expression rather than this place.
    pub(super) fn captured_owner(&mut self, value: &Spanned<Expr>) -> Result<bool, Unavailable> {
        if self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|ty| self.copy_value(ty))
        {
            return Ok(false);
        }
        Ok(self
            .optional_place(value)?
            .is_some_and(|path| path.through.is_none() && self.graph.captured_input(&path.place.root)))
    }

    /// Connect each current predecessor to one evaluated operation, preserving distinct branch paths.
    pub(super) fn event(&mut self, incoming: Vec<usize>, event: Event, span: Span) -> Vec<usize> {
        let next = self.graph.nodes.len();
        self.graph.nodes.push(Node {
            event,
            successors: Vec::new(),
            span,
        });
        self.connect(&incoming, next);
        vec![next]
    }

    /// Join already evaluated paths without introducing an operation or a new owner identity.
    pub(super) fn connect(&mut self, incoming: &[usize], next: usize) {
        for previous in incoming {
            self.graph.nodes[*previous].successors.push(next);
        }
    }

    /// Register a checked local or module static once. Parameters arrive from the prepared declaration.
    /// Static guards permit reading the storage, never transferring its owner.
    pub(super) fn root(&mut self, identity: &CanonicalSymbolId, span: Span) -> Result<Place, Unavailable> {
        let root = Root::Binding(identity.clone());
        if !self.graph.permissions.contains_key(&root) {
            let permission = match identity.kind {
                SemanticSourceTargetKind::Static => {
                    if !self.prospective {
                        self.require_source_profile(Unavailable {
                            span,
                            reason: "place is not a prepared parameter or checked local".into(),
                        })?;
                    }
                    Permission {
                        exclusive: self.static_effects.is_some(),
                        writable: self.static_effects.is_some(),
                        transferable: false,
                        caller_visible: false,
                    }
                }
                SemanticSourceTargetKind::Local => self.locals.get(identity).copied().ok_or(Unavailable {
                    span,
                    reason: "missing checked local permissions".into(),
                })?,
                _ => {
                    return Err(Unavailable {
                        span,
                        reason: "place is not a prepared parameter or checked local".into(),
                    });
                }
            };
            self.graph.permissions.insert(root.clone(), permission);
        }
        Ok(Place {
            root,
            projection: Vec::new(),
        })
    }

    /// Read only checked storage projections. Properties and native accessors are calls, even when spelled as fields.
    pub(super) fn place(&mut self, expression: &Spanned<Expr>) -> Result<Path, Unavailable> {
        match &expression.node {
            Expr::Ident(_) | Expr::SelfExpr | Expr::Field(..)
                if !matches!(expression.node, Expr::Field(..)) || self.module_static(expression.span) =>
            {
                let identity = self
                    .checker
                    .type_info
                    .resolved_identity(expression.span)
                    .ok_or(Unavailable {
                        span: expression.span,
                        reason: "missing checked place identity".into(),
                    })?
                    .clone();
                if self.carriers.contains_key(&identity) {
                    return Err(Unavailable {
                        span: expression.span,
                        reason: "a bound carried view needs a match or `?` to take the view out".into(),
                    });
                }
                if self.taken_carriers.contains(&identity) {
                    return Err(taken_carrier(expression.span));
                }
                if let Some(captures) = self.closures.get(&identity) {
                    let stop = Unavailable {
                        span: expression.span,
                        reason: "a closure local that is returned, stored or \
                                 passed"
                            .into(),
                    };
                    if !captures.borrowed.is_empty() || captures.consumes_environment {
                        return Err(stop);
                    }
                    // A repeatable environment with no loans owns all its retained captures. Its construction
                    // record authenticates those reads and transfers in either source profile.
                    if self
                        .graph
                        .closures
                        .get(&captures.expression)
                        .is_none_or(|capture| capture.local.as_ref() != Some(&identity))
                    {
                        return Err(stop);
                    }
                }
                match self.aliases.get(&identity) {
                    Some(path) => Ok(path.clone()),
                    None => Ok(Path {
                        place: self.root(&identity, expression.span)?,
                        through: None,
                    }),
                }
            }
            Expr::Paren(inner) => self.place(inner),
            Expr::Field(base, _) => {
                let projections = self.stored_field_projections(expression)?;
                let mut place = self.place(base)?;
                place.place.projection.extend(projections);
                Ok(place)
            }
            Expr::Index(base, index) => {
                let mut place = self.place(base)?;
                if self.prospective
                    && let Some(slot) = self.checked_read_only_index(base, index)
                {
                    self.graph.place_binding_read_only_indices.insert(index.span, slot);
                }
                place.place.projection.push(Projection::Element(index.span));
                Ok(place)
            }
            Expr::MethodCall(..) => {
                match super::super::builtins::byte_slice_view(&self.checker.type_info, expression) {
                    Some(receiver) => self.place(receiver),
                    None => Err(Unavailable {
                        span: expression.span,
                        reason: "expression is not a stored place".into(),
                    }),
                }
            }
            _ => Err(Unavailable {
                span: expression.span,
                reason: "expression is not a stored place".into(),
            }),
        }
    }

    /// Resolve a checked structural tuple slot or a nominal field for every storage-path consumer.
    fn stored_field_projections(&self, expression: &Spanned<Expr>) -> Result<Vec<Projection>, Unavailable> {
        let facts = &self.checker.type_info;
        if facts.computed_property_access(expression.span).is_some() {
            return Err(Unavailable {
                span: expression.span,
                reason: "computed property access".into(),
            });
        }
        super::call_results::stored_field_projections(facts, expression).ok_or(Unavailable {
            span: expression.span,
            reason: "field lacks a checked stored identity".into(),
        })
    }

    /// Retain the receiver's immutable slot and, for tuples, its checked ordinal for disjointness.
    fn checked_read_only_index(&self, base: &Spanned<Expr>, index: &Spanned<Expr>) -> Option<ReadOnlyIndex> {
        let mut ty = self.checker.type_info.expr_type(base.span)?;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            ty = inner;
        }
        if matches!(ty, ResolvedType::FrozenList(_) | ResolvedType::FrozenDict(..)) {
            return Some(ReadOnlyIndex::FrozenElement);
        }
        let len = ty.tuple_elements()?.len();
        let index = super::TypeChecker::constant_tuple_index(index)?;
        let slot = if index < 0 {
            len.checked_sub(usize::try_from(index.unsigned_abs()).ok()?)
        } else {
            usize::try_from(index).ok().filter(|slot| *slot < len)
        }?;
        Some(ReadOnlyIndex::TupleSlot(slot))
    }

    /// Binding the value of a checked list or tuple index keeps the dependencies stored by its owner.
    pub(super) fn indexed_value_dependencies(&self, value: &Spanned<Expr>, place: &Path) -> Option<Vec<super::LoanId>> {
        let base = match &super::super::builtins::view_call(value).node {
            Expr::Index(base, _) => base,
            Expr::Field(base, _) if matches!(place.place.projection.last(), Some(Projection::TupleSlot(_))) => base,
            _ => return None,
        };
        let mut ty = self.checker.type_info.expr_type(base.span)?;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            ty = inner;
        }
        let list = matches!(ty, ResolvedType::Generic(name, args) if args.len() == 1
            && incan_lang::lang::types::collections::from_str(name)
                == Some(incan_lang::lang::types::collections::CollectionTypeId::List));
        if !list && ty.tuple_elements().is_none() {
            return None;
        }
        let loans = self.graph.stored_dependencies(&place.place);
        (!loans.is_empty()).then(|| loans.to_vec())
    }

    /// Index computations run before access, exactly once; projection lookup itself is not another read of the owner.
    pub(super) fn evaluate_place(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &expression.node {
            Expr::Ident(_) | Expr::SelfExpr => Ok(incoming),
            Expr::Field(..) if self.module_static(expression.span) => Ok(incoming),
            Expr::Paren(base) | Expr::Field(base, _) => self.evaluate_place(base, incoming),
            Expr::Index(base, index) => {
                let incoming = self.evaluate_place(base, incoming)?;
                self.expression(index, incoming, false)
            }
            Expr::MethodCall(..) => {
                match super::super::builtins::byte_slice_view(&self.checker.type_info, expression) {
                    Some(receiver) => self.evaluate_place(receiver, incoming),
                    None => Err(Unavailable {
                        span: expression.span,
                        reason: "unsupported place evaluation".into(),
                    }),
                }
            }
            _ => Err(Unavailable {
                span: expression.span,
                reason: "unsupported place evaluation".into(),
            }),
        }
    }

    /// A qualified static names storage directly. Its qualifier is a namespace, so evaluating it has no effect.
    fn module_static(&self, span: Span) -> bool {
        self.checker
            .type_info
            .resolved_identity(span)
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Static)
    }

    /// Evaluate a stored projection whose root is a checked returned-view call. The call creates the retained loan;
    /// field and element projections then narrow the access without pretending the call expression is stored.
    pub(super) fn projected_view_place(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Option<(Vec<usize>, Path)>, Unavailable> {
        match &expression.node {
            Expr::Paren(inner) => self.projected_view_place(inner, incoming),
            Expr::Field(..)
                if self
                    .checker
                    .type_info
                    .computed_property_access(expression.span)
                    .is_some() =>
            {
                let Some(view) = self.view_source(expression)? else {
                    return Ok(None);
                };
                self.evaluate_view_source(expression, view, incoming).map(Some)
            }
            Expr::Field(base, _) => {
                let Some((incoming, mut path)) = self.projected_view_place(base, incoming)? else {
                    return Ok(None);
                };
                path.place.projection.extend(self.stored_field_projections(expression)?);
                Ok(Some((incoming, path)))
            }
            Expr::Index(base, index) => {
                let Some((incoming, mut path)) = self.projected_view_place(base, incoming)? else {
                    return Ok(None);
                };
                let incoming = self.expression(index, incoming, false)?;
                path.place.projection.push(Projection::Element(index.span));
                Ok(Some((incoming, path)))
            }
            _ => {
                let Some(view) = self.view_source(expression)? else {
                    return Ok(None);
                };
                self.evaluate_view_source(expression, view, incoming).map(Some)
            }
        }
    }

    /// Use the checker's derive relation for transfer proofs rather than the legacy ABI adaptation heuristic.
    /// Shared references copy their address; exclusive references transfer access. Missing Copy evidence never
    /// authorizes duplication, including inside tuples and native carriers with incomplete trait metadata.
    pub(super) fn copy_value(&self, ty: &ResolvedType) -> bool {
        self.checker.input_copy_value(ty)
    }

    /// Whether a transfer of `path` takes a plain value the program may copy instead: a whole local or parameter
    /// read directly, of a type the compiler can copy, with no ownership written on its declaration. A transfer of
    /// such a value while a partial, view or reader still reads it copies it field by field instead, as a later use
    /// of its name would (derives_and_traits.md). An explicit `Owned`, `Borrowed` or `BorrowedMut` declaration is a
    /// contract the compiler never repairs with a copy.
    pub(super) fn plain_whole_value(&self, path: &Path, ty: &ResolvedType) -> bool {
        let Root::Binding(identity) = &path.place.root else {
            return false;
        };
        path.through.is_none()
            && path.place.projection.is_empty()
            && matches!(
                identity.kind,
                SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter
            )
            && !self.declared_constrained_inputs.contains(&path.place.root)
            && !self.graph.owned_locals.contains_key(identity)
            && !self.aliases.contains_key(identity)
            && !self
                .checker
                .type_info
                .protocols
                .explicit_local_modes
                .contains_key(identity)
            && !self.checker.type_holds_borrow(ty)
            && !self.checker.type_holds_native_loan(ty)
            && self.source_can_copy(ty)
    }

    /// Record each move of `place` emitted since node `first` as a transfer that a live loan of the place turns into
    /// a copy (`flow::copied_transfers`).
    pub(super) fn record_copyable_transfer(&mut self, place: &super::Place, first: usize) {
        for node in first..self.graph.nodes.len() {
            if matches!(&self.graph.nodes[node].event, Event::Access {
                place: moved,
                access: super::Access::Move,
                through: None,
            } if moved == place)
            {
                self.graph.copyable_moves.insert(node);
            }
        }
    }

    /// A statement `if` evaluates each condition on the path where the previous ones were false, and its branches,
    /// including an absent `else`, join after it. Each branch starts from the carriers as that path left them.
    pub(super) fn if_statement(&mut self, branch: &IfStmt, incoming: Vec<usize>) -> Result<Vec<usize>, Unavailable> {
        let (then_input, mut remaining, scoped_bindings) = self.condition(&branch.condition, incoming)?;
        let mut fallthrough = self.carrier_state();
        let mut ends = Vec::new();
        let mut outgoing = self.block(&branch.then_body, then_input)?;
        self.leave_pattern_bindings(&scoped_bindings);
        if !outgoing.is_empty() {
            ends.push(self.carrier_state());
        }
        for (condition, body) in &branch.elif_branches {
            self.restore_carrier_state(&fallthrough);
            let (then_input, next, scoped_bindings) = self.condition(condition, remaining)?;
            remaining = next;
            fallthrough = self.carrier_state();
            let continuing = self.block(body, then_input)?;
            self.leave_pattern_bindings(&scoped_bindings);
            if !continuing.is_empty() {
                ends.push(self.carrier_state());
            }
            outgoing.extend(continuing);
        }
        self.restore_carrier_state(&fallthrough);
        let continuing = match &branch.else_body {
            Some(body) => self.block(body, remaining)?,
            None => remaining,
        };
        if !continuing.is_empty() {
            ends.push(self.carrier_state());
        }
        outgoing.extend(continuing);
        self.join_carrier_states(&fallthrough, &ends);
        Ok(outgoing)
    }

    /// Evaluate the condition once. Only the successful path binds pattern values and retains their source loans.
    pub(super) fn condition(
        &mut self,
        condition: &Condition,
        incoming: Vec<usize>,
    ) -> Result<super::matches::ConditionEdges, Unavailable> {
        match condition {
            Condition::Expr(value) => {
                let evaluated = self.expression(value, incoming, false)?;
                Ok((evaluated.clone(), evaluated, Vec::new()))
            }
            Condition::Let { pattern, value } => self.pattern_condition(pattern, value, incoming),
        }
    }

    /// Sequence reachable statements. A return/break/continue ends its path; later statements are not successors.
    pub(super) fn block(
        &mut self,
        statements: &[Spanned<Statement>],
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        for statement in statements {
            if incoming.is_empty() {
                break;
            }
            incoming = self.statement(statement, incoming)?;
            if !matches!(statement.node, Statement::Expr(_))
                && self.checker.type_info.resolved_operator_call(statement.span).is_some()
            {
                incoming = self.static_call_effects(statement.span, incoming);
            }
        }
        Ok(incoming)
    }

    /// A returned view borrows exactly its declared source place, with the view's access; the borrow checks the
    /// source permission, so a shared input cannot back an exclusive view. Any other value is a program error.
    /// Returns the nodes after the borrow, for the elements of a tuple evaluated after it.
    pub(in crate::typechecker::ownership_contracts) fn view_return(
        &mut self,
        value: &Spanned<Expr>,
        exclusive: bool,
        source: &Place,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        // A call returning a view of exactly the declared source satisfies the relation through its result loan.
        if let Some(view) = self.view_source(value)? {
            let (incoming, path) = self.evaluate_view_source(value, view, incoming)?;
            if path.place != *source {
                self.view_errors.push(view_error(
                    "A returned view must return its declared source place; this call returns a view of a \
                     different place",
                    value.span,
                ));
                return Ok(incoming);
            }
            let loan = self.call_loan(path, exclusive, exclusive, value.span);
            return Ok(self.event(incoming, Event::Borrow(loan), value.span));
        }
        match self.optional_place(value)? {
            Some(path) if path.place == *source => {
                let incoming = self.evaluate_place(value, incoming)?;
                let loan = self.call_loan(path, exclusive, exclusive, value.span);
                Ok(self.event(incoming, Event::Borrow(loan), value.span))
            }
            Some(_) => {
                self.view_errors.push(view_error(
                    "A returned view must return its declared source place; this returns a different place",
                    value.span,
                ));
                self.expression(value, incoming, true)
            }
            None => {
                self.view_errors.push(view_error(
                    "A returned view cannot borrow a value created in this body; return its declared source place",
                    value.span,
                ));
                self.expression(value, incoming, true)
            }
        }
    }

    /// Prove a top-level owned return against its declared source dependency. Native lifetime-bearing values and
    /// another source-dependent owned call must retain that exact source. An otherwise independent computation may
    /// still publish the conservative declared dependency after its ordinary value evaluation completes.
    pub(in crate::typechecker::ownership_contracts) fn owned_return(
        &mut self,
        value: &Spanned<Expr>,
        source: &Place,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let retained = match self.retained_result(value, incoming.clone(), true)? {
            Some(result) => Some(result),
            None => self.stored_result(value, incoming.clone())?,
        };
        if let Some(result) = retained {
            self.reader_return_sources(value, &result.loans, Some(source));
            return Ok(result.incoming);
        }
        if self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(super::retained_results::holds_lazy_reader)
        {
            let result = self.evaluate_input_value(value, incoming, true)?;
            self.reader_return_sources(value, &result.loans, Some(source));
            return Ok(result.incoming);
        }
        let native = self
            .native_result_relation(value)?
            .filter(|relation| !relation.sources.is_empty());
        let generic = self.generic_result_slot(value);
        let (incoming, dependencies) = match (native, generic) {
            (Some(relation), _) => {
                let (outgoing, loans) = self.evaluate_native_result(value, &relation, incoming)?;
                (outgoing, Some(loans))
            }
            (None, Some(slot)) => {
                let result = self.evaluate_generic_result(value, slot, incoming)?;
                (result.incoming, Some(result.loans))
            }
            (None, None) => (incoming, None),
        };
        if let Some(loans) = dependencies {
            if loans.is_empty()
                || loans
                    .iter()
                    .any(|loan| self.graph.loans.get(loan.0).is_none_or(|loan| loan.source != *source))
            {
                return Err(Unavailable {
                    span: value.span,
                    reason: "owned result does not retain exactly its declared source".into(),
                });
            }
            return Ok(incoming);
        }
        if let Some(relation) = self.owned_relation(value)? {
            let (incoming, path) = self.evaluate_view_call(value, relation, incoming)?;
            if path.place != *source {
                return Err(Unavailable {
                    span: value.span,
                    reason: "owned result call retains a different source".into(),
                });
            }
            return Ok(incoming);
        }
        self.expression(value, incoming, true)
    }

    /// Distinguish stored sources from fresh computed values without swallowing missing checked projection facts.
    pub(super) fn optional_place(&mut self, expression: &Spanned<Expr>) -> Result<Option<Path>, Unavailable> {
        if self
            .checker
            .type_info
            .computed_property_access(expression.span)
            .is_some()
            || super::call_results::call_result_projection(&self.checker.type_info, expression).is_some()
            || super::call_results::retained_computed_index(&self.checker.type_info, expression)
        {
            return Ok(None);
        }
        let mut root = expression;
        let mut projected = false;
        loop {
            if self.checker.type_info.immutable_ownership_value(root) {
                return Ok(None);
            }
            if matches!(root.node, Expr::Field(..)) && self.module_static(root.span) {
                return self.place(expression).map(Some);
            }
            match &root.node {
                Expr::Field(_, _) if self.fresh_newtype_slot(root).is_some() => return Ok(None),
                Expr::Paren(base) => root = base,
                Expr::Field(base, _) | Expr::Index(base, _) => {
                    projected = true;
                    root = base;
                }
                Expr::Ident(_) | Expr::SelfExpr => return self.place(expression).map(Some),
                Expr::MethodCall(..) => {
                    let Some(receiver) = super::super::builtins::byte_slice_view(&self.checker.type_info, root) else {
                        break;
                    };
                    root = receiver;
                }
                _ => break,
            }
        }
        // Continue evaluating a computed value for place diagnostics when the executable proof cannot yet
        // authenticate its shape.
        if projected && !self.prospective {
            match self.place(expression) {
                Ok(path) => return Ok(Some(path)),
                Err(stop) => self.require_source_profile(stop)?,
            }
        }
        Ok(None)
    }
}
