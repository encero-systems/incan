//! Provider-owned generic enum templates and their closed native aliases.
//!
//! A compiled library publishes each generic enum it keeps once, as a template over its own type parameters. Every
//! closed instance the library lowered, such as `Pair[int]`, becomes an alias of that template with exact type
//! arguments, so a consumer that names `Pair[int]` reaches the provider's storage rather than a second copy of the
//! type.

use std::collections::{HashMap, HashSet};

use crate::decls::has_derive;
use incan_lang::lang::derives::{self, DeriveId};
use incan_mir_plan_native::{
    EnumDeclaration, GenericEnumDeclaration, GenericEnumVariant, PlanType, source_span as plan_span,
};
use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::{BodyIrModule, EnumDeclaration as SourceEnumDeclaration};

use crate::generic_layouts::{generic_field_type, referenced_templates};
use crate::layout_types::native_source_type;
use crate::native_type_identity::ConstructorIndex;
use crate::symbols::model_symbol;

/// The generic enum templates a library publishes; each closed instance's entry in `layouts` becomes their alias.
///
/// 1. Publish a template only for a generic source enum the library exports, lowers an instance of, or names from
///    another template.
/// 2. Describe its variants over its own type parameters.
/// 3. Point each closed instance at it, and give the template the derives its declaration and instances carry.
pub fn generic_enums(
    constructors: &ConstructorIndex,
    source: &BodyIrModule,
    closed: &BodyIrModule,
    layouts: &mut [EnumDeclaration],
    intrinsics: &[EnumDeclaration],
    file: &str,
) -> Result<Vec<GenericEnumDeclaration>, String> {
    let generic = || {
        source
            .enum_declarations
            .iter()
            .filter(|declaration| !declaration.type_parameters.is_empty() && declaration.native_item.is_empty())
    };
    if generic().next().is_none() {
        return Ok(Vec::new());
    }
    let referenced: HashSet<_> = referenced_templates(source).into_iter().collect();
    let mut instances: HashMap<&CanonicalSymbolId, Vec<&SourceEnumDeclaration>> = HashMap::new();
    for instance in &closed.enum_declarations {
        instances.entry(&instance.canonical).or_default().push(instance);
    }
    let mut positions = None;
    let mut templates = Vec::new();
    for declaration in generic() {
        // 1. A private template nothing lowers or names stays in the source.
        let instances = instances.get(&declaration.canonical).map_or(&[][..], Vec::as_slice);
        if instances.is_empty() && !declaration.public && !referenced.contains(&declaration.carrier_name()) {
            continue;
        }
        // 2. Fields keep their order and name the template's parameters, not an instance's arguments.
        let variants = template_variants(constructors, source, declaration)?;
        // 3. Aliasing changes the instances' layouts in place and reports the derives they had.
        let derives = alias_instances(
            constructors,
            declaration,
            instances,
            closed,
            (&mut positions, layouts),
            intrinsics,
        )?;
        templates.push(GenericEnumDeclaration {
            name: declaration.carrier_name(),
            parameters: declaration.type_parameters.clone(),
            variants,
            derives,
            span: plan_span(file, 1, 1),
        });
    }
    Ok(templates)
}

/// Each variant of `declaration`, its fields typed over the declaration's own type parameters.
fn template_variants(
    constructors: &ConstructorIndex,
    source: &BodyIrModule,
    declaration: &SourceEnumDeclaration,
) -> Result<Vec<GenericEnumVariant>, String> {
    let mut variants = Vec::with_capacity(declaration.variants.len());
    for variant in &declaration.variants {
        let mut fields = Vec::with_capacity(variant.fields.len());
        for field in &variant.fields {
            fields.push(generic_field_type(
                constructors,
                source,
                field,
                &declaration.type_parameters,
            )?);
        }
        variants.push(GenericEnumVariant {
            name: variant.name.clone(),
            fields,
        });
    }
    Ok(variants)
}

/// Turn each closed instance's layout into an alias of the template, and return the template's derives.
///
/// The template derives what the declaration derives, except `Display`, plus whatever an instance's layout derives. An
/// alias names the template's storage with exact type arguments and has no derives of its own except `Copy`, which it
/// keeps when its own layout is Copy, as a layout naming any library item does.
fn alias_instances(
    constructors: &ConstructorIndex,
    declaration: &SourceEnumDeclaration,
    instances: &[&SourceEnumDeclaration],
    closed: &BodyIrModule,
    (positions, layouts): (&mut Option<HashMap<String, Vec<usize>>>, &mut [EnumDeclaration]),
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<String>, String> {
    let mut derives: Vec<String> = declaration
        .derives
        .iter()
        .filter(|derive| derives::from_str(derive) != Some(DeriveId::Display))
        .cloned()
        .collect();
    let library_item = format!("crate::{}", declaration.carrier_name());
    if instances.is_empty() {
        return Ok(derives);
    }
    let positions = positions.get_or_insert_with(|| {
        let mut positions = HashMap::<_, Vec<usize>>::new();
        for (position, layout) in layouts.iter().enumerate() {
            positions.entry(layout.name.clone()).or_default().push(position);
        }
        positions
    });
    for instance in instances {
        let arguments = instance_arguments(constructors, closed, instance, intrinsics)?;
        let name = model_symbol(&instance.carrier_name());
        let Some((&last, others)) = positions.get(&name).and_then(|positions| positions.split_last()) else {
            continue;
        };
        for &position in others {
            alias_layout(&mut layouts[position], &library_item, arguments.clone(), &mut derives);
        }
        alias_layout(&mut layouts[last], &library_item, arguments, &mut derives);
    }
    Ok(derives)
}

/// Bind one native alias and collect its existing derives for the owning template.
fn alias_layout(layout: &mut EnumDeclaration, item: &str, arguments: Vec<PlanType>, derives: &mut Vec<String>) {
    for derive in &layout.derives {
        if !derives.contains(derive) {
            derives.push(derive.clone());
        }
    }
    layout.library_item.clear();
    layout.library_item.push_str(item);
    layout.library_type_arguments = arguments;
    layout.derives = if has_derive(&layout.derives, DeriveId::Copy) {
        vec![derives::as_str(DeriveId::Copy).to_string()]
    } else {
        Vec::new()
    };
}

/// The exact native type arguments of one closed instance, which its alias applies to the template.
fn instance_arguments(
    constructors: &ConstructorIndex,
    closed: &BodyIrModule,
    instance: &SourceEnumDeclaration,
    intrinsics: &[EnumDeclaration],
) -> Result<Vec<PlanType>, String> {
    // An argument is resolved without the closed module's union carriers.
    let mut arguments = Vec::with_capacity(instance.native_type_arguments.len());
    for argument in &instance.native_type_arguments {
        arguments.push(native_source_type(
            constructors,
            &closed.nominal_declarations,
            &closed.enum_declarations,
            &[],
            argument,
            intrinsics,
            "",
        )?);
    }
    Ok(arguments)
}
