//! Checker-selected text projections and native path conversions; consumers execute these checked adjustments.

use super::{ResolvedType, RustArgBoundaryMatch, RustArgCoercionKind, TypeChecker, TypeInfo};
use crate::ast::{Expr, Spanned};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::CallableParam;
use crate::typechecker::RustCheckedCall;
use incan_lang::interop::{RustTextPathTarget, rust_text_path_target};

impl TypeChecker {
    /// A native path parameter admits text and closed newtype chains backed by text. Other nominal and native values
    /// keep ordinary native compatibility; builtin values and non-text source newtypes cannot borrow that authority.
    pub(super) fn text_path_boundary_match(
        &self,
        argument: &ResolvedType,
        display: &str,
    ) -> Option<RustArgBoundaryMatch> {
        rust_text_path_target(display)?;
        if self.text_path_source(argument) {
            return Some(RustArgBoundaryMatch::Coercion(RustArgCoercionKind::TextPath));
        }
        let mut value = argument;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = value {
            value = inner;
        }
        let source_nominal = match value {
            ResolvedType::Named(name) | ResolvedType::Generic(name, _) => {
                self.lookup_semantic_type_info(name).is_some_and(|info| match info {
                    TypeInfo::Newtype(newtype) => !newtype.is_rusttype,
                    TypeInfo::TypeAlias => false,
                    _ => true,
                })
            }
            _ => false,
        };
        if source_nominal || Self::incan_boundary_type_display(value).is_some() {
            return Some(RustArgBoundaryMatch::NoMatch);
        }
        None
    }

    /// Follow the checked newtype declarations, substituting their own generic inputs once per layer. Cycles are
    /// already refused at declaration checking; the visited set also closes this query on incomplete declarations.
    pub(in crate::typechecker::check_expr::calls) fn text_path_source(&self, argument: &ResolvedType) -> bool {
        let mut value = argument.clone();
        let mut visited = std::collections::HashSet::new();
        loop {
            if !visited.insert(value.clone()) {
                return false;
            }
            match value {
                ResolvedType::Str | ResolvedType::FrozenStr => return true,
                ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => value = *inner,
                ResolvedType::Named(ref name) | ResolvedType::Generic(ref name, _) => {
                    let Some(TypeInfo::Newtype(newtype)) = self.lookup_semantic_type_info(name) else {
                        return false;
                    };
                    if newtype.is_rusttype {
                        return false;
                    }
                    let arguments = match &value {
                        ResolvedType::Generic(_, arguments) => arguments.as_slice(),
                        _ => &[],
                    };
                    value = substitute_resolved_type(
                        &newtype.underlying,
                        &type_param_subst_map(&newtype.type_params, arguments),
                    );
                }
                _ => return false,
            }
        }
    }

    /// Retain the single selected adapter over a shared native text slice. An owned target allocates its one native
    /// value directly from that slice; a view target lends it in place. No intermediate owned string is created.
    pub(super) fn retain_text_path_argument(&mut self, expression: &Spanned<Expr>, target: RustTextPathTarget) {
        let text = ResolvedType::RustPath("str".into());
        let slice = ResolvedType::Ref(Box::new(text.clone()));
        let nominal = ResolvedType::RustPath(target.path.into());
        let (path, type_arguments, return_type) = if target.owned {
            (
                "core::convert::From::from",
                vec![nominal.clone(), slice.clone()],
                nominal,
            )
        } else {
            (
                "core::convert::AsRef::as_ref",
                vec![text, nominal.clone()],
                ResolvedType::Ref(Box::new(nominal)),
            )
        };
        self.type_info.rust.argument_adjustments.insert(
            expression.span,
            vec![RustCheckedCall {
                storage: None,
                source_type_parameters: self.native_call_type_parameters(),
                signature_loans: Vec::new(),
                receiver_adjustments: Vec::new(),
                path: path.into(),
                type_arguments,
                parameters: vec![CallableParam::positional(slice)],
                return_type,
                result_item_path: Some(target.path.into()),
                has_receiver: false,
            }],
        );
    }
}
