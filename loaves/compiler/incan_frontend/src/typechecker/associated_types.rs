//! RFC 098 member bindings for source trait declarations, adoptions and generic consumers.

use std::collections::{BTreeSet, HashMap};

use crate::ast::TypeParam;
use crate::diagnostics::CompileError;
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use crate::symbols::{ResolvedType, TypeBoundInfo};

use super::TypeChecker;

/// Collect the compiler-only specialization binders carried by resolved generic bounds in a stable order.
pub(crate) fn projected_member_binders(bounds: &HashMap<String, Vec<TypeBoundInfo>>) -> Vec<String> {
    let mut names = BTreeSet::new();
    for bound in bounds.values().flatten() {
        for argument in &bound.type_args {
            if let ResolvedType::TypeVar(name) = argument
                && ResolvedType::inferred_member_path(name).is_some()
            {
                names.insert(name.clone());
            }
        }
    }
    names.into_iter().collect()
}

impl TypeChecker {
    /// Identify an inferred member fixed by the active owner's conformance or generic bound.
    pub(super) fn rigid_inferred_member<'a>(&self, ty: &'a ResolvedType) -> Option<&'a str> {
        let (ResolvedType::TypeVar(name) | ResolvedType::Named(name)) = ty else {
            return None;
        };
        if let Some((owner, _)) = ResolvedType::inferred_member_path(name) {
            return self
                .innermost_type_param_bounds(owner)
                .is_some_and(|bounds| bounds.iter().any(|bound| bound.type_args.contains(ty)))
                .then_some(name.as_str());
        }
        let info = self.lookup_semantic_trait_info(self.current_trait_name.as_deref()?)?;
        info.inferred_members().contains(name).then_some(name.as_str())
    }

    /// Give an unconstrained inferred suffix private binders tied to the selected trait arguments.
    /// Call specialization fills these slots from the receiver's checked adoption.
    pub(super) fn complete_inferred_trait_bounds(
        &mut self,
        parameter: &TypeParam,
        bounds: &mut [TypeBoundInfo],
        report_arity: bool,
    ) {
        for (index, bound) in bounds.iter_mut().enumerate() {
            let Some(info) = self.lookup_trait_adoption_info(bound) else {
                continue;
            };
            if info.inferred_member_count == 0 || bound.type_args.len() == info.type_params.len() {
                continue;
            }
            let ordinary = info.ordinary_type_param_count();
            if bound.type_args.len() != ordinary {
                if report_arity {
                    let span = parameter
                        .bounds
                        .get(index)
                        .map_or(parameter.span, |source| source.name_span);
                    self.errors.push(CompileError::type_error(
                        format!(
                            "Bound '{}' allows {ordinary} ordinary arguments or all {} arguments",
                            bound.name,
                            info.type_params.len(),
                        ),
                        span,
                    ));
                }
                continue;
            }
            bound.type_args.extend(
                info.inferred_members()
                    .iter()
                    .map(|member| ResolvedType::inferred_member_parameter(&parameter.name, index, member)),
            );
        }
    }

    /// Resolve a checked projection before trying module qualification. A known owner must supply exactly one member.
    pub(super) fn inferred_member_projection(&self, segments: &[String]) -> Option<Result<ResolvedType, String>> {
        let [owner, member] = segments else {
            return None;
        };
        if owner == "Self" {
            let declares_member = self.collecting_inferred_members.contains(member)
                || self.current_trait_name.as_deref().is_some_and(|name| {
                    self.lookup_semantic_trait_info(name)
                        .is_some_and(|info| info.inferred_members().contains(member))
                });
            if declares_member {
                return Some(Ok(ResolvedType::TypeVar(member.clone())));
            }
        }
        if let Some(bounds) = self.innermost_type_param_bounds(owner) {
            return Some(self.select_inferred_member(owner, member, bounds, &HashMap::new()));
        }
        let owner = if owner == "Self" {
            self.current_method_owner.as_deref()?
        } else {
            owner
        };
        let (parameters, adoptions) = self.semantic_type_params_and_adoptions(owner)?;
        let arguments = parameters
            .iter()
            .map(|name| ResolvedType::TypeVar(name.clone()))
            .collect::<Vec<_>>();
        let substitutions = type_param_subst_map(parameters, &arguments);
        Some(self.select_inferred_member(owner, member, adoptions, &substitutions))
    }

    /// Select a member by its declaring trait and implementation argument position.
    fn select_inferred_member(
        &self,
        owner: &str,
        member: &str,
        bounds: &[TypeBoundInfo],
        substitutions: &HashMap<String, ResolvedType>,
    ) -> Result<ResolvedType, String> {
        let mut candidates = bounds.iter().filter_map(|bound| {
            let info = self.lookup_trait_adoption_info(bound)?;
            let member_index = info.inferred_members().iter().position(|name| name == member)?;
            bound.type_args.get(info.ordinary_type_param_count() + member_index)
        });
        let Some(binding) = candidates.next() else {
            return Err(format!("Type '{owner}' has no inferred trait member '{member}'"));
        };
        if candidates.next().is_some() {
            return Err(format!(
                "Projection '{owner}.{member}' names more than one inferred trait member"
            ));
        }
        Ok(substitute_resolved_type(binding, substitutions))
    }
}
