//! Close a demand-selected stored shape over the same checked fields used for ordinary reflection.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{FieldMetadata, ShapeDeclaration, ShapeVariant, StoredShape};
use incan_semantics_core::body_ir::{BodyIrModule, FieldMetadata as CheckedField, nominal_carrier_key};
use incan_semantics_core::record_identity::{CheckedRename, record_member_identity};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolOrigin};

use crate::decls::{planned_field, planned_lifecycle};
use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::nominal_symbol;
use crate::stored_types::{
    StoredDeclaration, StoredNominal, close_stored_slot, collection_spelling, composite_spelling, primitive_selector,
    reference_referent, result_variants, stored_nominal, stored_type, stored_type_with_budget,
};

/// Maximum retained structural text for one seed declaration. Oversized text is absent; consumers must refuse it or
/// derive canonical text from the complete field graph.
const MAX_SPELLING_BYTES: usize = 64 * 1024;

/// Describe one closed type. The closure is a flat, selector-ordered inventory with no repeated declaration.
pub(super) fn stored_shape(
    module: &BodyIrModule,
    constructors: &ConstructorIndex,
    ty: &IncanType,
) -> Result<StoredShape, String> {
    let mut shapes = Shapes {
        module,
        constructors,
        closure: BTreeMap::new(),
        selected: BTreeSet::new(),
    };
    let selector = shapes.nominal_selector(ty);
    if let Some(selector) = &selector {
        shapes.selected.insert(selector.clone());
    }
    let root = shapes.declaration(ty, selector)?;
    Ok(StoredShape {
        root,
        declarations: shapes.closure.into_values().collect(),
    })
}

/// The checked tables and the declaration selections already reached from this shape.
struct Shapes<'a> {
    module: &'a BodyIrModule,
    constructors: &'a ConstructorIndex,
    closure: BTreeMap<String, ShapeDeclaration>,
    selected: BTreeSet<String>,
}

impl Shapes<'_> {
    /// Build the complete record, independently of whether it has a persistent selector.
    fn declaration(&mut self, ty: &IncanType, selector: Option<String>) -> Result<ShapeDeclaration, String> {
        let mut remaining = MAX_SPELLING_BYTES;
        let spelling = self.spelling(ty, &mut Vec::new(), &mut remaining);
        let Some(nominal) = shape_nominal(self.module, self.constructors, ty) else {
            self.reach(ty)?;
            let mut shape = empty_declaration(ty.to_string(), spelling);
            if let Some(variants) = result_variants(ty) {
                for (name, payload) in variants {
                    shape.variants.push(ShapeVariant {
                        name: name.into(),
                        identity: record_member_identity(name).into_iter().map(i64::from).collect(),
                        renamed_from: Vec::new(),
                        renamed_from_lifecycle: None,
                        fields: vec![self.field(&positional_field(0, payload), payload)?],
                    });
                }
                shape
                    .variants
                    .sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
            }
            return Ok(shape);
        };
        let arguments = match &nominal {
            StoredNominal::Fields(_, arguments) | StoredNominal::Enum(_, arguments) => arguments,
        };
        for argument in *arguments {
            self.reach(argument)?;
        }
        match nominal {
            StoredNominal::Fields(declaration, arguments) => {
                if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
                    let inner = declaration
                        .field_types
                        .first()
                        .ok_or("stored newtype has no underlying type")?;
                    let closed = close_stored_slot(inner, &declaration.type_parameters, arguments)
                        .map_err(|_| "stored newtype has an open underlying type")?;
                    self.reach(&closed)?;
                    return Ok(empty_declaration(
                        declaration.canonical.declaration_name.clone(),
                        spelling,
                    ));
                }
                let identity = StoredDeclaration::model(declaration);
                let mut shape = named_declaration(identity, selector, spelling);
                let fields = declaration
                    .reflection_metadata
                    .as_deref()
                    .ok_or("stored model has no checked field metadata")?;
                shape.fields = self.model_fields(declaration, arguments, fields)?;
                Ok(shape)
            }
            StoredNominal::Enum(declaration, arguments) => {
                let identity = StoredDeclaration::enumeration(declaration);
                let mut shape = named_declaration(identity, selector, spelling);
                shape.variants = declaration
                    .variants
                    .iter()
                    .map(|variant| self.variant(&declaration.type_parameters, arguments, variant))
                    .collect::<Result<Vec<_>, _>>()?;
                shape
                    .variants
                    .sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
                Ok(shape)
            }
        }
    }

    /// Build every stored model field, with physical slots retained as positions and identity as visit order.
    fn model_fields(
        &mut self,
        declaration: &incan_semantics_core::body_ir::NominalDeclaration,
        arguments: &[IncanType],
        fields: &[CheckedField],
    ) -> Result<Vec<FieldMetadata>, String> {
        let mut complete = Vec::with_capacity(fields.len());
        for field in fields {
            let ty = declaration
                .field_types
                .get(field.position)
                .ok_or("stored field slot is missing")?;
            let ty = close_stored_slot(ty, &declaration.type_parameters, arguments)
                .map_err(|_| "stored field type is open")?;
            complete.push(self.field(field, &ty)?);
        }
        complete.sort_unstable_by(|left, right| left.record_identity.cmp(&right.record_identity));
        Ok(complete)
    }

    /// Use the variant's checked identity and retain each payload in its declared position.
    fn variant(
        &mut self,
        parameters: &[String],
        arguments: &[IncanType],
        variant: &incan_semantics_core::body_ir::EnumVariantDeclaration,
    ) -> Result<ShapeVariant, String> {
        let mut fields = Vec::with_capacity(variant.fields.len());
        for (position, ty) in variant.fields.iter().enumerate() {
            let ty = close_stored_slot(ty, parameters, arguments).map_err(|_| "stored payload type is open")?;
            let field = positional_field(position, &ty);
            fields.push(self.field(&field, &ty)?);
        }
        let (renamed_from, renamed_from_lifecycle) = rename_parts(variant.renamed_from.as_ref());
        Ok(ShapeVariant {
            name: variant.name.clone(),
            identity: variant.record_identity().into_iter().map(i64::from).collect(),
            renamed_from,
            renamed_from_lifecycle,
            fields,
        })
    }

    /// Follow the declarations named by this exact field's selector, if it has one.
    fn field(&mut self, field: &CheckedField, ty: &IncanType) -> Result<FieldMetadata, String> {
        let selector = stored_type(self.module, self.constructors, ty);
        if selector.is_ok() {
            self.reach(ty)?;
        }
        Ok(planned_field(field, Some(selector)))
    }

    /// Follow checked containers and transparent newtypes to the concrete persistent declarations they name.
    fn reach(&mut self, ty: &IncanType) -> Result<(), String> {
        if let Some((_, elements)) = composite(ty) {
            for element in elements {
                self.reach(element)?;
            }
            return Ok(());
        }
        let nominal = shape_nominal(self.module, self.constructors, ty);
        if let Some(referent) = nominal.as_ref().and_then(reference_referent) {
            return self.reach(referent.as_ref());
        }
        if let Some(StoredNominal::Fields(newtype, arguments)) = nominal
            && newtype.canonical.kind == SemanticSourceTargetKind::Newtype
            && let Some(inner) = newtype.field_types.first()
        {
            let closed = close_stored_slot(inner, &newtype.type_parameters, arguments)
                .map_err(|_| "stored newtype has an open underlying type")?;
            return self.reach(&closed);
        }
        if let Some(selector) = self.nominal_selector(ty)
            && self.selected.insert(selector.clone())
        {
            let declaration = self.declaration(ty, Some(selector.clone()))?;
            self.closure.insert(selector, declaration);
        }
        Ok(())
    }

    /// A top-level selector is present only for a model or enum with a persistent closed identity.
    fn nominal_selector(&self, ty: &IncanType) -> Option<String> {
        let nominal = shape_nominal(self.module, self.constructors, ty)?;
        if reference_referent(&nominal).is_some() {
            return None;
        }
        match nominal {
            StoredNominal::Fields(declaration, _) if declaration.canonical.kind != SemanticSourceTargetKind::Model => {
                None
            }
            _ => stored_type(self.module, self.constructors, ty).ok(),
        }
    }

    /// Fold exact canonical text while charging its final bytes before descending. Exhaustion leaves no partial text.
    /// Only active ancestors contribute a distance-based back-reference; a shared budget stops repeated DAG paths.
    fn spelling(&self, ty: &IncanType, active: &mut Vec<String>, remaining: &mut usize) -> Option<String> {
        match ty {
            IncanType::Primitive(primitive) => {
                let text = primitive_selector(primitive)?;
                charge_spelling(remaining, text.len())?;
                return Some(text);
            }
            IncanType::Decimal { precision, scale } => {
                let text = format!("decimal<{precision},{scale}>");
                charge_spelling(remaining, text.len())?;
                return Some(text);
            }
            _ => {}
        }
        if let Some((kind, components)) = composite(ty) {
            charge_composite(remaining, kind, components.len())?;
            let components = components
                .iter()
                .map(|component| self.spelling(component, active, remaining))
                .collect::<Option<Vec<_>>>()?;
            return Some(composite_spelling(kind, components));
        }
        let nominal = shape_nominal(self.module, self.constructors, ty)?;
        if reference_referent(&nominal).is_some() {
            return stored_type_with_budget(self.module, self.constructors, ty, remaining).ok();
        }
        let (identity, arguments) = match &nominal {
            StoredNominal::Fields(declaration, arguments) => (&declaration.canonical, arguments),
            StoredNominal::Enum(declaration, arguments) => (&declaration.canonical, arguments),
        };
        let carrier = nominal_symbol(&nominal_carrier_key(identity)?, arguments);
        if let Some(distance) = active.iter().rev().position(|ancestor| ancestor == &carrier) {
            let text = format!("backref<{}>", distance + 1);
            charge_spelling(remaining, text.len())?;
            return Some(text);
        }
        active.push(carrier);
        let spelling = self.nominal_spelling(nominal, active, remaining);
        active.pop();
        spelling
    }

    /// Charge each enclosing record, variant and field before expanding its children, preserving canonical order.
    fn nominal_spelling(
        &self,
        nominal: StoredNominal<'_>,
        active: &mut Vec<String>,
        remaining: &mut usize,
    ) -> Option<String> {
        match nominal {
            StoredNominal::Fields(declaration, arguments) => {
                let close = |ty| close_stored_slot(ty, &declaration.type_parameters, arguments).ok();
                if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
                    let inner = close(declaration.field_types.first()?)?;
                    return self.spelling(&inner, active, remaining);
                }
                let fields = declaration.reflection_metadata.as_ref()?;
                charge_composite(remaining, "record", fields.len())?;
                let mut fields = fields.iter().collect::<Vec<_>>();
                fields.sort_unstable_by(|left, right| left.record_identity.cmp(&right.record_identity));
                let entries = fields
                    .into_iter()
                    .map(|field| {
                        let ty = close(declaration.field_types.get(field.position)?)?;
                        let absent = if composite(&ty).is_some_and(|(kind, _)| kind == "option") {
                            "none"
                        } else if field.default_is_empty {
                            "empty"
                        } else {
                            "required"
                        };
                        let prefix = field_spelling(field, absent, "");
                        charge_spelling(remaining, prefix.len())?;
                        let spelling = self.spelling(&ty, active, remaining)?;
                        Some(prefix + &spelling)
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(composite_spelling("record", entries))
            }
            StoredNominal::Enum(declaration, arguments) => {
                charge_composite(remaining, "enum", declaration.variants.len())?;
                let mut variants = declaration
                    .variants
                    .iter()
                    .map(|variant| (variant.record_identity(), variant))
                    .collect::<Vec<_>>();
                variants.sort_unstable_by_key(|(identity, _)| *identity);
                let entries = variants
                    .into_iter()
                    .map(|(identity, variant)| {
                        let identity = hex::encode(identity);
                        charge_composite(remaining, &identity, variant.fields.len())?;
                        let payload = variant
                            .fields
                            .iter()
                            .enumerate()
                            .map(|(position, ty)| {
                                let ty = close_stored_slot(ty, &declaration.type_parameters, arguments).ok()?;
                                let field = positional_field(position, &ty);
                                let prefix = field_spelling(&field, "required", "");
                                charge_spelling(remaining, prefix.len())?;
                                let spelling = self.spelling(&ty, active, remaining)?;
                                Some(prefix + &spelling)
                            })
                            .collect::<Option<Vec<_>>>()?;
                        Some(composite_spelling(&identity, payload))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(composite_spelling("enum", entries))
            }
        }
    }
}

/// Find a source model, enum or newtype only through the exact retained layout and closed arguments.
fn shape_nominal<'a>(
    module: &'a BodyIrModule,
    constructors: &ConstructorIndex,
    ty: &'a IncanType,
) -> Option<StoredNominal<'a>> {
    let (base, arguments) = match ty {
        IncanType::Named(base) => (base.as_str(), [].as_slice()),
        IncanType::Generic { base, args } => (base.as_str(), args.as_slice()),
        _ => return None,
    };
    let nominal = stored_nominal(module, constructors, base, arguments)?;
    let identity = match &nominal {
        StoredNominal::Fields(declaration, _)
            if matches!(
                declaration.canonical.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Newtype
            ) =>
        {
            &declaration.canonical
        }
        StoredNominal::Enum(declaration, _) => &declaration.canonical,
        _ => return None,
    };
    matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }).then_some(nominal)
}

/// Read the checked elements of a structural container without treating a nominal's binders as its fields.
pub(super) fn composite(ty: &IncanType) -> Option<(&'static str, &[IncanType])> {
    match ty {
        IncanType::Tuple(elements) => Some(("tuple", elements)),
        IncanType::Generic { args, .. } if ty.is_union() => Some(("union", args)),
        IncanType::Generic { base, args } => Some((collection_spelling(base)?, args)),
        _ => None,
    }
}

/// Expose an underlying type or builtin spelling without assigning a nominal identity to it.
fn empty_declaration(name: String, spelling: Option<String>) -> ShapeDeclaration {
    ShapeDeclaration {
        name,
        identity: None,
        renamed_from: Vec::new(),
        renamed_from_lifecycle: None,
        selector: None,
        spelling,
        fields: Vec::new(),
        variants: Vec::new(),
        identity_absence: None,
    }
}

/// Preserve diagnostic and persistent identities independently of the concrete structural spelling.
fn named_declaration(
    declaration: StoredDeclaration<'_>,
    selector: Option<String>,
    spelling: Option<String>,
) -> ShapeDeclaration {
    let mut result = empty_declaration(declaration.symbol.declaration_name.clone(), spelling);
    result.identity = declaration
        .identity()
        .ok()
        .map(|bytes| bytes.into_iter().map(i64::from).collect());
    (result.renamed_from, result.renamed_from_lifecycle) = rename_parts(declaration.rename);
    result.selector = selector;
    result.identity_absence = declaration.absence.map(|absence| absence.detail().to_owned());
    result
}

/// Preserve both chronological names and the source-checked lifecycle labels.
fn rename_parts(rename: Option<&CheckedRename>) -> (Vec<String>, Option<incan_mir_plan_native::FieldLifecycle>) {
    rename.map_or((Vec::new(), None), |rename| {
        (rename.names.clone(), planned_lifecycle(&rename.lifecycle))
    })
}

/// Give positional enum payloads the same identity and carrier as model fields.
fn positional_field(position: usize, ty: &IncanType) -> CheckedField {
    let name = position.to_string();
    CheckedField {
        record_identity: record_member_identity(&name).to_vec(),
        name,
        record_canonical: true,
        renamed_from: Vec::new(),
        renamed_from_lifecycle: None,
        position,
        default_is_empty: false,
        alias: None,
        description: None,
        type_name: ty.to_string(),
        has_default: false,
    }
}

/// Spell the record-hash inputs for one field, independently of its source name and position.
fn field_spelling(field: &CheckedField, absent: &str, spelling: &str) -> String {
    format!(
        "{}:{}:{absent}:{spelling}",
        hex::encode(&field.record_identity),
        field.record_canonical
    )
}

/// Reserve final text bytes before allocating a fragment or visiting its children.
fn charge_spelling(remaining: &mut usize, bytes: usize) -> Option<()> {
    *remaining = remaining.checked_sub(bytes)?;
    Some(())
}

/// Count a constructor's name, angle brackets and separators without constructing child text.
fn charge_composite(remaining: &mut usize, kind: &str, count: usize) -> Option<()> {
    charge_spelling(remaining, kind.len())?;
    charge_spelling(remaining, 2)?;
    charge_spelling(remaining, count.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::{MAX_SPELLING_BYTES, Shapes, stored_shape};
    use crate::native_type_identity::constructor_index;
    use incan_semantics_core::body_ir::BodyIrModule;
    use incan_semantics_core::{IncanPrimitiveType, IncanType};
    use std::collections::{BTreeMap, BTreeSet};

    /// Exact-length output is retained, overflow stops, and independent declarations receive fresh allowances.
    #[test]
    fn structural_spelling_retains_only_complete_bounded_text() -> Result<(), String> {
        let module = BodyIrModule::declarations_only("app".into());
        let constructors = constructor_index(&module.nominal_declarations);
        let shapes = Shapes {
            module: &module,
            constructors: &constructors,
            closure: BTreeMap::new(),
            selected: BTreeSet::new(),
        };
        let integer = IncanType::Primitive(IncanPrimitiveType::Int);
        let ty = IncanType::Tuple(vec![integer.clone(), integer.clone()]);
        for (limit, expected) in [(13, None), (14, Some("tuple<i64,i64>")), (15, Some("tuple<i64,i64>"))] {
            let mut remaining = limit;
            assert_eq!(
                shapes.spelling(&ty, &mut Vec::new(), &mut remaining).as_deref(),
                expected
            );
        }
        let float = IncanType::Primitive(IncanPrimitiveType::Float);
        let union = |items| incan_semantics_core::generic(incan_lang::lang::types::UNION_TYPE_NAME.into(), items);
        let first = stored_shape(&module, &constructors, &union(vec![integer.clone(), float.clone()]))?;
        let second = stored_shape(&module, &constructors, &union(vec![float, integer.clone()]))?;
        assert_eq!(first.root.spelling, second.root.spelling);
        assert!(first.root.spelling.is_some());
        let mut elements = vec![integer.clone(); (MAX_SPELLING_BYTES - 6) / 4];
        for element in elements.iter_mut().take((MAX_SPELLING_BYTES - 6) % 4) {
            *element = IncanType::Primitive(IncanPrimitiveType::Float);
        }
        let exact = stored_shape(&module, &constructors, &IncanType::Tuple(elements.clone()))?;
        assert_eq!(exact.root.spelling.as_ref().map(String::len), Some(MAX_SPELLING_BYTES));
        elements.push(integer);
        assert!(
            stored_shape(&module, &constructors, &IncanType::Tuple(elements))?
                .root
                .spelling
                .is_none()
        );
        assert_eq!(
            stored_shape(&module, &constructors, &ty)?.root.spelling.as_deref(),
            Some("tuple<i64,i64>")
        );
        Ok(())
    }
}
