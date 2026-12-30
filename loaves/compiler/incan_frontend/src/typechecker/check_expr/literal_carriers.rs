//! Retain checker-settled intrinsic carrier types at source literal spans.
//!
//! Bindings and peer collection members may settle a constructor after its first check. Body IR reads each
//! expression's own type, so that proof must reach the constructor and its literal descendants before lowering.

use crate::ast::{CallArg, DictEntry, Expr, ListEntry, Literal, Span, Spanned};
use crate::symbols::ResolvedType;
use crate::typechecker::helpers::collection_type_id;
use incan_lang::lang::surface::constructors::{self, ConstructorId};
use incan_lang::lang::types::collections::CollectionTypeId;

use super::{TypeChecker, fill_open_result_parts};

impl TypeChecker {
    /// Retain a whole-carrier observation of an exact empty Option local. Delay completion until the body's final
    /// settlement so a later write or typed use still supplies its real payload rather than an early bottom type.
    pub(in crate::typechecker::check_expr) fn note_uninhabited_option_observation(
        &mut self,
        value: &Spanned<Expr>,
        ty: &ResolvedType,
    ) {
        if ty.option_inner_type().is_none() {
            return;
        }
        if let Expr::Paren(inner) = &value.node {
            self.note_uninhabited_option_observation(inner, ty);
        } else if matches!(value.node, Expr::Ident(_))
            && self.type_info.resolved_identity(value.span).is_some_and(|identity| {
                self.type_info
                    .expressions
                    .body_ir_empty_collection_requirements
                    .contains_key(identity)
            })
        {
            self.candidate_set_write(|checker| &mut checker.uninhabited_option_observations, &value.span);
            self.uninhabited_option_observations.insert(value.span);
        }
    }

    /// Retain compatible open Option/Result parts and empty list elements of checked source literals from the type
    /// settled by their binding or peers. Concrete leaves, arbitrary calls, identifiers and spreads remain untouched.
    pub(in crate::typechecker) fn retain_literal_carrier_types(
        &mut self,
        value: &Spanned<Expr>,
        settled: &ResolvedType,
    ) {
        // ---- Context: compiler-selected source carriers only ----
        if self.retain_list_repeat_context(value, settled) {
            return;
        }
        let constructor = self.literal_carrier_constructor(value);
        let empty_collection = self.is_empty_collection_constructor(value);
        if constructor.is_none()
            && !empty_collection
            && !matches!(
                value.node,
                Expr::List(_)
                    | Expr::Dict(_)
                    | Expr::Set(_)
                    | Expr::Tuple(_)
                    | Expr::Paren(_)
                    | Expr::Literal(Literal::None)
            )
        {
            return;
        }

        // ---- Storage: fill open parts while preserving concrete checked leaves ----
        let Some(mut checked) = self.body_ir_checked_value_type(value.span).cloned() else {
            return;
        };
        Self::refine_empty_collection_member(&mut checked, settled, &value.node);
        let uninhabited = empty_collection || self.observation_holes_are_uninhabited(value);
        fill_open_result_parts(&mut checked, settled, uninhabited);
        // Compared after the fill: filling a hole keeps compatibility, and an open `None` filled as the unit value
        // (`Ok(None)` settled as a `Result[None, E]`) becomes compatible only then.
        if !self.types_compatible(&checked, settled) {
            return;
        }
        if self.body_ir_checked_value_type(value.span) != Some(&checked) {
            self.retain_body_ir_value_type(value.span, checked.clone());
            self.record_expr_type(value.span, checked.clone());
        }

        // ---- Descendants: each slot takes the enclosing carrier's checked type ----
        // Each child takes the corresponding part of this literal's checked storage type, never a spelling-based
        // reconstruction or the type of an unrelated use of the value.
        self.visit_literal_carrier_children(value, &checked, constructor, None, |checker, child, ty, _| {
            checker.record_settled_branch_values(child, ty);
        });
    }

    /// Visit each carrier slot once; immediate retention and lexical factory projections share this storage policy.
    fn visit_literal_carrier_children<'v, 't>(
        &mut self,
        value: &'v Spanned<Expr>,
        ty: &'t ResolvedType,
        constructor: Option<ConstructorId>,
        repeat: Option<&'v Spanned<Expr>>,
        mut visit: impl FnMut(&mut Self, &'v Spanned<Expr>, &'t ResolvedType, Option<usize>),
    ) {
        match (&value.node, ty) {
            (Expr::Paren(inner), _) => visit(self, inner, ty, None),
            (Expr::List(entries), ResolvedType::Generic(name, args))
                if collection_type_id(name) == Some(CollectionTypeId::List) && args.len() == 1 =>
            {
                for entry in entries {
                    match entry {
                        ListEntry::Element(child) => visit(self, child, &args[0], Some(0)),
                        ListEntry::Spread(child) => visit(self, child, ty, None),
                    }
                }
            }
            (Expr::Set(items), ResolvedType::Generic(name, args))
                if collection_type_id(name) == Some(CollectionTypeId::Set) && args.len() == 1 =>
            {
                for child in items {
                    visit(self, child, &args[0], Some(0));
                }
            }
            (Expr::Dict(entries), ResolvedType::Generic(name, args))
                if collection_type_id(name) == Some(CollectionTypeId::Dict) && args.len() == 2 =>
            {
                for entry in entries {
                    match entry {
                        DictEntry::Pair(key, child) => {
                            visit(self, key, &args[0], Some(0));
                            visit(self, child, &args[1], Some(1));
                        }
                        DictEntry::Spread(child) => visit(self, child, ty, None),
                    }
                }
            }
            (Expr::Tuple(items), _) => {
                if let Some(types) = ty.tuple_elements().filter(|types| items.len() == types.len()) {
                    for (index, (child, ty)) in items.iter().zip(types).enumerate() {
                        visit(self, child, ty, Some(index));
                    }
                }
            }
            (Expr::Call(_, _, args) | Expr::Constructor(_, args), _) => {
                let slot = match constructor {
                    Some(ConstructorId::Some | ConstructorId::Ok) => Some(0),
                    Some(ConstructorId::Err) => Some(1),
                    _ => None,
                };
                let payload = match constructor {
                    Some(ConstructorId::Some) => ty.option_inner_type(),
                    Some(ConstructorId::Ok) => ty.result_ok_type(),
                    Some(ConstructorId::Err) => ty.result_err_type(),
                    _ => None,
                };
                if let (Some(payload), [CallArg::Positional(child)]) = (payload, args.as_slice()) {
                    visit(self, child, payload, slot);
                }
            }
            (Expr::MethodCall(..), _) => {
                if let (Some(child), Some(element)) = (repeat, Self::list_element_type(ty)) {
                    visit(self, child, element, Some(0));
                }
            }
            _ => {}
        }
    }

    /// Capture only the literal spine that still needs a type. Parent indices share paths without copying ASTs.
    pub(in crate::typechecker::check_expr) fn literal_carrier_projections(
        &mut self,
        value: &Spanned<Expr>,
        ty: &ResolvedType,
    ) -> Vec<crate::typechecker::type_info::BodyIrLiteralProjection> {
        let mut projections = Vec::new();
        self.collect_literal_carrier_projections(value, ty, None, None, &mut projections);
        projections
    }

    /// Append an open literal and its supported descendants in parent-before-child order.
    fn collect_literal_carrier_projections(
        &mut self,
        value: &Spanned<Expr>,
        ty: &ResolvedType,
        parent: Option<usize>,
        slot: Option<usize>,
        projections: &mut Vec<crate::typechecker::type_info::BodyIrLiteralProjection>,
    ) {
        if self.factory_type_is_bound(ty) {
            return;
        }
        let constructor = self.literal_carrier_constructor(value);
        let repeat = self.checked_list_repeat_value(value);
        if constructor.is_none()
            && repeat.is_none()
            && !self.is_empty_collection_constructor(value)
            && !matches!(
                value.node,
                Expr::Literal(Literal::None)
                    | Expr::Paren(_)
                    | Expr::List(_)
                    | Expr::Dict(_)
                    | Expr::Set(_)
                    | Expr::Tuple(_)
            )
        {
            return;
        }
        let index = projections.len();
        projections.push(crate::typechecker::type_info::BodyIrLiteralProjection {
            span: value.span,
            parent,
            slot,
        });
        self.visit_literal_carrier_children(value, ty, constructor, repeat, |checker, child, ty, slot| {
            checker.collect_literal_carrier_projections(child, ty, Some(index), slot, projections);
        });
    }

    /// Publish the settled executable type at the source expression. Body IR consumes this fact for literals,
    /// collection reads and generic call results without inferring the storage type again.
    pub(in crate::typechecker) fn retain_body_ir_value_type(&mut self, span: Span, ty: ResolvedType) {
        if self.type_info.expressions.body_ir_expr_types.get(&span) == Some(&ty) {
            return;
        }
        self.candidate_map_write(|checker| &mut checker.type_info.expressions.body_ir_expr_types, &span);
        self.type_info.expressions.body_ir_expr_types.insert(span, ty);
    }

    /// Settle uninhabited holes only in checked literal observations; tracked bindings instead retain their later
    /// determining writes. No source expression is checked or executed twice, and arbitrary unknown values remain open.
    pub(in crate::typechecker) fn settle_observed_literal(
        &mut self,
        value: &Spanned<Expr>,
        mut ty: ResolvedType,
    ) -> ResolvedType {
        self.note_uninhabited_option_observation(value, &ty);
        if self.closure_depth == 0 {
            self.allow_body_ir_empty_collection_read(value);
        }
        if literal_type_has_unknown(&ty)
            && self.observation_holes_are_uninhabited(value)
            && seal_uninhabited_payload(&mut ty)
        {
            self.retain_literal_carrier_types(value, &ty);
        }
        ty
    }

    /// Require a syntactic empty/absent value for every unknown subtree. An effectful or polymorphic call is never
    /// treated as uninhabited just because its result has not settled yet.
    fn observation_holes_are_uninhabited(&self, value: &Spanned<Expr>) -> bool {
        if self
            .type_info
            .expr_type(value.span)
            .is_some_and(|ty| !literal_type_has_unknown(ty))
        {
            return true;
        }
        match &value.node {
            Expr::Literal(Literal::None) => true,
            Expr::Paren(child) => self.observation_holes_are_uninhabited(child),
            Expr::List(entries) => entries.iter().all(|entry| match entry {
                ListEntry::Element(child) | ListEntry::Spread(child) => self.observation_holes_are_uninhabited(child),
            }),
            Expr::Dict(entries) => entries.iter().all(|entry| match entry {
                DictEntry::Pair(key, value) => {
                    self.observation_holes_are_uninhabited(key) && self.observation_holes_are_uninhabited(value)
                }
                DictEntry::Spread(child) => self.observation_holes_are_uninhabited(child),
            }),
            Expr::Set(items) | Expr::Tuple(items) => {
                items.iter().all(|child| self.observation_holes_are_uninhabited(child))
            }
            Expr::Call(_, _, args) | Expr::Constructor(_, args)
                if self.literal_carrier_constructor(value).is_some() =>
            {
                args.iter().all(
                    |arg| matches!(arg, CallArg::Positional(child) if self.observation_holes_are_uninhabited(child)),
                )
            }
            _ => self.is_empty_collection_constructor(value),
        }
    }

    /// Only a checker-selected, argument-free collection constructor proves that no element exists.
    pub(in crate::typechecker::check_expr) fn is_empty_collection_constructor(&self, value: &Spanned<Expr>) -> bool {
        let args = match &value.node {
            Expr::Call(_, _, args) | Expr::Constructor(_, args) => args,
            _ => return false,
        };
        args.is_empty()
            && matches!(
                self.type_info.resolved_collection_constructor(value.span),
                Some(CollectionTypeId::List | CollectionTypeId::Dict | CollectionTypeId::Set)
            )
    }

    /// Recognize only an unshadowed intrinsic constructor with one ordinary payload argument. A same-spelled user
    /// binding and a generic or unpacked call provide no constructor witness for retaining open payload parts.
    pub(in crate::typechecker::check_expr) fn literal_carrier_constructor(
        &self,
        value: &Spanned<Expr>,
    ) -> Option<ConstructorId> {
        let (name, args) = match &value.node {
            Expr::Call(callee, type_args, args) if type_args.is_empty() => {
                let Expr::Ident(name) = &callee.node else {
                    return None;
                };
                (name, args)
            }
            Expr::Constructor(name, args) => (name, args),
            _ => return None,
        };
        if !matches!(args.as_slice(), [CallArg::Positional(_)]) || self.has_non_builtin_call_root_binding(name) {
            return None;
        }
        match constructors::from_str(name)? {
            constructor @ (ConstructorId::Some | ConstructorId::Ok | ConstructorId::Err) => Some(constructor),
            _ => None,
        }
    }
}

/// Inspect only structural literal slots; open named types and callable signatures are not bottom evidence.
pub(super) fn literal_type_has_unknown(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Unknown => true,
        ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => args.iter().any(literal_type_has_unknown),
        _ => false,
    }
}

/// The proof has established that no value inhabits these holes. Preserve every determined component in place.
pub(in crate::typechecker) fn seal_uninhabited_payload(ty: &mut ResolvedType) -> bool {
    match ty {
        ResolvedType::Unknown => {
            *ty = ResolvedType::Never;
            true
        }
        ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => {
            let mut changed = false;
            for argument in args {
                changed |= seal_uninhabited_payload(argument);
            }
            changed
        }
        _ => false,
    }
}
