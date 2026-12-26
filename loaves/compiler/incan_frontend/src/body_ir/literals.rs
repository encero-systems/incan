//! Lowering for literal and aggregate forms: lists, dicts, f-strings, slices, `?`, constructors, surface exprs.
//! By-value scalar and text entries are captured at their evaluation point before subsequent entries can mutate global
//! storage. List spreads capture their source contents before subsequent entries can mutate them; ordinary collection
//! handles retain their borrowing rules.

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_lang::lang::surface::scoped_dsl;
use incan_lang::lang::surface::set_methods::SetMethodId;

use super::args::fixed_elements;
use super::primitives::{RANGE_UNIT_STEP, result_error_type, result_type_parts};
use super::refusals::surface_expr_label;
use super::{
    AbiV0RuntimeRequirement, BodyBuilder, CollectionTypeId, IncanPrimitiveType, IncanType, KeywordId,
    SurfaceFeatureKey, ast, bir, hir_span,
};

impl<'type_info, 'source> BodyBuilder<'type_info, 'source> {
    /// Lower a list literal, including spread entries, into a [`bir::AggregateKind::List`] aggregate.
    ///
    /// Elements are lowered in written source order, so a spread source's evaluation is interleaved with the fixed
    /// elements around it exactly as written. Each source is captured into an owned temporary using its checked
    /// ownership fact before later entries run. A spread contributes one [`bir::ArgumentElement::Spread`] whose
    /// length is a runtime fact; surrounding fixed elements keep their positions relative to it.
    /// Metadata-selected native element adjustments execute before a contextually typed native list is assembled.
    pub(super) fn lower_list_literal(
        &mut self,
        entries: &[ast::ListEntry],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let mut elements = Vec::with_capacity(entries.len());
        for entry in entries {
            match entry {
                ast::ListEntry::Element(item) => {
                    let value = match self.lower_adjusted_argument(item, scope, out) {
                        Some(Ok(value)) => value,
                        Some(Err(reason)) => self.unsupported_operand(reason, scope, hir_span(item.span), out),
                        None => self.lower_expr_to_operand(item, scope, out),
                    };
                    let value = if self.aggregate_holds_borrow(span, 0) {
                        value
                    } else {
                        self.retain_evaluated_value_read(item, value, scope, out)
                    };
                    elements.push(bir::ArgumentElement::One(value));
                }
                ast::ListEntry::Spread(source) => {
                    let operand = self.lower_expr_to_operand(source, scope, out);
                    let ty = self.resolve_ty(source.span);
                    let operand =
                        self.push_assign_temp(bir::Rvalue::Use(operand), ty, scope, hir_span(source.span), out);
                    elements.push(bir::ArgumentElement::Spread(bir::SpreadElement {
                        source: operand,
                        kind: bir::SpreadKind::Sequence,
                    }));
                }
            }
        }
        let retain_references = self
            .input_body
            .as_ref()
            .ok()
            .and_then(|proof| proof.as_ref())
            .is_some_and(|proof| proof.dependent_value(span));
        let ty = if retain_references {
            self.retained_reference_list_type(entries)
                .unwrap_or_else(|| self.retained_list_type(&self.resolve_ty(span), &elements, true))
        } else {
            self.retained_list_type(&self.resolve_ty(span), &elements, false)
        };
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        self.push_assign_temp(
            bir::Rvalue::Aggregate(bir::AggregateKind::List, elements),
            ty,
            scope,
            hir_span_value,
            out,
        )
    }

    /// Whether the aggregate at `span` holds a borrow at `position` (RFC 164): the element is the borrow itself, so a
    /// borrowed scalar is not read through its reference into it.
    fn aggregate_holds_borrow(&self, span: ast::Span, position: usize) -> bool {
        let ty = self.resolve_ty(span);
        let element = match &ty {
            IncanType::Tuple(items) => items.get(position),
            other => other.collection().and_then(|(_, arguments)| arguments.first()),
        };
        matches!(element, Some(IncanType::Ref(_) | IncanType::RefMut(_)))
    }

    /// Lower one spread source into a [`bir::ArgumentElement::Spread`].
    ///
    /// The source is read through the ordinary ownership path, so a spliced source carries the same
    /// [`bir::OwnershipFact`]/last-use discipline as any other read. That fact is recorded on the spread itself
    /// rather than inferred from the surrounding aggregate or call, because a spliced source is consumed
    /// differently from a single element: its contents are distributed into the surrounding list.
    pub(super) fn lower_spread_element(
        &mut self,
        source: &ast::Spanned<ast::Expr>,
        kind: bir::SpreadKind,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::ArgumentElement {
        let operand = self.lower_expr_to_operand(source, scope, out);
        bir::ArgumentElement::Spread(bir::SpreadElement { source: operand, kind })
    }

    /// Lower a tuple or set literal to a [`bir::Rvalue::Aggregate`], recording an
    /// [`AbiV0RuntimeRequirement::Allocator`] requirement for lists and sets specifically (list/set construction
    /// always allocates; tuples do not). Deferred owner reads stay reserved across later nested entries, as they do
    /// across nested call arguments, so a later entry cannot move storage an earlier entry still reads.
    pub(super) fn lower_aggregate(
        &mut self,
        kind: bir::AggregateKind,
        items: &[ast::Spanned<ast::Expr>],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let mut operands = Vec::with_capacity(items.len());
        for (position, item) in items.iter().enumerate() {
            let value = self.lower_expr_to_operand(item, scope, out);
            let value = if self.aggregate_holds_borrow(span, position) {
                value
            } else {
                self.retain_evaluated_value_read(item, value, scope, out)
            };
            operands.push(value);
        }
        let ty = self.resolve_ty(span);
        if matches!(kind, bir::AggregateKind::List | bir::AggregateKind::Set) {
            self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        }
        self.push_assign_temp(
            bir::Rvalue::Aggregate(kind, fixed_elements(operands)),
            ty,
            scope,
            hir_span_value,
            out,
        )
    }

    /// Retain a canonical set conversion as a set aggregate splicing one checked iterable operand.
    ///
    /// The constructor identity has already been checked by the caller. A sequence spread expresses the element
    /// conversion without inventing a named function target; the source keeps its ordinary ownership fact. A frozen
    /// or generator source retains its proven element even when legacy leaves the constructor result unresolved. A
    /// dictionary, whose walked items are its keys, a frozen collection and a native source collect through the loop
    /// a `for` runs.
    pub(super) fn lower_set_constructor_source(
        &mut self,
        source: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        // A dictionary's walked items are its keys, which a sequence spread of the dictionary does not express, and
        // a frozen collection's items convert to owned items (a tuple field by field) as a loop over it reads them.
        let mut walked = self.resolve_ty(source.span);
        while let IncanType::Ref(inner) | IncanType::RefMut(inner) = walked {
            walked = *inner;
        }
        let walked_items = matches!(
            walked.collection(),
            Some((
                CollectionTypeId::Dict
                    | CollectionTypeId::FrozenDict
                    | CollectionTypeId::FrozenList
                    | CollectionTypeId::FrozenSet,
                _
            ))
        );
        if walked_items || self.native_iteration_item_type(source.span).is_some() {
            return self.lower_collecting_constructor(CollectionTypeId::Set, source, span, scope, out);
        }
        let element = self.lower_spread_element(source, bir::SpreadKind::Sequence, scope, out);
        let checked = self.resolve_ty(span);
        let ty = self.retain_set_constructor_type(checked, &element, span);
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        self.push_assign_temp(
            bir::Rvalue::Aggregate(bir::AggregateKind::Set, vec![element]),
            ty,
            scope,
            hir_span(span),
            out,
        )
    }

    /// Retain a canonical `list(source)` conversion as the loop it is: an empty list that receives each item a `for`
    /// loop over `source` yields, in order.
    ///
    /// The checker types the constructor's element from exactly that iteration rule, so lists, text, frozen
    /// collections, dictionaries (their keys) and generators all convert through the one iteration primitive a `for`
    /// statement and a comprehension use, rather than through per-source helpers. Each item moves into the list.
    pub(super) fn lower_list_constructor_source(
        &mut self,
        source: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        self.lower_collecting_constructor(CollectionTypeId::List, source, span, scope, out)
    }

    /// Lower `list(source)` or a native-source `set(source)` as an empty collection that receives each polled item.
    ///
    /// A native iterator may lend its items (a map's `keys()` yields `Borrowed[str]`), while the checked collection
    /// owns its elements. The loop item keeps the type the checked poll produces, and the append or insert takes its
    /// owned element from it as any owned argument does.
    fn lower_collecting_constructor(
        &mut self,
        constructor: CollectionTypeId,
        source: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let ty = self.resolve_ty(span);
        self.lower_collecting_into(constructor, ty, source, span, scope, out)
    }

    /// Collect each item a `for` loop over `source` yields into a new collection of type `ty`, and return it.
    ///
    /// The loop is the one a `list(source)` or `set(source)` conversion lowers to, so a builtin that reads the walked
    /// items as a list, such as `sorted(source)`, collects them the same way. Refuses a `ty` that is not a collection
    /// of `constructor` with one element type.
    pub(super) fn lower_collecting_into(
        &mut self,
        constructor: CollectionTypeId,
        ty: IncanType,
        source: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let written = if constructor == CollectionTypeId::Set {
            "set"
        } else {
            "list"
        };
        let Some([element_ty]) = ty.collection_arguments(constructor) else {
            return self.unsupported_operand(
                format!("{written} constructor without a checked element type"),
                scope,
                hir_span_value,
                out,
            );
        };
        let item_ty = self
            .native_iteration_item_type(source.span)
            .unwrap_or_else(|| element_ty.clone());
        let (owner, aggregate, member, method, synthesized) = if constructor == CollectionTypeId::Set {
            (
                "Set",
                bir::AggregateKind::Set,
                "add",
                BuiltinMethodId::Set(SetMethodId::Add),
                "insert",
            )
        } else {
            (
                "List",
                bir::AggregateKind::List,
                "append",
                BuiltinMethodId::List(ListMethodId::Append),
                "push",
            )
        };
        let collection_local = self.new_temp(ty.clone(), scope, hir_span_value);
        out.push(bir::Statement {
            kind: bir::StatementKind::Assign {
                place: bir::Place::from_local(collection_local),
                rvalue: bir::Rvalue::Aggregate(aggregate, Vec::new()),
            },
            span: hir_span_value,
        });
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        let loop_scope = self.new_scope(Some(scope), hir_span_value);
        let item_local = self.new_temp(item_ty.clone(), loop_scope, hir_span_value);
        self.lower_general_iteration(
            source,
            item_local,
            scope,
            loop_scope,
            hir_span_value,
            out,
            move |builder, loop_scope, body_stmts| {
                let item = builder.temp_operand(item_local, &item_ty);
                body_stmts.push(bir::Statement {
                    kind: bir::StatementKind::Call {
                        destination: None,
                        callee: bir::Callee::Method(bir::MethodTarget {
                            native_trait_delegation: None,
                            canonical: Some(crate::symbols::canonical_builtin_member_identity(owner, member)),
                            operation: Some(bir::ReflectionOperation::Builtin(method)),
                            ..bir::MethodTarget::synthesized(synthesized)
                        }),
                        args: fixed_elements(vec![
                            bir::Operand::place(
                                bir::Place::from_local(collection_local),
                                bir::OwnershipFact::MutBorrow,
                                false,
                            ),
                            item,
                        ]),
                        may_panic: false,
                    },
                    span: hir_span_value,
                });
                builder.insert_scope_drops(body_stmts, loop_scope);
            },
        );
        self.temp_operand(collection_local, &ty)
    }

    /// The item type a native source's checked poll produces, when the source iterates through native hooks.
    fn native_iteration_item_type(&self, source: ast::Span) -> Option<IncanType> {
        let returned = &self
            .type_info
            .rust
            .iteration_hooks
            .get(&source)?
            .next
            .storage
            .as_ref()?
            .return_type;
        match returned.collection_arguments(CollectionTypeId::Option)? {
            [item] => Some(item.clone()),
            _ => None,
        }
    }

    /// Retain a canonical `dict(source)` conversion of a dictionary as a dictionary literal holding one `**source`
    /// spread, so the copy takes every entry of the source in its order, exactly as `{**source}` does.
    ///
    /// Other sources, such as a list of pairs, have no retained representation yet and stay refused by name.
    pub(super) fn lower_dict_constructor_source(
        &mut self,
        source: &ast::Spanned<ast::Expr>,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        if self
            .resolve_ty(source.span)
            .collection_arguments(CollectionTypeId::Dict)
            .is_none()
        {
            return self.unsupported_operand(
                "dict constructor from a non-dict source".to_string(),
                scope,
                hir_span_value,
                out,
            );
        }
        let bir::ArgumentElement::Spread(spread) =
            self.lower_spread_element(source, bir::SpreadKind::Mapping, scope, out)
        else {
            return self.unsupported_operand("dict constructor source".to_string(), scope, hir_span_value, out);
        };
        let ty = self.resolve_ty(span);
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        self.push_assign_temp(
            bir::Rvalue::Dict(vec![bir::DictEntry::Spread(spread)]),
            ty,
            scope,
            hir_span_value,
            out,
        )
    }

    /// Lower `start..end` / `start..=end` used as a **value** into a [`bir::AggregateKind::Range`] aggregate.
    ///
    /// Source ranges retain their four operands in [`bir::AggregateKind::RANGE_FIELDS`] order: bounds evaluated once in
    /// written order, then unit step and inclusivity. A checker-selected native argument instead uses its retained
    /// canonical constructor and ordered slots; this boundary performs no native lookup or inference.
    ///
    /// The source aggregate records no runtime requirement because four scalars allocate nothing and call nothing, as
    /// with [`bir::AggregateKind::Tuple`].
    pub(super) fn lower_range_value(
        &mut self,
        start: &ast::Spanned<ast::Expr>,
        end: &ast::Spanned<ast::Expr>,
        inclusive: bool,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        if let Some(owner) = self.type_info.body_ir_native_constructor_identity(span) {
            let name = owner.declaration_name.clone();
            let arguments = [
                ast::CallArg::Positional(start.clone()),
                ast::CallArg::Positional(end.clone()),
            ];
            return self.lower_nominal_construction(&name, &arguments, span, span, scope, out);
        }
        let start_operand = self.lower_expr_to_operand(start, scope, out);
        let start_operand = self.retain_evaluated_value_read(start, start_operand, scope, out);
        let end_operand = self.lower_expr_to_operand(end, scope, out);
        let elements = fixed_elements(vec![
            start_operand,
            end_operand,
            bir::Operand::Constant(bir::Constant::Int(RANGE_UNIT_STEP)),
            bir::Operand::Constant(bir::Constant::Bool(inclusive)),
        ]);
        let ty = self.resolve_ty(span);
        self.push_assign_temp(
            bir::Rvalue::Aggregate(bir::AggregateKind::Range, elements),
            ty,
            scope,
            hir_span_value,
            out,
        )
    }

    /// Lower a dict literal `{k: v, ...}` to a [`bir::Rvalue::Dict`], one entry per source entry, in written order.
    ///
    /// Keys and values are lowered in written order, key before value, because both are arbitrary expressions
    /// whose evaluation order is source-observable. A `**source` spread contributes one
    /// [`bir::DictEntry::Spread`] in written position; entries take effect in order and a later entry overwrites an
    /// earlier one with the same key, which is what makes `{**base, "x": 1}` well defined.
    pub(super) fn lower_dict(
        &mut self,
        entries: &[ast::DictEntry],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let mut lowered = Vec::with_capacity(entries.len());
        for entry in entries {
            match entry {
                ast::DictEntry::Pair(key, value) => {
                    let key_operand = self.lower_expr_to_operand(key, scope, out);
                    let key_operand = self.retain_evaluated_value_read(key, key_operand, scope, out);
                    let value_operand = self.lower_expr_to_operand(value, scope, out);
                    let value_operand = self.retain_evaluated_value_read(value, value_operand, scope, out);
                    lowered.push(bir::DictEntry::Pair(key_operand, Box::new(value_operand)));
                }
                ast::DictEntry::Spread(source) => {
                    // Reuse the shared spread lowering so the two construction sites cannot drift.
                    let bir::ArgumentElement::Spread(spread) =
                        self.lower_spread_element(source, bir::SpreadKind::Mapping, scope, out)
                    else {
                        return self.unsupported_operand("dict spread entry".to_string(), scope, hir_span_value, out);
                    };
                    lowered.push(bir::DictEntry::Spread(spread));
                }
            }
        }
        let ty = self.resolve_ty(span);
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        self.push_assign_temp(bir::Rvalue::Dict(lowered), ty, scope, hir_span_value, out)
    }

    /// Lower each interpolation to an immediate [`bir::Rvalue::Format`] before evaluating the next expression.
    /// Its exact checked place is observed only until that statement completes, so no snapshot or static loan
    /// crosses a later interpolation's mutation. Each continuation consumes the preceding result temporary,
    /// allowing lowering to append into its existing owner. A displayed value
    /// whose checked type is a type parameter keeps that fact as [`bir::FormatStyle::TypeParameterDisplay`] before
    /// specialization replaces its type with a concrete carrier, because the generic display contract can differ from
    /// that carrier's direct adapter.
    ///
    /// Record allocator and formatting runtime requirements unconditionally: constructing the formatted string
    /// allocates and invokes the formatting operation.
    pub(super) fn lower_fstring(
        &mut self,
        parts: &[ast::FStringPart],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(span);
        let mut ir_parts = Vec::new();
        let mut result = None;
        for part in parts {
            match part {
                ast::FStringPart::Literal(s) => ir_parts.push(bir::FormatPart::Literal(s.clone())),
                ast::FStringPart::Expr { expr, format } => {
                    let mut operand = self.lower_expr_to_operand(expr, scope, out);
                    if let bir::Operand::Place(read) = &mut operand
                        && read.fact == bir::OwnershipFact::Clone
                    {
                        read.fact = bir::OwnershipFact::Borrow;
                    }
                    let operand = if matches!(format, ast::FStringFormat::Display) {
                        self.lower_selected_display_operand(expr.span, operand, scope, out)
                    } else {
                        operand
                    };
                    let style = match format {
                        ast::FStringFormat::Display if matches!(self.resolve_ty(expr.span), IncanType::TypeVar(_)) => {
                            bir::FormatStyle::TypeParameterDisplay
                        }
                        ast::FStringFormat::Display => bir::FormatStyle::Display,
                        ast::FStringFormat::Debug => bir::FormatStyle::Debug,
                        ast::FStringFormat::Unsupported(_) => bir::FormatStyle::Display,
                    };
                    ir_parts.push(bir::FormatPart::Expr {
                        operand: Box::new(operand),
                        style,
                    });
                    let value = self.push_assign_temp(
                        bir::Rvalue::Format(std::mem::take(&mut ir_parts)),
                        self.resolve_ty(span),
                        scope,
                        hir_span_value,
                        out,
                    );
                    result = Some(value.clone());
                    ir_parts.push(bir::FormatPart::Expr {
                        operand: Box::new(value),
                        style: bir::FormatStyle::Display,
                    });
                }
            }
        }
        self.record_runtime_requirement(AbiV0RuntimeRequirement::RuntimeHelper("fstring".to_string()));
        self.record_runtime_requirement(AbiV0RuntimeRequirement::Allocator);
        if ir_parts.len() == 1
            && let Some(result) = result
        {
            return result;
        }
        let ty = self.resolve_ty(span);
        self.push_assign_temp(bir::Rvalue::Format(ir_parts), ty, scope, hir_span_value, out)
    }

    /// Lower `base[start:end:step]` through its checked native call or a builtin [`bir::PlaceElem::Slice`] projection.
    /// Native targets and dereference steps come only from the checker. Both routes retain independently optional
    /// parts and evaluate in written order: the sliced value, then the start, end and step, as `Expr::Index` evaluates
    /// the indexed value before the index in [`Self::lower_expr_to_operand`] (#3886).
    pub(super) fn lower_slice(
        &mut self,
        base: &ast::Spanned<ast::Expr>,
        slice: &ast::SliceExpr,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        if let Some(call) = self.type_info.rust.checked_calls.get(&span).cloned() {
            return self.lower_checked_slice(base, slice, &call, span, scope, out);
        }
        let mut place = self.lower_expr_to_place(base, scope, out);
        let start = slice.start.as_ref().map(|e| {
            let value = self.lower_expr_to_operand(e, scope, out);
            Box::new(self.retain_evaluated_value_read(e, value, scope, out))
        });
        let end = slice.end.as_ref().map(|e| {
            let value = self.lower_expr_to_operand(e, scope, out);
            Box::new(self.retain_evaluated_value_read(e, value, scope, out))
        });
        let step = slice.step.as_ref().map(|e| {
            let value = self.lower_expr_to_operand(e, scope, out);
            Box::new(self.retain_evaluated_value_read(e, value, scope, out))
        });
        place.projection.push(bir::PlaceElem::Slice { start, end, step });
        let ty = self.resolve_ty(span);
        let (fact, last_use) = self.ownership_fact_for_place(&place, &ty);
        bir::Operand::place(place, fact, last_use)
    }

    /// Materialize a checked native slice as its already selected call. The borrowed receiver, which follows only
    /// checked adjustment calls, is evaluated first, then the parts in written order with typed absent endpoints.
    fn lower_checked_slice(
        &mut self,
        base: &ast::Spanned<ast::Expr>,
        slice: &ast::SliceExpr,
        call: &crate::typechecker::RustCheckedCall,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let mut receiver = match self.lower_native_adjustment_value(base, &call.receiver_adjustments, scope, out) {
            Ok(value) => value,
            Err(reason) => return self.unsupported_operand(reason, scope, hir_span(span), out),
        };
        if let bir::Operand::Place(read) = &mut receiver {
            self.retain_argument_borrow(read, false);
        }
        let option_int = IncanType::builtin_collection(
            CollectionTypeId::Option,
            vec![IncanType::Primitive(IncanPrimitiveType::Int)],
        );
        let mut parts = Vec::new();
        for part in [&slice.start, &slice.end, &slice.step] {
            let value = match part {
                Some(expression) => {
                    let payload = self.lower_expr_to_operand(expression, scope, out);
                    let payload = self.retain_evaluated_value_read(expression, payload, scope, out);
                    bir::Rvalue::Aggregate(bir::AggregateKind::OptionSome, fixed_elements(vec![payload]))
                }
                None => bir::Rvalue::Use(bir::Operand::Constant(bir::Constant::None)),
            };
            parts.push(self.push_assign_temp(value, option_int.clone(), scope, hir_span(span), out));
        }
        let mut arguments = vec![bir::ArgumentElement::One(receiver)];
        arguments.extend(parts.into_iter().map(bir::ArgumentElement::One));
        self.emit_checked_rust_call(
            call,
            arguments,
            bir::ArgumentBinding::resolved_positional(4),
            span,
            scope,
            out,
        )
        .unwrap_or_else(|| {
            self.unsupported_operand(
                "native slice without checked storage".to_string(),
                scope,
                hir_span(span),
                out,
            )
        })
    }

    /// Materialize a checked native index, `container[index]` on a Rust container, as its already selected call to
    /// the container's `Index` impl (#2977). The borrowed container is evaluated before the index, as a built-in index
    /// is (#3886); the call returns the element as a copy the container keeps.
    pub(super) fn lower_checked_native_index(
        &mut self,
        base: &ast::Spanned<ast::Expr>,
        index: &ast::Spanned<ast::Expr>,
        call: &crate::typechecker::RustCheckedCall,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let mut receiver = match self.lower_native_adjustment_value(base, &call.receiver_adjustments, scope, out) {
            Ok(value) => value,
            Err(reason) => return self.unsupported_operand(reason, scope, hir_span(span), out),
        };
        if let bir::Operand::Place(read) = &mut receiver {
            self.retain_argument_borrow(read, false);
        }
        let selected = self.lower_expr_to_operand(index, scope, out);
        let selected = self.retain_evaluated_value_read(index, selected, scope, out);
        let arguments = vec![bir::ArgumentElement::One(receiver), bir::ArgumentElement::One(selected)];
        self.emit_checked_rust_call(
            call,
            arguments,
            bir::ArgumentBinding::resolved_positional(2),
            span,
            scope,
            out,
        )
        .unwrap_or_else(|| {
            self.unsupported_operand(
                "native index without checked storage".to_string(),
                scope,
                hir_span(span),
                out,
            )
        })
    }

    /// Lower `expr?` (`ast::Expr::Try`) into a single [`bir::StatementKind::TryPropagate`] primitive rather than
    /// decomposing it into explicit `is_err`/`unwrap`-shaped calls -- see that variant's own docs for the full
    /// rationale (it mirrors the same #653-criterion-3 compiler-owned-primitive treatment as
    /// [`bir::Callee::Helper`], standing in for what the existing Rust-emission backend defers entirely to Rust's
    /// native `?` operator).
    pub(super) fn lower_try(
        &mut self,
        inner: &ast::Spanned<ast::Expr>,
        outer_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let operand_result_type = self.resolve_ty(inner.span);
        let operand = self.lower_expr_to_operand(inner, scope, out);
        // A success-carried view's `?` propagates the carrier's error and continues on the call's substituted place;
        // the carrier's own reference is moved out and never read. An error-carried view would leave through `?`.
        if let Some((place, access, payload)) = self.carried_view_of(inner) {
            if payload != 0 {
                return self.unsupported_operand(
                    "`?` on a call whose error carries a view".to_string(),
                    scope,
                    hir_span(outer_span),
                    out,
                );
            }
            let carrier = super::returned_views::reference_carrier(operand_result_type, access, payload);
            self.emit_try(operand, carrier, outer_span, scope, out);
            return bir::Operand::place(place, super::returned_views::view_fact(access), false);
        }
        self.emit_try(operand, operand_result_type, outer_span, scope, out)
    }

    /// Propagate one evaluated Result using the enclosing declaration's checked error contract. Awaited async
    /// calls enter here after suspension, so their future storage never crosses the Result boundary.
    pub(super) fn emit_try(
        &mut self,
        operand: bir::Operand,
        operand_result_type: IncanType,
        outer_span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        let hir_span_value = hir_span(outer_span);
        let error_routing = match (
            result_error_type(&operand_result_type),
            result_error_type(&self.owner_return_type),
        ) {
            (Some(source_error_type), Some(destination_error_type)) if source_error_type == destination_error_type => {
                bir::TryErrorRouting::SameType {
                    error_type: source_error_type.clone(),
                }
            }
            (Some(source_error_type), Some(destination_error_type)) => bir::TryErrorRouting::ConversionRequired {
                source_error_type: source_error_type.clone(),
                destination_error_type: destination_error_type.clone(),
            },
            _ => bir::TryErrorRouting::Unresolved,
        };
        // The checked Result already fixes the success type, including when the outer expression has no separate type
        // entry.
        let ty = match result_type_parts(&operand_result_type) {
            Some((ok_type, _)) => ok_type.clone(),
            None => self.resolve_ty(outer_span),
        };
        let destination = self.new_temp(ty.clone(), scope, hir_span_value);
        out.push(bir::Statement {
            kind: bir::StatementKind::TryPropagate {
                destination: bir::Place::from_local(destination),
                operand,
                error_routing,
            },
            span: hir_span_value,
        });
        self.temp_operand(destination, &ty)
    }

    /// Lower an `ast::Expr::Constructor` node by delegating to [`Self::lower_nominal_construction`].
    ///
    /// No stage of the current pipeline produces this AST variant: `P(x=1, y=2)` parses as an `ast::Expr::Call` whose
    /// callee is a bare identifier, and `lower_call` recognizes the construction from the typechecker's recorded field
    /// binding. The arm is kept because the variant is still part of the AST contract, and it delegates rather than
    /// duplicating the lowering so a future producer cannot reach a second, divergent construction path.
    pub(super) fn lower_constructor(
        &mut self,
        name: &str,
        args: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        self.lower_nominal_construction(name, args, span, span, scope, out)
    }

    // ---- Async surface (#1164) ----

    /// Lower an `ast::Expr::Surface` node, accepting only the async pair this issue owns.
    ///
    /// Dispatch is on the surface **key**, not the payload shape. `SurfaceExprPayload::PrefixUnary` is generic over
    /// any prefix soft keyword and `await` merely happens to be the only one registered today, so matching the
    /// payload alone would silently accept a future prefix keyword as an await. The typechecker
    /// (`check_expr/mod.rs`) dispatches on the key/payload pair for exactly this reason.
    ///
    /// Every other payload -- the scoped-DSL surface nodes -- keeps its existing named refusal. Those reach this
    /// module only when a caller skips the desugar pass the legacy pipeline runs first, and they belong to the Body
    /// IR input-contract issue, not to this one.
    pub(super) fn lower_surface_expr(
        &mut self,
        surface: &ast::SurfaceExpr,
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        match (&surface.key, &surface.payload) {
            (SurfaceFeatureKey::SoftKeyword(KeywordId::Await), ast::SurfaceExprPayload::PrefixUnary(awaited)) => {
                self.lower_await(awaited, span, scope, out)
            }
            (key, ast::SurfaceExprPayload::RaceFor(race)) if key.is_scoped_dsl(scoped_dsl::STD_ASYNC_RACE_FOR) => {
                self.lower_race_for(race, span, scope, out)
            }
            (_, payload) => self.unsupported_operand(surface_expr_label(payload), scope, hir_span(span), out),
        }
    }
}
