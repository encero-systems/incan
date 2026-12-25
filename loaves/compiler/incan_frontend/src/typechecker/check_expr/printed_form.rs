//! One display rule for `print`/`println` arguments, `str(value)`, f-string `{value}` parts and `Display` bounds
//! (#1748).
//!
//! The display positions show a value alike. Scalars and `str` display their own text; a tuple, list, dict, set,
//! `Option` or `Result` displays its structure (lowering hands `print` and `str` the same rendering an f-string part
//! lowers to); a model, class, enum or newtype displays through `Display`, which it provides by a `__str__` method, by
//! its variants' values when it is an enum that declares them, by `@derive(Display)` (RFC 000), which displays the
//! value as its `{value:?}` structure, or by `message()` when it adopts `Error`. A value with none of those, and a
//! value of type `None`, has no printed form, so the checker refuses it in every position with `INCAN-T0103` instead of
//! leaving the build to fail on it. Inside a structural value every element displays as its `{value:?}` structure, and
//! a generator, a function and `bytes` have none there either, so a structure holding one is refused alike. A `Display`
//! bound asks the same of a type argument, except that a structural value has no `Display` of its own.

use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::traits::{self as core_traits, TraitId};
use incan_lang::lang::types::collections::CollectionTypeId;

use super::TypeChecker;
use crate::ast::{Expr, Span, Spanned};
use crate::diagnostics::CompileError;
use crate::diagnostics::errors::{self, DisplayPosition, UndebuggableValue, UnprintableValue};
use crate::symbols::{ResolvedType, SymbolKind, TypeBoundInfo, TypeInfo};
use crate::typechecker::derive_requirements::DeriveSupport;
use crate::typechecker::helpers::{collection_type_id, is_frozen_bytes};
use crate::typechecker::nominal_type_param_bounds;

/// How deep a class's `extends` chain is followed when looking for an inherited `__str__`.
const MAX_EXTENDS_DEPTH: usize = 64;

impl TypeChecker {
    /// Refuse one displayed operand whose checked type has no printed form.
    ///
    /// `position` is where the source displays it and words the message; `operand` names the value in the message
    /// when the source spells it as a plain name or as `self`. Every value with a printed form, and every type the
    /// checker cannot classify (a type parameter, a Rust type, an unknown), is left alone.
    ///
    /// A structural value is refused as well when it holds, at any depth, an element with no printed form (see
    /// [`Self::unprintable_element`]).
    pub(in crate::typechecker::check_expr) fn check_display_operand(
        &mut self,
        position: DisplayPosition<'_>,
        operand: &Spanned<Expr>,
        operand_ty: &ResolvedType,
    ) {
        let operand_ty = self.expand_type_aliases(operand_ty.clone());
        let operand_ty = self.settle_observed_literal(operand, operand_ty);
        self.record_source_display_method(operand.span, &operand_ty);
        let name = match &operand.node {
            Expr::Ident(name) => Some(name.as_str()),
            Expr::SelfExpr => Some("self"),
            _ => None,
        };
        let error = if let Some(value) = self.unprintable_value(&operand_ty) {
            let error = errors::value_has_no_printed_form(position, name, value, operand.span);
            match self.display_namesake_note(&operand_ty) {
                Some(note) => error.with_note(note),
                None => error,
            }
        } else if let Some(element) = self.unprintable_element(&operand_ty) {
            errors::element_has_no_printed_form(
                position,
                name,
                &self.diagnostic_type(&operand_ty),
                element,
                operand.span,
            )
        } else {
            return;
        };
        self.errors.push(error);
    }

    /// Refuse an f-string `{value:?}` part whose value has no `Debug` form (#1561).
    ///
    /// `{value:?}` renders the value's structure through `Debug`. A generator and a function have none, and neither
    /// does a value whose type, or a type inside it, implements no `Debug` by the derive relation (a
    /// `JoinHandle[T]`, or a list of them). A type the relation cannot classify is left alone.
    pub(in crate::typechecker::check_expr) fn check_debug_operand(
        &mut self,
        operand: &Spanned<Expr>,
        operand_ty: &ResolvedType,
    ) {
        let operand_ty = self.expand_type_aliases(operand_ty.clone());
        let operand_ty = self.settle_observed_literal(operand, operand_ty);
        let name = match &operand.node {
            Expr::Ident(name) => Some(name.as_str()),
            Expr::SelfExpr => Some("self"),
            _ => None,
        };
        let error = match &operand_ty {
            ResolvedType::Generic(type_name, _)
                if collection_type_id(type_name.as_str()) == Some(CollectionTypeId::Generator) =>
            {
                errors::value_has_no_debug_form(name, UndebuggableValue::Generator, operand.span)
            }
            ResolvedType::Function(..) => {
                errors::value_has_no_debug_form(name, UndebuggableValue::Function, operand.span)
            }
            _ => match self.derive_support(&operand_ty, DeriveId::Debug) {
                DeriveSupport::Missing(holder) => {
                    let type_name = self.diagnostic_type(&holder);
                    errors::value_has_no_debug_form(
                        name,
                        UndebuggableValue::Type { type_name: &type_name },
                        operand.span,
                    )
                }
                DeriveSupport::Supported | DeriveSupport::Unknown => return,
            },
        };
        self.errors.push(error);
    }

    /// Refuse a type argument bound to a `Display` bound when the display rule gives its values no printed form, or
    /// return `None` when the bound's ordinary refusal applies.
    ///
    /// A structural value (a tuple, list, dict, set, `Option` or `Result`) prints in the display positions but has no
    /// `Display` of its own, so it falls to the ordinary refusal.
    pub(in crate::typechecker) fn display_bound_refusal(
        &self,
        callee: &str,
        type_param: &str,
        type_arg: &ResolvedType,
        span: Span,
    ) -> Option<CompileError> {
        let type_arg = self.expand_type_aliases(type_arg.clone());
        let value = self.unprintable_value(&type_arg)?;
        Some(errors::value_has_no_printed_form(
            DisplayPosition::Bound { callee, type_param },
            None,
            value,
            span,
        ))
    }

    /// Whether a type satisfies a `Display` bound under the display rule, or `None` when the rule leaves the answer to
    /// the bound's ordinary check.
    ///
    /// The rule answers for `bytes` and `FrozenBytes` (#1838: the two share one display contract) and `None` (#1561),
    /// which have no printed form, and for a model, class, enum or newtype, which provides `Display` exactly as
    /// [`Self::nominal_provides_display`] states. An `Error` adopter with no `Display` of its own satisfies the bound
    /// through `message()`: lowering gives it the Rust `Display` that writes that text.
    pub(in crate::typechecker) fn display_bound_satisfied(&self, ty: &ResolvedType) -> Option<bool> {
        match ty {
            ResolvedType::Bytes | ResolvedType::Unit => Some(false),
            _ if is_frozen_bytes(ty) => Some(false),
            ResolvedType::Named(type_name) | ResolvedType::Generic(type_name, _) => {
                self.nominal_provides_display(type_name)
            }
            _ => None,
        }
    }

    /// Classify a value type with no printed form, or return `None` when every display position renders it.
    ///
    /// A union value, a generator, a function, `bytes` or `FrozenBytes` (#1838: the two share one display contract),
    /// and a model, class, enum or newtype that provides no `Display` have none.
    fn unprintable_value<'ty>(&'ty self, ty: &'ty ResolvedType) -> Option<UnprintableValue<'ty>> {
        // Only a type parameter the enclosing declaration binds is judged by its bounds; a callee's type parameter that
        // inference left open is not a value type the program wrote.
        if let Some(type_param) = self.active_type_param_name(ty) {
            return (!self.type_parameter_has_display(type_param))
                .then_some(UnprintableValue::TypeParameter { name: type_param });
        }
        match ty {
            _ if ty.is_union() => Some(UnprintableValue::Union),
            ResolvedType::Generic(name, _)
                if collection_type_id(name.as_str()) == Some(CollectionTypeId::Generator) =>
            {
                Some(UnprintableValue::Generator)
            }
            ResolvedType::Function(..) => Some(UnprintableValue::Function),
            ResolvedType::TypeToken(_) => Some(UnprintableValue::TypeToken),
            ResolvedType::Bytes => Some(UnprintableValue::Bytes),
            _ if is_frozen_bytes(ty) => Some(UnprintableValue::Bytes),
            // `None` as a type has no text of its own (#1561).
            ResolvedType::Unit => Some(UnprintableValue::NoneValue),
            ResolvedType::Named(type_name) | ResolvedType::Generic(type_name, _)
                if self.nominal_provides_display(type_name) == Some(false) =>
            {
                Some(UnprintableValue::Nominal {
                    type_name: self.diagnostic_nominal_name(type_name),
                })
            }
            _ => None,
        }
    }

    /// Identify the selected display capability of an active type parameter.
    pub(in crate::typechecker) fn type_parameter_has_display(&self, name: &str) -> bool {
        self.innermost_type_param_bounds(name).is_some_and(|bounds| {
            bounds.iter().any(|bound| {
                self.bound_reaches_trait(bound, TraitId::Display)
                    || self.bound_reaches_trait(bound, TraitId::Error)
                    || self.bound_supplies_str(bound)
            })
        })
    }

    /// Classify the first element with no printed form that a structural value holds at any depth, or return `None`.
    ///
    /// A tuple, list, dict, set, frozen collection, `Option` or `Result` displays each element, key, value or payload
    /// as its `{value:?}` structure, and so does a union member held there. A generator, a function and `bytes` have
    /// none. Every other element displays: a model, class or enum shows its fields or its variant, whatever `Display`
    /// its type provides, so the top-level rule for nominal values does not apply inside a structure.
    fn unprintable_element(&self, ty: &ResolvedType) -> Option<UnprintableValue<'static>> {
        let elements: Vec<&ResolvedType> = match ty {
            ResolvedType::Tuple(items) => items.iter().collect(),
            ResolvedType::FrozenList(inner) | ResolvedType::FrozenSet(inner) => vec![inner.as_ref()],
            ResolvedType::FrozenDict(key, value) => vec![key.as_ref(), value.as_ref()],
            ResolvedType::Generic(name, args)
                if ty.is_union()
                    || collection_type_id(name.as_str()).is_some_and(|id| id != CollectionTypeId::Generator) =>
            {
                args.iter().collect()
            }
            _ => return None,
        };
        elements.into_iter().find_map(|element| {
            let element = self.expand_type_aliases(element.clone());
            match &element {
                ResolvedType::Generic(name, _)
                    if collection_type_id(name.as_str()) == Some(CollectionTypeId::Generator) =>
                {
                    Some(UnprintableValue::Generator)
                }
                ResolvedType::Function(..) => Some(UnprintableValue::Function),
                ResolvedType::Bytes => Some(UnprintableValue::Bytes),
                _ if is_frozen_bytes(&element) => Some(UnprintableValue::Bytes),
                _ => self.unprintable_element(&element),
            }
        })
    }

    /// Whether the values of a model, class, enum or newtype provide `Display`, or `None` when `type_name` names none
    /// of those (a newtype over a Rust type included).
    ///
    /// A type provides `Display` by a `__str__(self) -> str` method, by each variant's value when it is an enum that
    /// declares values, by `@derive(Display)`, or by `message()` when it adopts `Error` and has no `Display` of its
    /// own.
    fn nominal_provides_display(&self, type_name: &str) -> Option<bool> {
        let own_display = self.nominal_own_display(type_name)?;
        Some(own_display || self.type_implements_trait(type_name, core_traits::as_str(TraitId::Error)))
    }

    /// Whether a model, class, enum or newtype has a `Display` of its own, which an `Error` adopter displays instead of
    /// its `message()`, or `None` when `type_name` names none of those (a newtype over a Rust type included).
    ///
    /// Its own `Display` is a `__str__` (see [`Self::nominal_defines_str`]), the values of an enum that declares them,
    /// a derived `Display` (see [`Self::nominal_derives_display`]), or a `Display` the type adopts or takes from a Rust
    /// derive macro (see [`Self::nominal_adopts_display`]).
    pub(in crate::typechecker::check_expr) fn nominal_own_display(&self, type_name: &str) -> Option<bool> {
        let (declares_values, adoptions, derives) = match self.lookup_semantic_type_info(type_name)? {
            TypeInfo::Model(info) => (false, &info.trait_adoptions, &info.derives),
            TypeInfo::Class(info) => (false, &info.trait_adoptions, &info.derives),
            TypeInfo::Enum(info) => (info.value_enum.is_some(), &info.trait_adoptions, &info.derives),
            TypeInfo::Newtype(info) if !info.is_rusttype => (false, &info.trait_adoptions, &info.derives),
            _ => return None,
        };
        Some(
            declares_values
                || self.nominal_defines_str(type_name, 0)
                || self.nominal_derives_display(type_name)
                || self.nominal_adopts_display(type_name, adoptions, derives),
        )
    }

    /// Whether a model, class, enum or newtype takes its `Display` from the builtin `@derive(Display)` (RFC 000), which
    /// displays the value as its `{value:?}` structure: the form the display rule gives a model, class or enum value
    /// inside a collection.
    ///
    /// An enum that declares values displays those values, and a `rusttype` newtype takes its traits from Rust, so
    /// neither derives a display form of its own.
    pub(in crate::typechecker) fn nominal_derives_display(&self, type_name: &str) -> bool {
        let derives = match self.lookup_semantic_type_info(type_name) {
            Some(TypeInfo::Model(info)) => &info.derives,
            Some(TypeInfo::Class(info)) => &info.derives,
            Some(TypeInfo::Enum(info)) if info.value_enum.is_none() => &info.derives,
            Some(TypeInfo::Newtype(info)) if !info.is_rusttype => &info.derives,
            _ => return false,
        };
        derives
            .iter()
            .any(|derive| self.builtin_derive_named(derive) == Some(DeriveId::Display))
    }

    /// Whether a model, class, enum or newtype takes `Display` by a `with` adoption or from a Rust derive macro.
    ///
    /// A `with Display` adoption, direct or through a supertrait, provides it: the language's `Display` by the
    /// `__str__` it requires, Rust's `std::fmt::Display` by the `fmt` the type implements or forwards. Each is
    /// recognized by its declaration (see [`Self::bound_is_display`]), so a trait of a project module that is itself
    /// named `Display` is an ordinary trait and provides nothing. So does a Rust derive macro named `Display`,
    /// forwarded with `@rust.derive(...)` or imported from a Rust crate and named in `@derive(...)`. The compiler's own
    /// `@derive(Display)` is neither; [`Self::nominal_derives_display`] answers for it.
    fn nominal_adopts_display(&self, type_name: &str, adoptions: &[TypeBoundInfo], derives: &[String]) -> bool {
        let display = core_traits::as_str(TraitId::Display);
        let adopted = adoptions.iter().any(|adoption| {
            self.bound_is_display(adoption)
                || self
                    .adoption_supertrait_closure(adoption)
                    .iter()
                    .any(|(name, _)| self.bound_is_display(&nominal_type_param_bounds::builtin_bound(name)))
        });
        let names_display = |path: &str| path.rsplit("::").next() == Some(display);
        let imported_rust_derive = derives.iter().any(|derive| {
            self.lookup_symbol(derive).is_some_and(
                |symbol| matches!(&symbol.kind, SymbolKind::RustItem(info) if names_display(info.path.as_str())),
            )
        });
        let forwarded_rust_derive = self
            .local_rust_derive_paths
            .get(type_name)
            .is_some_and(|paths| paths.iter().any(|path| names_display(path)));
        adopted || imported_rust_derive || forwarded_rust_derive
    }

    /// The note a refusal to print a value of `ty` carries when its type adopts a trait named `Display` that is neither
    /// the language's nor Rust's (see [`Self::bound_is_display`]): it names that trait with its module, so the refusal
    /// shows why the adoption gives no printed form.
    fn display_namesake_note(&self, ty: &ResolvedType) -> Option<String> {
        let (ResolvedType::Named(type_name) | ResolvedType::Generic(type_name, _)) = ty else {
            return None;
        };
        let adoptions = match self.lookup_semantic_type_info(type_name)? {
            TypeInfo::Model(info) => &info.trait_adoptions,
            TypeInfo::Class(info) => &info.trait_adoptions,
            TypeInfo::Enum(info) => &info.trait_adoptions,
            TypeInfo::Newtype(info) => &info.trait_adoptions,
            _ => return None,
        };
        let display = core_traits::as_str(TraitId::Display);
        let namesake = adoptions.iter().find(|adoption| {
            adoption
                .source_name
                .as_deref()
                .unwrap_or(adoption.name.as_str())
                .rsplit('.')
                .next()
                == Some(display)
                && !self.bound_is_display(adoption)
        })?;
        let module = namesake.module_path.as_ref().or(self.current_module_path.as_ref())?;
        Some(format!(
            "`{}` adopts the trait `{display}` of module `{}`, which is not the language's `{display}`",
            self.diagnostic_nominal_name(type_name),
            module.join(".")
        ))
    }

    /// Whether `bound` names the language's `Display` or Rust's `std::fmt::Display`, by the declaration it names and
    /// not by its spelling: a bound or adoption of a project trait named `Display` names neither.
    fn bound_is_display(&self, bound: &TypeBoundInfo) -> bool {
        if self.bound_is_builtin_trait(bound, TraitId::Display) {
            return true;
        }
        let rust_display = |path: &str| {
            matches!(
                path.trim_start_matches("::"),
                "std::fmt::Display" | "core::fmt::Display"
            )
        };
        if let Some(SymbolKind::RustItem(info)) = self.lookup_symbol(&bound.name).map(|symbol| &symbol.kind) {
            return rust_display(&info.path);
        }
        let declaration = bound.source_name.as_deref().unwrap_or(bound.name.as_str());
        bound.module_path.as_ref().is_some_and(|module_path| {
            module_path.first().is_some_and(|root| root == "rust")
                && rust_display(&format!("{}::{declaration}", module_path[1..].join("::")))
        })
    }

    /// Whether a model, class, enum or newtype defines `__str__`: declared on the type, supplied by an adopted trait or
    /// one of its supertraits, or inherited from a class it extends.
    pub(in crate::typechecker) fn nominal_defines_str(&self, type_name: &str, depth: usize) -> bool {
        let str_method = magic_methods::as_str(MagicMethodId::Str);
        let (methods, adoptions, extends) = match self.lookup_semantic_type_info(type_name) {
            Some(TypeInfo::Model(model)) => (&model.methods, &model.trait_adoptions, None),
            Some(TypeInfo::Class(class)) => (&class.methods, &class.trait_adoptions, class.extends.as_deref()),
            Some(TypeInfo::Enum(info)) => (&info.methods, &info.trait_adoptions, None),
            Some(TypeInfo::Newtype(info)) => (&info.methods, &info.trait_adoptions, None),
            // A type the checker cannot see into is given the benefit of the doubt.
            _ => return true,
        };
        if methods.contains_key(str_method) {
            return true;
        }
        let trait_supplies_str = adoptions.iter().any(|adoption| {
            std::iter::once(self.bound_name_here(adoption))
                .chain(
                    self.adoption_supertrait_closure(adoption)
                        .into_iter()
                        .map(|(name, _)| name),
                )
                .any(|trait_name| {
                    self.lookup_semantic_trait_info(&trait_name)
                        .is_some_and(|info| info.methods.contains_key(str_method))
                })
        });
        if trait_supplies_str {
            return true;
        }
        match extends {
            Some(parent) if depth < MAX_EXTENDS_DEPTH => self.nominal_defines_str(parent, depth + 1),
            Some(_) => true,
            None => false,
        }
    }
}
