//! Admit alternative native-plan root contracts once, then enforce the selected exact description closure.

use std::sync::OnceLock;

use super::{AdmittedRow, Budget, MAX_RECORD_BYTES, RowRequest, Schema, Wire, require_row_length, settle};

/// A fixed set of alternative root contracts admitted together before the written root selects its exact closure.
pub(crate) struct SchemaFamily {
    roots: &'static [(&'static [u8], &'static Schema)],
    prepared: OnceLock<FamilyDescriptions>,
}

/// Deduplicated description bytes and each root's permitted supplied slots, prepared once for this schema family.
#[derive(Default)]
struct FamilyDescriptions {
    supplied: Vec<Vec<u8>>,
    /// Each pair identifies one supplied description and the selected closure's shape it describes.
    roots: Vec<Vec<(usize, usize)>>,
}

impl FamilyDescriptions {
    /// Share equal immutable D descriptions across roots without changing their per-root admission authority.
    fn supply(&mut self, encoded: &[u8]) -> usize {
        if let Some(slot) = self.supplied.iter().position(|known| known == encoded) {
            return slot;
        }
        let slot = self.supplied.len();
        self.supplied.push(encoded.to_vec());
        slot
    }
}

impl SchemaFamily {
    /// Keep a bounded, static root roster; description preparation is deferred until the first read.
    pub(crate) const fn new(roots: &'static [(&'static [u8], &'static Schema)]) -> Self {
        Self {
            roots,
            prepared: OnceLock::new(),
        }
    }

    /// Prepare one deduplicated supply while retaining every root's exact shape and revision membership.
    fn descriptions(&self) -> &FamilyDescriptions {
        self.prepared.get_or_init(|| {
            let mut family = FamilyDescriptions::default();
            for (_, schema) in self.roots {
                let mut allowed = Vec::new();
                for (shape, encoded) in schema.descriptions().iter().enumerate() {
                    allowed.push((family.supply(encoded), shape));
                }
                for (revision, encoded) in schema
                    .revisions
                    .iter()
                    .chain(schema.scoped_revisions)
                    .zip(schema.revised_descriptions())
                {
                    if let Some(shape) = schema
                        .shapes
                        .iter()
                        .position(|shape| shape.selector == revision.shape.selector)
                    {
                        allowed.push((family.supply(encoded), shape));
                    }
                }
                family.roots.push(allowed);
            }
            family
        })
    }

    /// Admit and materialize an alternative root once, retaining the exact dictionary contract of the selected root.
    ///
    /// The one owned input copy is the same backing required by a single ordinary wire read. All supplied schemas
    /// participate in that admission; no selector sniffing, decoder retries, or per-candidate input copies occur.
    pub(crate) fn read(&self, encoded: &[u8]) -> Result<(usize, Wire), String> {
        // ---- Shared input and schema admission ----
        require_row_length(encoded.len(), MAX_RECORD_BYTES)?;
        let family = self.descriptions();
        #[cfg(test)]
        FAMILY_INPUT_COPIES.with(|latest| {
            let (copies, bytes) = latest.get();
            latest.set((copies + 1, bytes + encoded.len()));
        });
        let mut request = RowRequest::new(encoded.to_vec(), false, true);
        for description in &family.supplied {
            request.supply(description.clone());
        }
        let mut budget = Budget::graph();
        request.allow(budget.bytes, budget.elements, budget.depth);
        let admission = request.admit();
        settle(
            &mut budget,
            (admission.bytes_charged, admission.elements_charged),
            &admission.category,
            admission.offset,
        )?;
        if !admission.admitted() || admission.records != 1 {
            return Err("native plan request requires one admitted root".into());
        }

        // ---- Exact closure of the authenticated root ----
        let selector = admission.key(0);
        let root = self
            .roots
            .iter()
            .position(|(known, _)| *known == selector.as_slice())
            .ok_or("unexpected native plan request root")?;
        let schema = self.roots[root].1;
        let count = admission.description_count();
        if usize::try_from(count).ok() != Some(schema.len()) {
            return Err("native plan request has another declaration closure".into());
        }
        let mut seen = vec![false; schema.len()];
        for written in 0..count {
            let supplied = usize::try_from(admission.reference_index(written))
                .map_err(|_| "native plan request requires referenced compiler descriptions")?;
            let (_, shape) = family.roots[root]
                .iter()
                .find(|(known, _)| *known == supplied)
                .ok_or("native plan request uses a description outside its root closure")?;
            let covered = seen
                .get_mut(*shape)
                .ok_or("native plan request has an invalid shape slot")?;
            if std::mem::replace(covered, true) {
                return Err("native plan request repeats a declaration in its closure".into());
            }
        }

        // ---- One logical projection ----
        let (_, value) = AdmittedRow { admission, budget }.read_root()?;
        Ok((root, value))
    }
}

#[cfg(test)]
thread_local! {
    static FAMILY_INPUT_COPIES: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Take this test thread's complete-input copy count and bytes for schema-family reads.
#[cfg(test)]
pub(crate) fn take_family_input_copies() -> (usize, usize) {
    FAMILY_INPUT_COPIES.with(|latest| latest.replace((0, 0)))
}
