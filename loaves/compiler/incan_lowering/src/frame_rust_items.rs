//! Rust constant paths selected by checked operands, before their native owner is opened.

use incan_semantics_core::body_ir::{
    ArgumentElement, Constant, DictEntry, FormatPart, Operand, PlaceElem, Rvalue, StatementKind,
};

/// Lend each checked Rust item used by the current statement. Nested executables own their own item declarations.
pub(crate) fn visit_rust_items<'a>(statement: &'a StatementKind, mut retain: impl FnMut(&'a str)) {
    let mut visit = |operand| visit_operand(operand, &mut retain);
    match statement {
        StatementKind::Assign { rvalue, .. } => match rvalue {
            Rvalue::Use(value) | Rvalue::UnaryOp(_, value) => visit(value),
            Rvalue::BinaryOp(_, left, right) => {
                visit(left);
                visit(right);
            }
            Rvalue::Aggregate(_, arguments) => arguments.iter().filter_map(ArgumentElement::as_one).for_each(visit),
            Rvalue::Dict(entries) => {
                for entry in entries {
                    if let DictEntry::Pair(key, value) = entry {
                        visit(key);
                        visit(value);
                    }
                }
            }
            Rvalue::Format(parts) => {
                for part in parts {
                    if let FormatPart::Expr { operand, .. } = part {
                        visit(operand);
                    }
                }
            }
            Rvalue::ResultVariant(variant) => visit(&variant.payload),
            Rvalue::Match { scrutinee, arms } => {
                visit(scrutinee);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        visit(guard);
                    }
                    visit(&arm.result);
                }
            }
            _ => {}
        },
        StatementKind::Call { args, .. } => args.iter().filter_map(ArgumentElement::as_one).for_each(visit),
        StatementKind::Return { value: Some(value) }
        | StatementKind::TryPropagate { operand: value, .. }
        | StatementKind::If { cond: value, .. }
        | StatementKind::Expr { value } => visit(value),
        _ => {}
    }
}

/// Preserve canonical Rust item literals, including typed indices and bounds evaluated by a checked place.
fn visit_operand<'a>(operand: &'a Operand, retain: &mut impl FnMut(&'a str)) {
    match operand {
        Operand::Constant(Constant::RustItem(path, _)) => retain(path),
        Operand::Place(read) => {
            for step in &read.place.projection {
                match step {
                    PlaceElem::Index(index) => visit_operand(index, retain),
                    PlaceElem::Slice { start, end, step } => [start, end, step]
                        .into_iter()
                        .flatten()
                        .for_each(|bound| visit_operand(bound, retain)),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}
