//! Recognize explicit copies of source enums and models whose entire storage uses compiler-owned Clone operations.

use super::{BodyBuilder, CollectionTypeId, HirSourceSpan, IncanType, SemanticSourceTargetKind, bir, parameter_types};
use incan_lang::lang::{derives, standard_packages, stdlib, trait_bounds, traits};
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};
use std::collections::HashSet;

impl BodyBuilder<'_, '_> {
    /// Retain the checked call site when an enum or model clone can become a last-use move or a cursor loan. Foreign
    /// layouts and authored clone implementations supply no proof, even when the method is named `clone`.
    pub(super) fn retain_unobservable_clone(
        &mut self,
        target: &bir::MethodTarget,
        arguments: &[bir::ArgumentElement],
        result: &IncanType,
        span: HirSourceSpan,
    ) {
        let [bir::ArgumentElement::One(bir::Operand::Place(read))] = arguments else {
            return;
        };
        let Some(local) = read.place.local_id().and_then(|id| self.locals.get(id.index())) else {
            return;
        };
        let whole_owner = read.place.projection.is_empty() && &local.ty == result;
        let stable_view = !matches!(local.origin, bir::LocalOrigin::Temporary)
            && if read.place.projection.is_empty() {
                matches!(&local.ty, IncanType::Ref(inner) if inner.as_ref() == result)
            } else {
                read.place
                    .projection
                    .iter()
                    .all(|step| matches!(step, bir::PlaceElem::Field { .. }))
            };
        if !(whole_owner || stable_view)
            || read.fact != bir::OwnershipFact::Borrow
            || !matches!(result, IncanType::Named(_))
            || !target.canonical.as_ref().is_some_and(derived_clone_slot)
        {
            return;
        }
        if self.clone_storage_has_no_effect(result, &mut HashSet::new()) {
            self.unobservable_clone_calls.insert(span);
        }
    }

    /// Verify the complete source layout. A recursive occurrence has the same checked implementation, so one
    /// traversal of its variants or fields suffices. Unresolved, external and parameterized layouts remain effectful.
    fn clone_storage_has_no_effect<'a>(&'a self, ty: &IncanType, visited: &mut HashSet<&'a CanonicalSymbolId>) -> bool {
        if matches!(ty, IncanType::Primitive(_)) {
            return true;
        }
        if let Some((CollectionTypeId::List, [element])) = ty.collection() {
            return self.clone_storage_has_no_effect(element, visited);
        }
        let IncanType::Named(name) = ty else {
            return false;
        };
        let Some(identity) = parameter_types::retained_nominal_identity(name, self.type_info) else {
            return false;
        };
        let Some((canonical, fields)) = self.derived_clone_layout(identity) else {
            return false;
        };
        !visited.insert(canonical)
            || fields
                .into_iter()
                .all(|field| self.clone_storage_has_no_effect(field, visited))
    }

    /// The fields of a source enum or model whose Clone is derived: no native item, linked witness or type parameter.
    fn derived_clone_layout(&self, identity: &CanonicalSymbolId) -> Option<(&CanonicalSymbolId, Vec<&IncanType>)> {
        let derived = |native_item: &str, linked: bool, parameters: bool, derived: &[String]| {
            native_item.is_empty()
                && !linked
                && !parameters
                && derived
                    .iter()
                    .any(|name| derives::from_str(name) == Some(derives::DeriveId::Clone))
        };
        if let Some(layout) = self.local_enum_declarations.get(identity) {
            let parameters = !layout.type_parameters.is_empty() || !layout.native_type_arguments.is_empty();
            let fields = layout.variants.iter().flat_map(|variant| &variant.fields).collect();
            return derived(
                &layout.native_item,
                layout.linked_layout_witness.is_some(),
                parameters,
                &layout.derives,
            )
            .then_some((&layout.canonical, fields));
        }
        let layout = self
            .local_nominal_declarations
            .values()
            .find(|layout| &layout.canonical == identity)?;
        let parameters = !layout.type_parameters.is_empty() || !layout.native_type_arguments.is_empty();
        derived(
            &layout.native_item,
            layout.linked_layout_witness.is_some(),
            parameters,
            &layout.derives,
        )
        .then(|| (&layout.canonical, layout.field_types.iter().collect()))
    }
}

/// Authenticate the registry's Clone slot in either the source standard namespace or its compiled provider.
fn derived_clone_slot(identity: &CanonicalSymbolId) -> bool {
    if identity.kind != SemanticSourceTargetKind::Method
        || identity.declaration_name != trait_bounds::rust::CLONE_METHOD
    {
        return false;
    }
    let Some(segments) = stdlib::trait_method_module_segments(traits::as_str(traits::TraitId::Clone)) else {
        return false;
    };
    match &identity.origin {
        SymbolOrigin::Module(path) => path == &segments,
        SymbolOrigin::Package { library, module_path } => {
            let [_, root, ..] = segments.as_slice() else {
                return false;
            };
            module_path == &segments[1..]
                && standard_packages::standard_package_namespace_policy(library)
                    .is_some_and(|policy| policy.namespace_roots.contains(&root.as_str()))
        }
        _ => false,
    }
}
