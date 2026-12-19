//! Open native providers retain their already placed callable products in the checked owner roster.

use std::collections::BTreeMap;
use std::sync::Arc;

use incan_mir_plan_native::{FunctionSlot, fold_function_slots};
use incan_semantics_core::{CanonicalSymbolId, body_ir::BodyIrModule};

use super::{OrdinaryDeclarationTables, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};
use crate::lowering::Inventories;
use crate::native_type_identity::ConstructorIndex;
use crate::{OpenDeclaration, OpenSourceTrait};

/// Source layouts needed until the defining Loaf settles its open Rust declarations.
pub(super) struct OpenLayoutScope {
    constructors: Arc<ConstructorIndex>,
    source: Arc<BodyIrModule>,
}

impl OpenLayoutScope {
    /// Keep the compiler's existing immutable template owners until open callables are selected.
    pub(super) fn new(constructors: Arc<ConstructorIndex>, source: Arc<BodyIrModule>) -> Self {
        Self { constructors, source }
    }
}

impl PreparedOrdinaryFrames {
    /// Place the defining Loaf's selected open native bodies once and grant their exact products to the
    /// same native consumer as ordinary checked owners.
    pub fn publish_open_callables(
        &mut self,
        tables: &mut OrdinaryDeclarationTables,
        declarations: &BTreeMap<CanonicalSymbolId, OpenDeclaration>,
        source_traits: &BTreeMap<CanonicalSymbolId, OpenSourceTrait>,
        modules: &[BodyIrModule],
        sources: &[String],
        files: &[String],
    ) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        let scope = self
            .open_scope
            .take()
            .ok_or("open callables require the checked defining Loaf's layout scope")?;
        let mut inventory = Inventories::default();
        let initial_carriers = self.intrinsics.len();
        let refusals = crate::open_callables::publish(
            declarations,
            source_traits,
            &scope.constructors,
            modules,
            &scope.source,
            &self.context,
            &self.program,
            sources,
            files,
            &mut self.intrinsics,
            &mut inventory,
        )?;
        let mut carriers = self.intrinsics[initial_carriers..].to_vec();
        crate::decls::publish_local_layouts(&mut [], &mut carriers);
        fold_function_slots(
            &mut inventory.functions,
            &mut [],
            &mut carriers,
            &mut inventory.externals,
            tables.source_enums,
        )?;
        tables.enums.extend(carriers);
        crate::frame_instances::merge_indexed(&mut tables.externals, &mut tables.external_index, inventory.externals)?;
        tables.exports.extend(inventory.open_exports);
        tables.open_traits = inventory.open_traits;
        let mut positions = self
            .pending
            .iter()
            .enumerate()
            .map(|(position, owner)| (Arc::clone(&owner.name), position))
            .collect();
        for product in inventory.functions {
            let source = self
                .files
                .iter()
                .position(|file| file == product.span.file.as_str())
                .ok_or("open callable product has no checked source position")?;
            PendingFrame {
                name: Arc::from(product.name.as_str()),
                source,
                runtime_inputs: Vec::new(),
                declaration: Some(OrdinaryRecipe::Open(product)),
            }
            .admit(&mut positions, &mut self.pending)?;
        }
        Ok(refusals)
    }

    /// Lend the header and effect index of an already placed open generic.
    pub fn open_product(&self, position: usize) -> Option<&FunctionSlot> {
        match self.pending.get(position)?.declaration.as_ref()? {
            OrdinaryRecipe::Open(product) => Some(product),
            _ => None,
        }
    }

    /// Move the selected open product to rustc, which verifies it against the separately admitted header.
    pub fn claim_open_product(&mut self, position: usize) -> Option<FunctionSlot> {
        let owner = self.pending.get_mut(position)?;
        if !matches!(owner.declaration, Some(OrdinaryRecipe::Open(_))) {
            return None;
        }
        match owner.declaration.take()? {
            OrdinaryRecipe::Open(product) => Some(product),
            _ => None,
        }
    }
}
