//! The request-local index of supplied Crumb descriptions in discovery order.

use std::collections::HashMap;

use super::{Budget, Meta, Refused, Stored, admit, get, invalid_as, validate_selectors};

/// Index the consumed prefix of the caller's descriptions by borrowed K, without visiting an unused suffix.
pub(super) struct ReferenceDescriptions<'a> {
    supplied: &'a [Meta],
    next: usize,
    selectors: HashMap<&'a [u8], Candidates>,
}

/// Supplied slots for one selector, kept in caller order.
struct Candidates {
    first: usize,
    additional: Vec<usize>,
}

impl<'a> ReferenceDescriptions<'a> {
    /// Start with the caller's complete closure and allocate the index only when a reference uses it.
    pub(super) fn new(supplied: &'a [Meta]) -> Self {
        Self {
            supplied,
            next: 0,
            selectors: HashMap::new(),
        }
    }

    /// Resolve exactly K and D in caller order. A malformed candidate encountered before a match keeps its refusal.
    pub(super) fn resolve(
        &mut self,
        key: &[u8],
        digest: &[u8],
        kinds: &[(String, bool)],
        budget: &mut Budget,
    ) -> Result<Stored, Refused> {
        let known = self.selectors.get(key);
        if let Some(known) = known {
            for position in std::iter::once(known.first).chain(known.additional.iter().copied()) {
                let candidate = &self.supplied[position];
                if let Some(admitted) = matching_description(candidate, position, digest, kinds, budget)? {
                    return Ok(admitted);
                }
            }
        }
        let mut found_key = known.is_some();
        while let Some(candidate) = self.supplied.get(self.next) {
            let position = self.next;
            budget.elements(1)?;
            let Some(Meta::Binary(selector)) = get(candidate, "nominal") else {
                return Err("invalid_description");
            };
            self.next += 1;
            self.selectors
                .entry(selector)
                .and_modify(|known| known.additional.push(position))
                .or_insert_with(|| Candidates {
                    first: position,
                    additional: Vec::new(),
                });
            if selector == key {
                found_key = true;
                if let Some(admitted) = matching_description(candidate, position, digest, kinds, budget)? {
                    return Ok(admitted);
                }
            }
        }
        Err(if found_key {
            "description_mismatch"
        } else {
            "missing_description"
        })
    }
}

/// Admit only candidates that name the requested K, before comparing their complete D digest.
fn matching_description(
    candidate: &Meta,
    position: usize,
    digest: &[u8],
    kinds: &[(String, bool)],
    budget: &mut Budget,
) -> Result<Option<Stored>, Refused> {
    validate_selectors(candidate, kinds, budget)?;
    let mut parsed =
        admit(candidate.clone(), false, kinds, budget).map_err(|kind| invalid_as(kind, "invalid_description"))?;
    parsed.supplied = Some(position);
    Ok((parsed.digest == digest).then_some(parsed))
}
