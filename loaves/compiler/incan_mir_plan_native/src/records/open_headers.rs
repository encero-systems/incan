//! Native-interface headers for open functions, keyed by their position in the ordinary function table.

use std::collections::BTreeSet;

use crate::plan::{Function, OpenOwner, OpenParameter, Plan};
use crate::wire::{Wire, boolean_value, list, number, optional, read_list, read_optional, text, tuple_items};

/// Keep binder scope beside the function record while leaving closed native interfaces unchanged.
pub(super) fn wire_open_headers(plan: &Plan) -> Result<Vec<Wire>, String> {
    plan.functions
        .iter()
        .enumerate()
        .filter(|(_, function)| !function.open_parameters.is_empty())
        .map(|(slot, function)| {
            let parameters = list(&function.open_parameters, |parameter| {
                Ok(Wire::Tuple(vec![
                    Wire::Text(parameter.name.clone()),
                    list(&parameter.bounds, |bound| Ok(Wire::Text(bound.clone())))?,
                ]))
            })?;
            let owner = optional(&function.open_owner, |owner| {
                Ok(Wire::Tuple(vec![
                    Wire::Text(owner.item.clone()),
                    Wire::Text(owner.method.clone()),
                    Wire::integer(i64::try_from(owner.binders).map_err(|error| error.to_string())?),
                    Wire::Boolean(owner.receiver),
                    Wire::Boolean(owner.public),
                ]))
            })?;
            Ok(Wire::Tuple(vec![
                Wire::integer(i64::try_from(slot).map_err(|error| error.to_string())?),
                parameters,
                owner,
            ]))
        })
        .collect()
}

/// Restore the declaration scope only onto its authenticated native function slot.
pub(super) fn read_open_headers(wire: &Wire, functions: &mut [Function]) -> Result<(), String> {
    let rows = read_list(wire, read_header)?;
    for (index, parameters, owner) in rows {
        let frame = functions
            .get_mut(index)
            .ok_or("open header names an absent native function")?;
        if !frame.open_parameters.is_empty() {
            return Err("native interface repeats an open function's header".into());
        }
        frame.open_parameters = parameters;
        frame.open_owner = owner;
    }
    Ok(())
}

/// Validate the header's binder order and inherent owner arity before exposing it to rustc.
fn read_header(wire: &Wire) -> Result<(usize, Vec<OpenParameter>, Option<OpenOwner>), String> {
    let [index, parameters, owner] = tuple_items(wire, 3)? else {
        return Err("invalid open function header".into());
    };
    let index = usize::try_from(number(index)?).map_err(|error| error.to_string())?;
    let parameters = read_list(parameters, |parameter| {
        let [name, bounds] = tuple_items(parameter, 2)? else {
            return Err("invalid open function binder".into());
        };
        Ok(OpenParameter {
            name: text(name)?,
            bounds: read_list(bounds, text)?,
        })
    })?;
    let unique = parameters
        .iter()
        .map(|parameter| parameter.name.as_str())
        .collect::<BTreeSet<_>>();
    if unique.is_empty() || unique.len() != parameters.len() || unique.contains("") {
        return Err("open header has an invalid native binder table".into());
    }
    let owner = read_optional(owner, |child| {
        let [item, method, binders, receiver, public] = tuple_items(&child[0], 5)? else {
            return Err("invalid open method owner".into());
        };
        let binders = usize::try_from(number(binders)?).map_err(|error| error.to_string())?;
        let item = text(item)?;
        let method = text(method)?;
        if binders == 0 || binders > parameters.len() || item.is_empty() || method.is_empty() {
            return Err("open method header has an invalid owner or binder count".into());
        }
        Ok(OpenOwner {
            item,
            method,
            binders,
            receiver: boolean_value(receiver)?,
            public: boolean_value(public)?,
        })
    })?;
    Ok((index, parameters, owner))
}
