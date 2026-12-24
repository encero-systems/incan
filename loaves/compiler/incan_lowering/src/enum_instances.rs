//! Concrete enum payload layouts selected from checked Body IR declaration binders and uses.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{BodyIrModule, EnumDeclaration};

use crate::nominal_frames::declaration_storage;
use crate::nominal_instances::nominal_symbol;
use crate::type_parameters::substitute;

/// One enum declaration, by its position among the module's enum declarations, and its closed checked arguments, with
/// a dependency lineage for recursion refusal.
struct EnumInstance {
    position: usize,
    arguments: Arc<[IncanType]>,
    ancestors: Vec<String>,
}

/// Closed enum uses indexed by declaration position and arguments, in their original discovery order.
#[derive(Default)]
struct EnumInstances {
    arguments: HashMap<usize, HashSet<Arc<[IncanType]>>>,
    ordered: Vec<EnumInstance>,
}

impl EnumInstances {
    /// Queue the first occurrence of this layout, sharing its arguments with the membership index.
    ///
    /// A use of a layout already queued adds nothing, so an enum can hold itself at a layout its own arguments name. A
    /// new layout of an ancestor is refused, because its payload can grow at every step.
    fn retain(
        &mut self,
        declaration: &EnumDeclaration,
        position: usize,
        arguments: &[IncanType],
        ancestors: &[String],
    ) -> Result<(), String> {
        let known = self.arguments.entry(position).or_default();
        if known.contains(arguments) {
            return Ok(());
        }
        if ancestors.contains(&declaration.canonical.render_compact()) {
            return Err(format!(
                "unsupported Body IR recursive enum payload instantiation on {}",
                declaration.carrier_name()
            ));
        }
        let arguments = Arc::from(arguments);
        known.insert(Arc::clone(&arguments));
        self.ordered.push(EnumInstance {
            position,
            arguments,
            ancestors: ancestors.to_vec(),
        });
        Ok(())
    }
}

/// The enum layouts of one specialization: the module's own uses, then the closed enums that only instantiated generic
/// frames name, each closed once.
///
/// The carrier index is built once, from the module's enum declarations, which nominal specialization leaves as they
/// are. Its layouts are installed by [`EnumLayouts::install`], which reuses each one by its name.
pub(crate) struct EnumLayouts {
    generics: HashMap<String, usize>,
    instances: EnumInstances,
    names: HashSet<String>,
    layouts: Vec<EnumDeclaration>,
    frame_uses: Vec<IncanType>,
    frame_seen: HashSet<IncanType>,
    /// The queued instances already closed, a prefix of `instances.ordered`.
    closed: usize,
}

impl EnumLayouts {
    /// Close the enum payload layouts the module's checked types use; open templates never become physical
    /// declarations.
    pub(crate) fn of_module(module: &BodyIrModule) -> Result<Self, String> {
        let generics = generic_carriers(module);
        let mut selected = Self::queued(module, generics, &[], &mut HashMap::new())?;
        selected.close_queued(module, &mut HashMap::new())?;
        Ok(selected)
    }

    /// The nongeneric declarations and the closed layouts, in discovery order.
    pub(crate) fn layouts(&self) -> &[EnumDeclaration] {
        &self.layouts
    }

    /// Retain the closed enums among `types` that no earlier frame named, and close the layouts of those and of their
    /// payloads that are not closed yet. Returns the positions in [`Self::layouts`] of the layouts it closed.
    ///
    /// An instantiated generic frame is not one of the module's bodies, so a closed enum only its locals name, such as
    /// `Entry[str, int]` inside `claim[str]`, has no layout until it is retained this way.
    pub(crate) fn close_frame_uses<'t>(
        &mut self,
        module: &BodyIrModule,
        types: impl IntoIterator<Item = &'t IncanType>,
    ) -> Result<std::ops::Range<usize>, String> {
        let first = self.layouts.len();
        let mut fresh = Vec::new();
        for ty in types {
            visit_enum_uses(&self.generics, ty, &mut |closed| {
                if !self.frame_seen.contains(closed) {
                    self.frame_seen.insert(closed.clone());
                    fresh.push(closed.clone());
                }
            });
        }
        for ty in &fresh {
            collect_type(module, &self.generics, ty, &mut self.instances, &[])?;
        }
        self.frame_uses.extend(fresh);
        self.close_queued(module, &mut HashMap::new())?;
        Ok(first..self.layouts.len())
    }

    /// Replace generic enum templates in place with every closed layout the specialized module and the instantiated
    /// generic frames select, in the order a fresh selection finds them. A layout this selection already closed is
    /// moved, not closed again.
    pub(crate) fn install(self, module: &mut BodyIrModule) -> Result<(), String> {
        let mut reusable: HashMap<String, EnumDeclaration> = self
            .layouts
            .into_iter()
            .map(|layout| (layout.name.clone(), layout))
            .collect();
        let mut installed = Self::queued(module, self.generics, &self.frame_uses, &mut reusable)?;
        installed.close_queued(module, &mut reusable)?;
        module.enum_declarations = installed.layouts;
        Ok(())
    }

    /// Queue the closed enum uses of the module's checked types and of `frame_uses`, after the module's nongeneric
    /// declarations, which are their own layouts and are taken from `reusable` when an earlier selection holds them.
    fn queued(
        module: &BodyIrModule,
        generics: HashMap<String, usize>,
        frame_uses: &[IncanType],
        reusable: &mut HashMap<String, EnumDeclaration>,
    ) -> Result<Self, String> {
        let mut instances = EnumInstances::default();
        for ty in declaration_storage(module) {
            collect_type(module, &generics, ty, &mut instances, &[])?;
        }
        for body in &module.bodies {
            for local in &body.locals {
                collect_type(module, &generics, &local.ty, &mut instances, &[])?;
            }
            collect_type(module, &generics, &body.return_type, &mut instances, &[])?;
        }
        for ty in frame_uses {
            collect_type(module, &generics, ty, &mut instances, &[])?;
        }
        for declaration in &module.nominal_declarations {
            for field in &declaration.field_types {
                collect_type(module, &generics, field, &mut instances, &[])?;
            }
        }
        let mut layouts = Vec::new();
        let mut names = HashSet::new();
        for declaration in &module.enum_declarations {
            if declaration.type_parameters.is_empty() {
                names.insert(declaration.name.clone());
                layouts.push(
                    reusable
                        .remove(&declaration.name)
                        .unwrap_or_else(|| declaration.clone()),
                );
                for variant in &declaration.variants {
                    for field in &variant.fields {
                        collect_type(module, &generics, field, &mut instances, &[])?;
                    }
                }
            }
        }
        Ok(Self {
            generics,
            instances,
            names,
            layouts,
            frame_uses: Vec::new(),
            frame_seen: HashSet::new(),
            closed: 0,
        })
    }

    /// Close each queued instance not closed yet and the payload instances it names, appending their layouts in
    /// discovery order. An instance whose layout `reusable` already holds takes it from there.
    fn close_queued(
        &mut self,
        module: &BodyIrModule,
        reusable: &mut HashMap<String, EnumDeclaration>,
    ) -> Result<(), String> {
        while let Some(instance) = self.instances.ordered.get(self.closed) {
            let declaration = &module.enum_declarations[instance.position];
            let arguments = Arc::clone(&instance.arguments);
            let mut lineage = instance.ancestors.clone();
            lineage.push(declaration.canonical.render_compact());
            let name = nominal_symbol(&declaration.carrier_name(), &arguments);
            let layout = match reusable.remove(&name) {
                Some(layout) => layout,
                None => close_layout(declaration, &arguments, name)?,
            };
            self.closed += 1;
            if !self.names.insert(layout.name.clone()) {
                return Err(format!(
                    "unsupported Body IR enum instance symbol collision {}",
                    layout.name
                ));
            }
            for variant in &layout.variants {
                for field in &variant.fields {
                    collect_type(module, &self.generics, field, &mut self.instances, &lineage)?;
                }
            }
            self.layouts.push(layout);
        }
        Ok(())
    }
}

/// Visit the closed generic enum uses within one type, through the same positions [`collect_type`] reads.
fn visit_enum_uses<'t>(generics: &HashMap<String, usize>, ty: &'t IncanType, visit: &mut impl FnMut(&'t IncanType)) {
    match ty {
        IncanType::Generic { base, args } => {
            for argument in args {
                visit_enum_uses(generics, argument, visit);
            }
            if generics.contains_key(base) && closed_arguments(args) {
                visit(ty);
            }
        }
        IncanType::Tuple(elements) => {
            for element in elements {
                visit_enum_uses(generics, element, visit);
            }
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) => visit_enum_uses(generics, inner, visit),
        _ => {}
    }
}

/// The first generic enum declaration of each carrier name, by its position: the one a closed use of that name
/// instantiates. A nongeneric declaration is never instantiated, so it carries no name here.
fn generic_carriers(module: &BodyIrModule) -> HashMap<String, usize> {
    let mut generics = HashMap::new();
    for (position, declaration) in module.enum_declarations.iter().enumerate() {
        if !declaration.type_parameters.is_empty() {
            generics.entry(declaration.carrier_name()).or_insert(position);
        }
    }
    generics
}

/// Visit checked aggregate positions, retaining only closed enum uses and their exact declared argument order.
fn collect_type(
    module: &BodyIrModule,
    generics: &HashMap<String, usize>,
    ty: &IncanType,
    instances: &mut EnumInstances,
    ancestors: &[String],
) -> Result<(), String> {
    match ty {
        IncanType::Generic { base, args } => {
            for argument in args {
                collect_type(module, generics, argument, instances, ancestors)?;
            }
            if !closed_arguments(args) {
                return Ok(());
            }
            if let Some((position, declaration)) = generics
                .get(base)
                .and_then(|position| Some((*position, module.enum_declarations.get(*position)?)))
            {
                if declaration.type_parameters.len() != args.len() {
                    return Err(format!("unsupported Body IR enum type argument arity on {base}"));
                }
                return instances.retain(declaration, position, args, ancestors);
            }
        }
        IncanType::Tuple(elements) => {
            for element in elements {
                collect_type(module, generics, element, instances, ancestors)?;
            }
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) => {
            return collect_type(module, generics, inner, instances, ancestors);
        }
        _ => {}
    }
    Ok(())
}

/// Keep unresolved placeholders out of executable enum layouts, including nested aggregate arguments.
fn closed_arguments(arguments: &[IncanType]) -> bool {
    arguments.iter().all(|argument| match argument {
        IncanType::TypeVar(_)
        | IncanType::SelfType
        | IncanType::Unknown
        | IncanType::Infer
        | IncanType::Ref(_)
        | IncanType::RefMut(_) => false,
        IncanType::Generic { args, .. } => closed_arguments(args),
        IncanType::Tuple(elements) => closed_arguments(elements),
        _ => true,
    })
}

/// Substitute payload fields while keeping each source variant's declaration and canonical identities.
fn close_layout(
    declaration: &EnumDeclaration,
    arguments: &[IncanType],
    name: String,
) -> Result<EnumDeclaration, String> {
    let mut result = declaration.clone();
    result.linked_layout_witness = None;
    result.name = name;
    result.native_type_arguments = arguments.to_vec();
    result.variants.clear();
    for variant in &declaration.variants {
        let mut closed = variant.clone();
        closed.fields.clear();
        for field in &variant.fields {
            closed
                .fields
                .push(substitute(field, &declaration.type_parameters, arguments)?);
        }
        result.variants.push(closed);
    }
    Ok(result)
}
