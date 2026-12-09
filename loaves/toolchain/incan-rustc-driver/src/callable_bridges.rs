//! Native ABI forwarding for source models with a checked Callable adoption.

use crate::ast_build::{expression, ident, local, path_ty, self_value};
use crate::error::PlanError;
use crate::native_callable_traits::{Access, borrow_receiver, implementation};
use crate::plan::{ModelDeclaration, Plan, PlanType};
use rustc_ast as ast;
use rustc_span::Span;
use thin_vec::thin_vec;

/// Validate the source function and return the exclusive access required by its receiver.
fn validate(plan: &Plan, owner: usize, model: &ModelDeclaration) -> Result<bool, PlanError> {
    let refused = || PlanError::Invalid {
        function: model.name.clone(),
        reason: "unsupported native callable bridge ABI".into(),
    };
    let owner = i64::try_from(owner).map_err(|_| refused())?;
    let Some((output, inputs)) = model.callable_signature.split_last() else {
        return Err(refused());
    };
    if !model.library_item.is_empty() {
        return Err(refused());
    }
    let mut candidates = plan
        .functions
        .iter()
        .filter(|function| function.name == model.callable_method);
    let Some(function) = candidates.next() else {
        return Err(refused());
    };
    let mutable = match function.parameters.first().map(|receiver| &receiver.ty) {
        Some(PlanType::ModelRef(index, name)) if *index == owner && name == &model.name => false,
        Some(PlanType::ModelMutRef(index, name)) if *index == owner && name == &model.name => true,
        _ => return Err(refused()),
    };
    if candidates.next().is_some()
        || function.parameters.len() != model.callable_signature.len()
        || !function.parameters[1..]
            .iter()
            .map(|parameter| &parameter.ty)
            .eq(inputs)
        || &function.return_type != output
    {
        return Err(refused());
    }
    Ok(mutable)
}

/// Declare the exact native trait for the source layout; its behavior remains in the selected Incan function.
pub(crate) fn items(plan: &Plan, span: Span) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut result = Vec::new();
    for (owner, model) in plan.models.iter().enumerate() {
        if model.callable_method.is_empty() && model.callable_signature.is_empty() {
            continue;
        }
        let mutable = validate(plan, owner, model)?;
        let Some((output, inputs)) = model.callable_signature.split_last() else {
            continue;
        };
        let modes: &[Access] = if mutable {
            &[Access::ConsumeMut, Access::Mutate]
        } else {
            &[Access::Consume, Access::Mutate, Access::Read]
        };
        for &access in modes {
            result.push(implementation(
                path_ty(ast::Path::from_ident(ident(&model.name, span)), span),
                inputs,
                output,
                access,
                |arguments| {
                    let mut operands = thin_vec![borrow_receiver(self_value(span), access, span)];
                    operands.extend(arguments);
                    expression(ast::ExprKind::Call(local(&model.callable_method, span), operands), span)
                },
                span,
            ));
        }
    }
    Ok(result)
}
