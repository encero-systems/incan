//! Project exact closed-set inclusion from the checker's admitted operand and return types.

use incan_semantics_core::{IncanType, body_ir::TryErrorRouting};

use super::TypeCheckInfo;

impl TypeCheckInfo {
    /// Select destination members from checked channel types. Equality uses qualified nominal heads and checked
    /// generic arguments, so implicit numeric compatibility or a matching short case name grants no conversion.
    pub(crate) fn checked_try_error_routing(&self, source: &IncanType, destination: &IncanType) -> TryErrorRouting {
        if source == destination {
            return TryErrorRouting::SameType {
                error_type: source.clone(),
            };
        }
        let source = self.qualify_semantic_type(source.clone());
        let destination = self.qualify_semantic_type(destination.clone());
        if source == destination {
            return TryErrorRouting::SameType { error_type: source };
        }
        if let Some(targets) = destination.union_members() {
            let remap = TryErrorRouting::closed_members(&source)
                .iter()
                .map(|member| {
                    let index = targets.iter().position(|target| target == member)?;
                    u64::try_from(index).ok()
                })
                .collect::<Option<Vec<_>>>();
            if let Some(destination_members) = remap
                && TryErrorRouting::valid_closed_set_widening(&source, &destination, &destination_members)
            {
                return TryErrorRouting::ClosedSetWidening {
                    source_error_type: source,
                    destination_error_type: destination,
                    destination_members,
                };
            }
        }
        TryErrorRouting::ConversionRequired {
            source_error_type: source,
            destination_error_type: destination,
        }
    }
}
