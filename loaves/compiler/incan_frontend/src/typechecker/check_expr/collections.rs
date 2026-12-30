//! Check collection literals (tuple, list, dict, and set).
//!
//! These helpers validate collection literal expressions and compute container element types using the current
//! checker's compatibility rules.

use crate::ast::{DictEntry, Expr, ListEntry, Span, Spanned};
use crate::diagnostics::errors::{self, HashedCollectionRole};
use crate::symbols::{ResolvedType, TypeInfo};
use crate::typechecker::helpers::{collection_type_id, dict_ty, list_ty, set_ty};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::SemanticSourceTargetKind;

use super::TypeChecker;

impl TypeChecker {
    /// Collect the types of the literal's kind that the destination type `expected` holds, looking through the
    /// `Option` and union wrappers the destination puts around them; `is_kind` accepts the literal's own kind of type.
    ///
    /// `Option[list[int]]` holds `list[int]`, `list[int] | str` holds `list[int]`, and `list[int] | list[str]` holds
    /// both lists. A destination that is not of the kind, and holds none, holds nothing. The answer is `None` when a
    /// union has a member a literal of this kind might build without being of the kind (a type parameter, a newtype,
    /// a trait; see [`Self::never_built_by_other_literal`]), since the destination then does not say what the literal
    /// is.
    fn literal_destination_kinds<'ty>(
        &self,
        expected: &'ty ResolvedType,
        is_kind: &mut dyn FnMut(&ResolvedType) -> bool,
        other_kind_is_disjoint: &dyn Fn(&ResolvedType) -> bool,
    ) -> Option<Vec<&'ty ResolvedType>> {
        if is_kind(expected) {
            return Some(vec![expected]);
        }
        // A literal passed to a borrowed destination builds the referent; the use site takes the borrow.
        if let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = expected {
            return self.literal_destination_kinds(inner, is_kind, other_kind_is_disjoint);
        }
        if let Some(inner) = expected.option_inner_type() {
            return self.literal_destination_kinds(inner, is_kind, other_kind_is_disjoint);
        }
        let Some(members) = expected.union_members() else {
            return Some(Vec::new());
        };
        let mut kinds = Vec::new();
        for member in members {
            let found = self.literal_destination_kinds(member, is_kind, other_kind_is_disjoint)?;
            if found.is_empty() && !other_kind_is_disjoint(member) {
                return None;
            }
            kinds.extend(found);
        }
        Some(kinds)
    }

    /// Return the type a literal builds for the destination type `expected`: the one type of the literal's
    /// kind the destination holds (see [`Self::literal_destination_kinds`]).
    ///
    /// `Option[list[int]]` and `list[int] | str` give `list[int]`: an `[]` assigned to either is a `list[int]`, which
    /// the destination wraps in `Some` or in the union. A destination holding two types of the kind
    /// (`list[int] | list[str]`), or none, gives nothing, and the literal is checked on its own. Native constructors
    /// use this same selection rule for the owner that supplies their payload parameters.
    pub(in crate::typechecker) fn literal_destination_type<'ty>(
        &self,
        expected: &'ty ResolvedType,
        is_kind: &dyn Fn(&ResolvedType) -> bool,
    ) -> Option<&'ty ResolvedType> {
        self.literal_destination_type_where(expected, &mut |ty| is_kind(ty), &|ty| {
            self.never_built_by_other_literal(ty)
        })
    }

    /// Select a unique destination using the value kind's proof that other union members cannot hold it. Collections
    /// and fixed native constructor results share the wrapper traversal but have different overlap rules for opaque
    /// native types. An unknown or overlapping alternative must not select a payload type on the caller's behalf.
    pub(in crate::typechecker) fn literal_destination_type_where<'ty>(
        &self,
        expected: &'ty ResolvedType,
        is_kind: &mut dyn FnMut(&ResolvedType) -> bool,
        other_kind_is_disjoint: &dyn Fn(&ResolvedType) -> bool,
    ) -> Option<&'ty ResolvedType> {
        match self
            .literal_destination_kinds(expected, is_kind, other_kind_is_disjoint)?
            .as_slice()
        {
            [destination] => Some(destination),
            _ => None,
        }
    }

    /// Project an original destination template to the storage kind already selected for a literal. Type-parameter
    /// positions remain explicit so contextual nominal retention cannot re-own a caller's substituted arguments.
    pub(in crate::typechecker::check_expr) fn literal_storage_template<'ty>(
        &self,
        literal: &ResolvedType,
        template: &'ty ResolvedType,
    ) -> Option<&'ty ResolvedType> {
        let is_kind = |ty: &ResolvedType| {
            (Self::list_element_type(literal).is_some() && Self::list_element_type(ty).is_some())
                || (Self::dict_entry_types(literal).is_some() && Self::dict_entry_types(ty).is_some())
                || literal
                    .tuple_elements()
                    .is_some_and(|items| ty.tuple_elements().is_some_and(|other| items.len() == other.len()))
        };
        self.literal_destination_type(template, &is_kind)
    }

    /// Refuse a collection literal whose own elements leave part of its type open (`[]`, `[None]`, `(None, 1)`, `{}`)
    /// at a destination holding two or more types of its kind, such as `list[int] | list[str]` (#1832).
    ///
    /// Neither the destination nor the elements say which of those types the literal is, so it has none to take; a
    /// literal whose elements fix its type (`["a"]`) is that type and is not refused. `literal_ty` is the type the
    /// literal was checked to, and `span` its source span.
    pub(in crate::typechecker::check_expr) fn refuse_collection_literal_without_one_member(
        &mut self,
        literal_ty: &ResolvedType,
        expected: Option<&ResolvedType>,
        span: Span,
    ) {
        let Some(expected) = expected else {
            return;
        };
        if !has_open_part(literal_ty) {
            return;
        }
        let is_list = Self::list_element_type(literal_ty).is_some();
        let is_dict = Self::dict_entry_types(literal_ty).is_some();
        let tuple_arity = literal_ty.tuple_elements().map(<[ResolvedType]>::len);
        let is_kind = |ty: &ResolvedType| {
            (is_list && Self::list_element_type(ty).is_some())
                || (is_dict && Self::dict_entry_types(ty).is_some())
                || tuple_arity.is_some_and(|arity| ty.tuple_elements().is_some_and(|items| items.len() == arity))
        };
        let Some(kinds) = self.literal_destination_kinds(expected, &mut |ty| is_kind(ty), &|ty| {
            self.never_built_by_other_literal(ty)
        }) else {
            return;
        };
        if kinds.len() < 2 {
            return;
        }
        let members = kinds
            .iter()
            .map(|member| self.diagnostic_type(member))
            .collect::<Vec<_>>();
        self.errors.push(errors::collection_literal_has_no_one_member(
            &self.diagnostic_type(expected),
            &members,
            span,
        ));
    }

    /// Return whether no value of `ty` is built by a collection literal of a kind `ty` is not: a scalar, a tuple, a
    /// builtin list, dict, set, `Result` or generator, a model, class or enum, or an `Option` or union of such types.
    ///
    /// A type parameter, a newtype (which may accept its underlying collection), a trait, a frozen collection and an
    /// unknown type may be built by such a literal, so they answer `false`.
    fn never_built_by_other_literal(&self, ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Int
            | ResolvedType::Float
            | ResolvedType::Numeric(_)
            | ResolvedType::Bool
            | ResolvedType::Str
            | ResolvedType::Bytes
            | ResolvedType::FrozenStr
            | ResolvedType::FrozenBytes
            | ResolvedType::Unit
            | ResolvedType::Tuple(_) => true,
            ResolvedType::Named(name) => self.names_model_class_or_enum(name),
            ResolvedType::Generic(name, args) => match collection_type_id(name.as_str()) {
                Some(CollectionTypeId::Option) => args.iter().all(|arg| self.never_built_by_other_literal(arg)),
                Some(
                    CollectionTypeId::List
                    | CollectionTypeId::Dict
                    | CollectionTypeId::Set
                    | CollectionTypeId::Tuple
                    | CollectionTypeId::Result
                    | CollectionTypeId::Generator,
                ) => true,
                Some(CollectionTypeId::FrozenList | CollectionTypeId::FrozenDict | CollectionTypeId::FrozenSet) => {
                    false
                }
                None if ty.is_union() => args.iter().all(|arg| self.never_built_by_other_literal(arg)),
                None => self.names_model_class_or_enum(name),
            },
            _ => false,
        }
    }

    /// Return whether `name` resolves to a model, class or enum declaration.
    fn names_model_class_or_enum(&self, name: &str) -> bool {
        matches!(
            self.lookup_type_info(name),
            Some(TypeInfo::Model(_) | TypeInfo::Class(_) | TypeInfo::Enum(_))
        )
    }

    /// Return the element type of a `list[T]` type.
    pub(super) fn list_element_type(ty: &ResolvedType) -> Option<&ResolvedType> {
        match ty {
            ResolvedType::Generic(name, args)
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::List) && args.len() == 1 =>
            {
                args.first()
            }
            _ => None,
        }
    }

    /// Return the key and value types of a `dict[K, V]` type.
    fn dict_entry_types(ty: &ResolvedType) -> Option<(&ResolvedType, &ResolvedType)> {
        match ty {
            ResolvedType::Generic(name, args)
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::Dict) && args.len() == 2 =>
            {
                Some((&args[0], &args[1]))
            }
            _ => None,
        }
    }

    /// Extract the element type from the list type an expected destination gives a list literal, if one is known.
    ///
    /// The destination may wrap the list in `Option` or a union (see [`Self::literal_destination_type`]), so
    /// `[]` and `[None]` take the element type of an `Option[list[...]]` or `list[...] | str` destination too.
    pub(super) fn list_expected_element_type(&self, expected: Option<&ResolvedType>) -> Option<ResolvedType> {
        let destination =
            self.literal_destination_type(expected?, &|ty| Self::list_literal_element_type(ty).is_some())?;
        Self::list_literal_element_type(destination).cloned()
    }

    /// A native slice destination supplies an element type to an owned source list literal, without making the
    /// literal's local storage unsized. Other contexts retain the ordinary source-list relation.
    fn list_literal_element_type(ty: &ResolvedType) -> Option<&ResolvedType> {
        match ty {
            ResolvedType::Generic(base, arguments) if base == "[]" && arguments.len() == 1 => arguments.first(),
            _ => Self::list_element_type(ty),
        }
    }

    /// Extract key/value types from the dict type an expected destination gives a dict literal, if one is known.
    ///
    /// The destination may wrap the dict in `Option` or a union, as for a list literal.
    fn dict_expected_entry_types(
        &self,
        expected: Option<&ResolvedType>,
    ) -> (Option<ResolvedType>, Option<ResolvedType>) {
        let destination = expected
            .and_then(|expected| self.literal_destination_type(expected, &|ty| Self::dict_entry_types(ty).is_some()));
        match destination.and_then(Self::dict_entry_types) {
            Some((key, value)) => (Some(key.clone()), Some(value.clone())),
            None => (None, None),
        }
    }

    /// Carry a const-evaluated destination into literal checking without admitting frozen construction elsewhere.
    fn const_literal_destination<'ty>(&self, expected: Option<&'ty ResolvedType>) -> Option<&'ty ResolvedType> {
        expected.filter(|_| self.checking_const_initializer)
    }

    /// Extract the element type from a statically known list spread operand.
    fn list_spread_element_type(ty: &ResolvedType) -> Option<ResolvedType> {
        Self::list_element_type(ty).cloned()
    }

    /// Extract key/value types from a statically known dict spread operand.
    fn dict_spread_entry_types(ty: &ResolvedType) -> Option<(ResolvedType, ResolvedType)> {
        Self::dict_entry_types(ty).map(|(key, value)| (key.clone(), value.clone()))
    }

    /// Merge one observed collection member type into the literal's candidate member type.
    ///
    /// Compatible members share one type, so a `Result` side or `Option` payload one member leaves open takes the type
    /// another member gives it: `[Ok(1), Err("x")]` is a `List[Result[int, str]]` (#1561).
    fn merge_collection_member_type(&mut self, member_ty: &mut ResolvedType, value_ty: ResolvedType, span: Span) {
        if matches!(member_ty, ResolvedType::Unknown) {
            *member_ty = value_ty;
            return;
        }

        if self.types_compatible(&value_ty, member_ty) {
            fill_open_result_parts(member_ty, &value_ty, false);
            return;
        }

        if self.types_compatible(member_ty, &value_ty) {
            let mut value_ty = value_ty;
            fill_open_result_parts(&mut value_ty, member_ty, false);
            *member_ty = value_ty;
            return;
        }

        self.errors.push(self.type_mismatch(member_ty, &value_ty, span));
    }

    /// Validate the collection member `member` of type `value_ty` against a contextual element type, or merge the
    /// type a runtime literal stores for it into the inferred member type.
    fn check_collection_member_type(
        &mut self,
        hinted_ty: Option<&ResolvedType>,
        member_ty: &mut ResolvedType,
        value_ty: ResolvedType,
        member: &Spanned<Expr>,
    ) {
        let span = member.span;
        if let Some(expected) = hinted_ty {
            if !self.types_compatible(&value_ty, expected) {
                self.errors.push(self.type_mismatch(expected, &value_ty, span));
            } else if has_open_part(expected) && !has_open_part(&value_ty) {
                if has_open_part(member_ty) {
                    *member_ty = value_ty;
                } else {
                    self.merge_collection_member_type(member_ty, value_ty, span);
                }
            }
            return;
        }
        let value_ty = self.runtime_member_type(&member.node, value_ty);
        self.merge_collection_member_type(member_ty, value_ty, span);
    }

    /// The type a runtime literal stores for the member `member` of type `ty`.
    ///
    /// A member that reads a const whose declaration spells `str` or `bytes`, or names no type, stores that `str` or
    /// `bytes` in place of the const's frozen text, alone or as a tuple element, so a literal built from such consts
    /// has the type of the same literal built from runtime values. A const declared `FrozenStr` or `FrozenBytes`,
    /// every other frozen value and every member of a const initializer keep their type. A tuple literal settles its
    /// own elements where it is built, so its type is returned as it is.
    pub(in crate::typechecker::check_expr) fn runtime_member_type(
        &self,
        member: &Expr,
        ty: ResolvedType,
    ) -> ResolvedType {
        if self.checking_const_initializer {
            return ty;
        }
        let mut read = member;
        while let Expr::Paren(inner) = read {
            read = &inner.node;
        }
        match read {
            Expr::Ident(name) if self.reads_runtime_text_const(name) => runtime_text_type(ty),
            _ => ty,
        }
    }

    /// Whether `name` reads a const whose frozen text a runtime literal stores as `str` or `bytes`: a const of this
    /// module unless its declaration spells `FrozenStr` or `FrozenBytes`, or an imported const, whose declaration
    /// this module's check does not hold.
    fn reads_runtime_text_const(&self, name: &str) -> bool {
        if self.active_binding_is_const(name) {
            return !self.frozen_spelled_consts.contains(name);
        }
        self.symbols
            .lookup(name)
            .and_then(|id| self.symbols.identity_of(id))
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Const)
    }

    /// Refine holes that originate in an empty collection literal, preserving concrete leaves and source witnesses.
    /// A peer or checked destination provides the representation; an unrelated call or identifier provides no proof.
    pub(super) fn refine_empty_collection_member(member: &mut ResolvedType, observed: &ResolvedType, seed: &Expr) {
        if let Expr::Paren(inner) = seed {
            Self::refine_empty_collection_member(member, observed, &inner.node);
            return;
        }
        let (ResolvedType::Generic(name, args), ResolvedType::Generic(other_name, other_args)) = (member, observed)
        else {
            return;
        };
        let kind = collection_type_id(name);
        if kind != collection_type_id(other_name) || args.len() != other_args.len() {
            return;
        }
        let empty = match (seed, kind) {
            (Expr::List(entries), Some(CollectionTypeId::List)) if args.len() == 1 => entries.is_empty(),
            (Expr::Dict(entries), Some(CollectionTypeId::Dict)) if args.len() == 2 => entries.is_empty(),
            (Expr::Set(items), Some(CollectionTypeId::Set)) if args.len() == 1 => items.is_empty(),
            _ => return,
        };
        if empty {
            for (argument, observed) in args.iter_mut().zip(other_args) {
                if *argument == ResolvedType::Unknown {
                    *argument = observed.clone();
                }
            }
            return;
        }
        match seed {
            Expr::List(entries) if let Some(ListEntry::Element(first)) = entries.first() => {
                Self::refine_empty_collection_member(&mut args[0], &other_args[0], &first.node);
            }
            Expr::Set(items) if let Some(first) = items.first() => {
                Self::refine_empty_collection_member(&mut args[0], &other_args[0], &first.node);
            }
            Expr::Dict(entries) if let Some(DictEntry::Pair(key, value)) = entries.first() => {
                Self::refine_empty_collection_member(&mut args[0], &other_args[0], &key.node);
                Self::refine_empty_collection_member(&mut args[1], &other_args[1], &value.node);
            }
            _ => {}
        }
    }

    /// Type-check a list literal with an optional destination-type hint.
    ///
    /// The destination gives empty and nonempty lists their element type, including a frozen list in a const
    /// initializer. Without a hint the first element seeds the candidate and later elements must be compatible.
    pub(in crate::typechecker::check_expr) fn check_list_with_expected(
        &mut self,
        elems: &[ListEntry],
        expected: Option<&ResolvedType>,
    ) -> ResolvedType {
        let frozen_element = match self.const_literal_destination(expected) {
            Some(ResolvedType::FrozenList(element)) => Some(element.as_ref()),
            _ => None,
        };
        let hinted_elem_ty = frozen_element
            .cloned()
            .or_else(|| self.list_expected_element_type(expected));
        let mut elem_ty = hinted_elem_ty.clone().unwrap_or(ResolvedType::Unknown);
        let first_member = match elems.first() {
            Some(ListEntry::Element(value)) => Some(&value.node),
            _ => None,
        };
        let mut member_types = Vec::new();

        for elem in elems {
            match elem {
                ListEntry::Element(value) => {
                    let value_ty = self.check_expr_with_expected(value, hinted_elem_ty.as_ref());
                    member_types.push(value_ty.clone());
                    if let Some(expected) = &hinted_elem_ty
                        && self.check_stored_collection_callable(value, &value_ty, expected, "list element")
                    {
                        continue;
                    }
                    if hinted_elem_ty.is_none()
                        && let Some(seed) = first_member
                        && self.types_compatible(&value_ty, &elem_ty)
                    {
                        Self::refine_empty_collection_member(&mut elem_ty, &value_ty, seed);
                    }
                    self.check_collection_member_type(hinted_elem_ty.as_ref(), &mut elem_ty, value_ty, value);
                }
                ListEntry::Spread(value) => {
                    let expected_spread = hinted_elem_ty.clone().map(list_ty);
                    let spread_ty = self.check_expr_with_expected(value, expected_spread.as_ref());
                    member_types.push(spread_ty.clone());
                    if Self::never_after_operands([&spread_ty]).is_some() {
                        continue;
                    }
                    if let ResolvedType::Tuple(item_types) = spread_ty {
                        for item_ty in item_types {
                            self.check_collection_member_type(hinted_elem_ty.as_ref(), &mut elem_ty, item_ty, value);
                        }
                    } else if let ResolvedType::Generic(name, item_types) = &spread_ty
                        && collection_type_id(name.as_str()) == Some(CollectionTypeId::Tuple)
                    {
                        for item_ty in item_types {
                            self.check_collection_member_type(
                                hinted_elem_ty.as_ref(),
                                &mut elem_ty,
                                item_ty.clone(),
                                value,
                            );
                        }
                    } else if let Some(value_ty) = Self::list_spread_element_type(&spread_ty) {
                        self.check_collection_member_type(hinted_elem_ty.as_ref(), &mut elem_ty, value_ty, value);
                    } else {
                        self.errors.push(errors::type_mismatch(
                            "List[_] or tuple[...]",
                            &self.diagnostic_type(&spread_ty),
                            value.span,
                        ));
                    }
                }
            }
        }

        // Peer elements may settle an empty nested literal after it was checked. Retain that proof at each
        // literal's own span so Body IR sees the same concrete storage type as its enclosing list.
        for entry in elems {
            if let ListEntry::Element(value) = entry {
                self.retain_literal_carrier_types(value, &elem_ty);
            }
        }
        Self::never_after_operands(&member_types).unwrap_or_else(|| {
            if frozen_element.is_some() {
                ResolvedType::FrozenList(Box::new(elem_ty))
            } else {
                list_ty(elem_ty)
            }
        })
    }

    /// Type-check a tuple literal.
    pub(in crate::typechecker::check_expr) fn check_tuple(&mut self, elems: &[Spanned<Expr>]) -> ResolvedType {
        let elem_types: Vec<_> = elems.iter().map(|e| self.check_expr(e)).collect();
        Self::never_after_operands(&elem_types).unwrap_or_else(|| {
            ResolvedType::Tuple(
                elems
                    .iter()
                    .zip(elem_types)
                    .map(|(element, ty)| self.runtime_member_type(&element.node, ty))
                    .collect(),
            )
        })
    }

    /// Type-check a tuple literal against the tuple type its destination expects.
    ///
    /// The destination's tuple type of the literal's length (found through `Option` and union wrappers, see
    /// [`Self::literal_destination_type`]) gives each element its expected type, as a list literal's element
    /// type does, so `None`, `Ok(...)`, `Err(...)`, an empty collection and an integer literal in a float slot are
    /// checked against it. Each element of the literal's type is the expected element type when the element is
    /// compatible with it and that type is fully known, which is what `(None, 1)` needs to be an `Option[str]` in a
    /// `tuple[Option[str], int]`; otherwise it is the element's own type, and the destination's own check reports a
    /// mismatch. Without a tuple destination of that length the literal is checked on its own.
    pub(in crate::typechecker::check_expr) fn check_tuple_with_expected(
        &mut self,
        elems: &[Spanned<Expr>],
        expected: &ResolvedType,
    ) -> ResolvedType {
        let arity = elems.len();
        let Some(expected_elems) = self
            .literal_destination_type(expected, &|ty| {
                ty.tuple_elements().is_some_and(|items| items.len() == arity)
            })
            .and_then(ResolvedType::tuple_elements)
            .map(<[ResolvedType]>::to_vec)
        else {
            return self.check_tuple(elems);
        };
        let checked: Vec<_> = elems
            .iter()
            .zip(&expected_elems)
            .map(|(elem, expected_elem)| self.check_expr_with_expected(elem, Some(expected_elem)))
            .collect();
        if let Some(never) = Self::never_after_operands(&checked) {
            return never;
        }
        let elem_types = checked
            .into_iter()
            .zip(expected_elems)
            .map(|(elem_ty, expected_elem)| {
                if !has_open_part(&expected_elem) && self.types_compatible(&elem_ty, &expected_elem) {
                    expected_elem
                } else {
                    elem_ty
                }
            })
            .collect();
        ResolvedType::Tuple(elem_types)
    }

    /// Type-check a list literal.
    pub(in crate::typechecker::check_expr) fn check_list(&mut self, elems: &[ListEntry]) -> ResolvedType {
        self.check_list_with_expected(elems, None)
    }

    /// Type-check a dict literal.
    pub(in crate::typechecker::check_expr) fn check_dict(&mut self, entries: &[DictEntry]) -> ResolvedType {
        self.check_dict_with_expected(entries, None)
    }

    /// Type-check dictionary entries against their destination. Mutable dictionaries require `Eq` and `Hash` for
    /// keys (#1758). Frozen dictionaries in const initializers retain the evaluator's key and value types (#4325).
    pub(in crate::typechecker::check_expr) fn check_dict_with_expected(
        &mut self,
        entries: &[DictEntry],
        expected: Option<&ResolvedType>,
    ) -> ResolvedType {
        let frozen_entries = match self.const_literal_destination(expected) {
            Some(ResolvedType::FrozenDict(key, value)) => Some((key.as_ref(), value.as_ref())),
            _ => None,
        };
        let (hinted_key_ty, hinted_value_ty) = frozen_entries.map_or_else(
            || self.dict_expected_entry_types(expected),
            |(key, value)| (Some(key.clone()), Some(value.clone())),
        );
        let mut key_ty = hinted_key_ty.clone().unwrap_or(ResolvedType::Unknown);
        let mut val_ty = hinted_value_ty.clone().unwrap_or(ResolvedType::Unknown);
        let mut first_key_span = None;
        let mut member_types = Vec::new();

        for entry in entries {
            match entry {
                DictEntry::Pair(key, value) => {
                    if first_key_span.is_none() {
                        first_key_span = Some(key.span);
                    }
                    let observed_key_ty = self.check_expr_with_expected(key, hinted_key_ty.as_ref());
                    let observed_value_ty = self.check_expr_with_expected(value, hinted_value_ty.as_ref());
                    member_types.extend([observed_key_ty.clone(), observed_value_ty.clone()]);
                    self.check_collection_member_type(hinted_key_ty.as_ref(), &mut key_ty, observed_key_ty, key);
                    if !hinted_value_ty.as_ref().is_some_and(|expected| {
                        self.check_stored_collection_callable(value, &observed_value_ty, expected, "dict value")
                    }) {
                        self.check_collection_member_type(
                            hinted_value_ty.as_ref(),
                            &mut val_ty,
                            observed_value_ty,
                            value,
                        );
                    }
                }
                DictEntry::Spread(value) => {
                    let expected_spread = match (hinted_key_ty.clone(), hinted_value_ty.clone()) {
                        (Some(key), Some(value)) => Some(dict_ty(key, value)),
                        _ => None,
                    };
                    let spread_ty = self.check_expr_with_expected(value, expected_spread.as_ref());
                    member_types.push(spread_ty.clone());
                    if Self::never_after_operands([&spread_ty]).is_some() {
                        continue;
                    }
                    let Some((observed_key_ty, observed_value_ty)) = Self::dict_spread_entry_types(&spread_ty) else {
                        self.errors.push(errors::type_mismatch(
                            "Dict[_, _]",
                            &self.diagnostic_type(&spread_ty),
                            value.span,
                        ));
                        continue;
                    };
                    self.check_collection_member_type(hinted_key_ty.as_ref(), &mut key_ty, observed_key_ty, value);
                    self.check_collection_member_type(hinted_value_ty.as_ref(), &mut val_ty, observed_value_ty, value);
                }
            }
        }

        // A destination annotation whose key type lacks `Eq` or `Hash` was refused where it is written (#1758).
        if frozen_entries.is_none()
            && !self.annotation_reports_unhashable_member(hinted_key_ty.as_ref())
            && let Some(span) = first_key_span
        {
            self.refuse_unhashable_collection_member(HashedCollectionRole::DictKey, &key_ty, span);
        }

        for entry in entries {
            if let DictEntry::Pair(key, value) = entry {
                self.retain_literal_carrier_types(key, &key_ty);
                self.retain_literal_carrier_types(value, &val_ty);
            }
        }
        Self::never_after_operands(&member_types).unwrap_or_else(|| {
            if frozen_entries.is_some() {
                ResolvedType::FrozenDict(Box::new(key_ty), Box::new(val_ty))
            } else {
                dict_ty(key_ty, val_ty)
            }
        })
    }

    /// Type-check a set literal.
    pub(in crate::typechecker::check_expr) fn check_set(&mut self, elems: &[Spanned<Expr>]) -> ResolvedType {
        self.check_set_with_expected(elems, None)
    }

    /// Type-check a set literal. Mutable sets require `Eq` and `Hash` (#1758). A frozen set in a const
    /// initializer uses the element type selected by const evaluation (#4325).
    ///
    /// A destination `set[T]` annotation gives every literal member its expected type. When `T` lacks `Eq` or `Hash`,
    /// the annotation was refused where it is written, so the literal is not refused a second time for it.
    pub(in crate::typechecker::check_expr) fn check_set_with_expected(
        &mut self,
        elems: &[Spanned<Expr>],
        expected: Option<&ResolvedType>,
    ) -> ResolvedType {
        let frozen_element = match self.const_literal_destination(expected) {
            Some(ResolvedType::FrozenSet(element)) => Some(element.as_ref()),
            _ => None,
        };
        let expected_elem = match expected {
            Some(ResolvedType::Generic(name, args))
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::Set) && args.len() == 1 =>
            {
                args.first()
            }
            _ => frozen_element,
        };
        let annotation_reported = frozen_element.is_none() && self.annotation_reports_unhashable_member(expected_elem);
        let mut elem_ty = expected_elem.cloned().unwrap_or(ResolvedType::Unknown);
        let mut member_types = Vec::with_capacity(elems.len());
        for (index, elem) in elems.iter().enumerate() {
            let observed = self.check_expr_with_expected(elem, expected_elem);
            if let Some(element) = frozen_element {
                self.check_collection_member_type(Some(element), &mut elem_ty, observed.clone(), elem);
            } else if index == 0 {
                if !annotation_reported {
                    self.refuse_unhashable_collection_member(HashedCollectionRole::SetElement, &observed, elem.span);
                }
                elem_ty = if expected_elem.is_some() {
                    observed.clone()
                } else {
                    self.runtime_member_type(&elem.node, observed.clone())
                };
            }
            member_types.push(observed);
        }

        Self::never_after_operands(&member_types).unwrap_or_else(|| {
            if frozen_element.is_some() {
                ResolvedType::FrozenSet(Box::new(elem_ty))
            } else {
                set_ty(elem_ty)
            }
        })
    }
}

/// Return whether `ty` has a part only inference or a destination could fill: an unknown type, a call-site `_`, or a
/// type variable still to be inferred at a call.
///
/// A tuple literal takes an expected element type only when it has no open part, so a generic callee's
/// `tuple[T, int]` parameter does not turn an argument's own element type into `T`. A type parameter written inside
/// its own generic body is a fixed type there, not an open part: `(x, None)` in a `tuple[T, Option[T]]` binding of
/// that body takes `Option[T]` for its `None`.
fn has_open_part(ty: &ResolvedType) -> bool {
    match ty {
        ResolvedType::Unknown | ResolvedType::CallSiteInfer | ResolvedType::TypeVar(_) => true,
        ResolvedType::Generic(_, args) | ResolvedType::Tuple(args) => args.iter().any(has_open_part),
        ResolvedType::FrozenList(inner)
        | ResolvedType::FrozenSet(inner)
        | ResolvedType::TypeToken(inner)
        | ResolvedType::Ref(inner)
        | ResolvedType::RefMut(inner) => has_open_part(inner),
        ResolvedType::FrozenDict(key, value) => has_open_part(key) || has_open_part(value),
        ResolvedType::Function(params, ret) => {
            params.iter().any(|param| has_open_part(&param.ty)) || has_open_part(ret)
        }
        _ => false,
    }
}

/// Fill each unknown part of `member` that lies inside a `Result` or `Option` with the type the same part of `observed`
/// has, where the two types have the same shape (#1561).
///
/// `Ok(1)` checks as a `Result[int, ?]` and `Err("x")` as a `Result[?, str]`: the constructor leaves the other side
/// open, and one collection literal holding both is a collection of one `Result[int, str]`. `within_result` says
/// whether `member` already lies inside a `Result` or `Option`; an unknown part anywhere else, such as a member whose
/// type failed to check, is left as it is.
///
/// The branches of a value-producing construct share one type the same way (see
/// [`TypeChecker::unify_branch_value_types`]): `None` and `Some("a")` as two `match` arms are one `Option[str]`,
/// whichever arm comes first.
///
/// An open `None` (an `Option` whose payload is unknown) where the same part of `observed` is `None`, the unit type,
/// is that unit value: `Ok(None)` beside a `Result[None, str]` is a `Result[None, str]`.
/// A compatible generic binding can enable `allow_holes` directly; concrete leaves are never replaced.
pub(in crate::typechecker) fn fill_open_result_parts(
    member: &mut ResolvedType,
    observed: &ResolvedType,
    allow_holes: bool,
) {
    // ---- Tuples: declaration and literal encodings share the same structural slots ----
    let tuple = match &mut *member {
        ResolvedType::Tuple(items) => Some(items),
        ResolvedType::Generic(name, items) if collection_type_id(name) == Some(CollectionTypeId::Tuple) => Some(items),
        _ => None,
    };
    if let (Some(items), Some(observed_items)) = (tuple, observed.tuple_elements())
        && items.len() == observed_items.len()
    {
        for (item, observed_item) in items.iter_mut().zip(observed_items) {
            fill_open_result_parts(item, observed_item, allow_holes);
        }
        return;
    }

    // ---- Other carriers: fill holes without replacing their concrete checked leaves ----
    match (member, observed) {
        (ResolvedType::Unknown, ResolvedType::Unknown) => {}
        (member @ ResolvedType::Unknown, observed) if allow_holes => *member = observed.clone(),
        (member, ResolvedType::Unit)
            if allow_holes
                && member
                    .option_inner_type()
                    .is_some_and(|inner| *inner == ResolvedType::Unknown) =>
        {
            *member = ResolvedType::Unit
        }
        (ResolvedType::Generic(name, args), ResolvedType::Generic(observed_name, observed_args))
            if args.len() == observed_args.len()
                && (name == observed_name
                    || collection_type_id(name.as_str())
                        .is_some_and(|id| collection_type_id(observed_name.as_str()) == Some(id))) =>
        {
            let allow_holes = allow_holes
                || matches!(
                    collection_type_id(name.as_str()),
                    Some(CollectionTypeId::Result | CollectionTypeId::Option)
                );
            for (arg, observed_arg) in args.iter_mut().zip(observed_args) {
                fill_open_result_parts(arg, observed_arg, allow_holes);
            }
        }
        _ => {}
    }
}

/// A const's frozen text or bytes, alone or as a tuple element, as the `str` or `bytes` a runtime literal stores.
fn runtime_text_type(ty: ResolvedType) -> ResolvedType {
    match ty {
        ResolvedType::FrozenStr => ResolvedType::Str,
        ResolvedType::FrozenBytes => ResolvedType::Bytes,
        ResolvedType::Tuple(elements) => ResolvedType::Tuple(elements.into_iter().map(runtime_text_type).collect()),
        ty => ty,
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::Span;
    use crate::symbols::ResolvedType;
    use crate::typechecker::TypeChecker;

    /// A literal passed to a borrowed parameter builds the referent, so `[]` takes the parameter's element type.
    #[test]
    fn empty_list_argument_takes_its_element_from_a_borrowed_parameter() -> Result<(), String> {
        let source = "def count(items: Borrowed[list[str]]) -> int:\n    return len(items)\n\ndef total() -> int:\n    return count([])\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let start = source.rfind("[]").ok_or("the empty list argument")?;
        match checker.body_ir_checked_value_type(Span::new(start, start + 2)) {
            Some(ResolvedType::Generic(_, elements)) => assert_eq!(elements, &[ResolvedType::Str]),
            other => return Err(format!("the empty list argument has type {other:?}")),
        }
        // A binder remains determined inside a reference-valued collection element.
        let source = "def empty[T with PartialEq](values: list[Borrowed[T]]) -> bool:\n    return values == []\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let empty = source.rfind("[]").ok_or("the generic empty operand")?;
        let partner = source.rfind("values").ok_or("the generic partner")?;
        let empty_type = checker
            .body_ir_checked_value_type(Span::new(empty, empty + 2))
            .ok_or("missing generic empty operand type")?;
        let partner_type = checker
            .body_ir_checked_value_type(Span::new(partner, partner + 6))
            .ok_or("missing generic partner type")?;
        assert_eq!(empty_type, partner_type);

        for empty in ["[]", "{}", "set()"] {
            let source = format!("def test() -> bool:\n    return {empty} == {empty}\n");
            let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
            let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
            let errors = TypeChecker::new()
                .check_test_program(&program)
                .err()
                .ok_or("untyped comparison was accepted")?;
            assert!(
                errors
                    .iter()
                    .any(|error| error.message.contains("concrete element or entry type")),
                "{errors:?}"
            );
        }
        Ok(())
    }
}
