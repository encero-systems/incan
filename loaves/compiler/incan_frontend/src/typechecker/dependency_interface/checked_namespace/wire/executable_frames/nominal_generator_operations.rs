//! Project the checked operands and lexical addresses of native generator operations.

use incan_lang::lang::surface::iterator_methods;
use internal_models_native::namespace_nominal_records::{
    ClosureBranch, CollectionCallKind, GeneratorExpressionFacts, GeneratorMemberFacts, NominalFrameVersion,
};

use super::super::closure_sites::{project_closure_branch, restore_closure_branch};
use super::{Cell, Project, native_calls};

/// Issue only the fields of the selected generator variant.
pub(super) fn project(kind: &CollectionCallKind, version: NominalFrameVersion) -> Cell {
    let operand = |operand| native_calls::project_native_operand(operand, version);
    let (selected, fields) = match kind {
        CollectionCallKind::GeneratorMember(call) => (
            0,
            vec![
                iterator_methods::as_str(call.method).to_owned().project(),
                Cell::List(call.arguments.iter().map(operand).collect()),
                call.result.project(),
                call.statement.project(),
                project_branches(&call.branches, version),
            ],
        ),
        CollectionCallKind::GeneratorExpression(call) => (
            1,
            vec![
                operand(&call.source),
                call.may_move.project(),
                call.item.project(),
                call.statement.project(),
                project_branches(&call.branches, version),
            ],
        ),
        CollectionCallKind::GeneratorZip([left, right]) => (2, vec![operand(left), operand(right)]),
        _ => return Cell::None,
    };
    let mut variants = vec![Cell::None, Cell::None, Cell::None];
    variants[selected] = Cell::Some(Box::new(Cell::Tuple(fields)));
    Cell::Some(Box::new(Cell::Tuple(variants)))
}

/// Admit the exact operation, its ordered written inputs, and the checked helper site.
pub(super) fn restore(tag: usize, value: Cell, version: NominalFrameVersion) -> Result<CollectionCallKind, String> {
    let Cell::Some(row) = value else {
        return Err("invalid namespace generator operation".into());
    };
    let Cell::Tuple(variants) = *row else {
        return Err("invalid checked generator alternatives".into());
    };
    let variants: [Cell; 3] = variants
        .try_into()
        .map_err(|_| "invalid checked generator alternatives")?;
    let fields = match (tag, variants) {
        (71, [Cell::Some(value), Cell::None, Cell::None])
        | (72, [Cell::None, Cell::Some(value), Cell::None])
        | (73, [Cell::None, Cell::None, Cell::Some(value)]) => match *value {
            Cell::Tuple(fields) => fields,
            _ => return Err("invalid checked generator fields".into()),
        },
        _ => return Err("checked generator fields do not match their operation".into()),
    };
    let operand = |value| native_calls::restore_native_operand(value, version);
    match (tag, fields.as_slice().len()) {
        (71, 5) => {
            let [method, Cell::List(arguments), result, statement, branches]: [Cell; 5] =
                fields.try_into().map_err(|_| "invalid generator member arity")?
            else {
                return Err("invalid generator member arguments".into());
            };
            let member = String::restore(method)?;
            let selected = iterator_methods::from_str(&member)
                .filter(|method| iterator_methods::as_str(*method) == member)
                .ok_or("unknown checked generator member")?;
            let arguments = arguments.into_iter().map(operand).collect::<Result<Vec<_>, _>>()?;
            if arguments
                .iter()
                .enumerate()
                .any(|(slot, argument)| slot != argument.parameter)
            {
                return Err("invalid checked generator member argument order".into());
            }
            Ok(CollectionCallKind::GeneratorMember(GeneratorMemberFacts {
                method: selected,
                arguments,
                result: Option::<usize>::restore(result)?,
                statement: usize::restore(statement)?,
                branches: restore_branches(branches, version)?,
            }))
        }
        (72, 5) => {
            let [source, may_move, item, statement, branches]: [Cell; 5] =
                fields.try_into().map_err(|_| "invalid generator expression arity")?;
            let source = operand(source)?;
            if source.parameter != 0 {
                return Err("invalid checked generator source position".into());
            }
            Ok(CollectionCallKind::GeneratorExpression(GeneratorExpressionFacts {
                source,
                may_move: bool::restore(may_move)?,
                item: usize::restore(item)?,
                statement: usize::restore(statement)?,
                branches: restore_branches(branches, version)?,
            }))
        }
        (73, 2) => {
            let [left, right]: [Cell; 2] = fields.try_into().map_err(|_| "invalid generator zip arity")?;
            let [left, right] = [operand(left)?, operand(right)?];
            if left.parameter != 0 || right.parameter != 1 {
                return Err("invalid checked zip argument order".into());
            }
            Ok(CollectionCallKind::GeneratorZip([left, right]))
        }
        _ => Err("invalid checked generator operation arity".into()),
    }
}

/// Project the lexical regions carrying the same helper identity as executable lowering.
fn project_branches(branches: &[ClosureBranch], version: NominalFrameVersion) -> Cell {
    Cell::List(
        branches
            .iter()
            .map(|branch| project_closure_branch(branch, version))
            .collect(),
    )
}

/// Restore the checked lexical path in its original outer-to-inner order.
fn restore_branches(branches: Cell, version: NominalFrameVersion) -> Result<Vec<ClosureBranch>, String> {
    let Cell::List(branches) = branches else {
        return Err("invalid checked generator lexical path".into());
    };
    branches
        .into_iter()
        .map(|branch| restore_closure_branch(branch, version))
        .collect()
}
