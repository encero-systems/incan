//! Select typed property facts without changing signatures whose declarations carry no such facts.

use crate::namespace_rows::{NamespaceAtom, NamespaceField};

// Registered selectors shared by checked API and root declaration records.
const PROPERTIES: u64 = 0x96adb9245286;
const OWNERSHIP: u64 = 0x01b8016fdce4;
const REQUIRES: u64 = 0xb9014eaab626;
const ARGUMENT_ZERO: u64 = 0xcc1d0de5a773;
const DECLARATIONS: u64 = 0x35e2c3de6980;

/// The selected declaration's member record; checked API alternatives wrap that record in their typed payload.
fn owner(value: &NamespaceAtom) -> Option<&[NamespaceField]> {
    match value {
        NamespaceAtom::Fields(fields) => Some(fields),
        NamespaceAtom::Alternative(_, fields) => {
            owner(&fields.iter().find(|field| field.identity == ARGUMENT_ZERO)?.value)
        }
        _ => None,
    }
}

/// Mutably borrow the same selected record without cloning its signature or child values.
fn owner_mut(value: &mut NamespaceAtom) -> Option<&mut Vec<NamespaceField>> {
    match value {
        NamespaceAtom::Fields(fields) => Some(fields),
        NamespaceAtom::Alternative(_, fields) => {
            owner_mut(&mut fields.iter_mut().find(|field| field.identity == ARGUMENT_ZERO)?.value)
        }
        _ => None,
    }
}

/// Only an explicit getter contract or a nonempty trait requirement inventory extends the published dictionary.
pub(crate) fn extended(value: &NamespaceAtom) -> bool {
    let Some(fields) = owner(value) else { return false };
    let Some(NamespaceAtom::Items(properties)) = fields
        .iter()
        .find(|field| field.identity == PROPERTIES)
        .map(|field| &field.value)
    else {
        return false;
    };
    !properties.is_empty()
        && (fields.iter().any(|field| field.identity == REQUIRES)
            || properties.iter().any(|property| {
                owner(property).is_some_and(|fields| {
                    fields
                        .iter()
                        .any(|field| field.identity == OWNERSHIP && field.value != NamespaceAtom::Missing)
                })
            }))
}

/// The ordinary profile defines no explicit property facts; remove only those empty fields from its owned value.
pub(crate) fn project(value: &mut NamespaceAtom, extended: bool) -> Result<(), String> {
    if extended {
        return Ok(());
    }
    let Some(fields) = owner_mut(value) else { return Ok(()) };
    let is_trait = fields.iter().any(|field| field.identity == REQUIRES);
    let Some(index) = fields.iter().position(|field| field.identity == PROPERTIES) else {
        return Ok(());
    };
    let NamespaceAtom::Items(properties) = &mut fields[index].value else {
        return Err("invalid property inventory".into());
    };
    if is_trait {
        if !properties.is_empty() {
            return Err("ordinary signature cannot omit trait property requirements".into());
        }
        fields.remove(index);
        return Ok(());
    }
    for property in properties {
        let fields = owner_mut(property).ok_or("invalid property signature")?;
        if let Some(index) = fields.iter().position(|field| field.identity == OWNERSHIP) {
            if fields[index].value != NamespaceAtom::Missing {
                return Err("ordinary signature cannot omit property ownership".into());
            }
            fields.remove(index);
        }
    }
    Ok(())
}

/// Restore the current ordinary profile's explicit absence, never infer a contract from a result type or spelling.
pub(crate) fn restore(value: &mut NamespaceAtom, extended: bool) -> Result<(), String> {
    if extended {
        return Ok(());
    }
    let Some(fields) = owner_mut(value) else { return Ok(()) };
    if fields.iter().any(|field| field.identity == REQUIRES) && !fields.iter().any(|field| field.identity == PROPERTIES)
    {
        fields.push(NamespaceField {
            identity: PROPERTIES,
            value: NamespaceAtom::Items(Vec::new()),
        });
    }
    let Some(NamespaceAtom::Items(properties)) = fields
        .iter_mut()
        .find(|field| field.identity == PROPERTIES)
        .map(|field| &mut field.value)
    else {
        return Ok(());
    };
    for property in properties {
        let fields = owner_mut(property).ok_or("invalid property signature")?;
        if !fields.iter().any(|field| field.identity == OWNERSHIP) {
            fields.insert(
                0,
                NamespaceField {
                    identity: OWNERSHIP,
                    value: NamespaceAtom::Missing,
                },
            );
        }
    }
    Ok(())
}

/// Borrow the declarations of one typed API module without opening any sibling contract fields.
fn declarations(value: &NamespaceAtom) -> &[NamespaceAtom] {
    let Some(fields) = owner(value) else { return &[] };
    match fields
        .iter()
        .find(|field| field.identity == DECLARATIONS)
        .map(|field| &field.value)
    {
        Some(NamespaceAtom::Items(items)) => items,
        _ => &[],
    }
}

/// A module selects the property dictionary only when one of its own declarations carries those facts.
pub(crate) fn module_extended(value: &NamespaceAtom) -> bool {
    declarations(value).iter().any(extended)
}

/// Project or restore each declaration once under the module's already selected typed dictionary.
pub(crate) fn module_fields(value: &mut NamespaceAtom, extended: bool, restoring: bool) -> Result<(), String> {
    let fields = owner_mut(value).ok_or("invalid API module")?;
    let Some(NamespaceAtom::Items(items)) = fields
        .iter_mut()
        .find(|field| field.identity == DECLARATIONS)
        .map(|field| &mut field.value)
    else {
        return Err("API module has no declarations".into());
    };
    for item in items {
        if restoring {
            restore(item, extended)?
        } else {
            project(item, extended)?
        }
    }
    Ok(())
}
