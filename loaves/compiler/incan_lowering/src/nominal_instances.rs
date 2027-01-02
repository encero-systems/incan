//! Concrete nominal layouts selected from checked Body IR types, retaining source declaration identities.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use incan_semantics_core::body_ir::{
    Body, BodyIrModule, EnumDeclaration, NominalDeclaration, SharedIdentities, TraitImplementation, TraitTypeArgument,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};

use crate::class_inheritance::specialize_classes;
use crate::constructor_fields::ConstructorFields;
use crate::enum_instances::EnumLayouts;
use crate::native_type_identity::{
    ConstructorIndex, argument_identities, argument_sources, named_positions, native_owner, representation_arguments,
};
use crate::nominal_frames::{
    MemberReceiverTypes, NominalFrame, SelectedMember, closed_arguments, computed_static_frames, declaration_storage,
    instantiated_nominal_frames,
};
use crate::nominal_records::RecordedLayouts;
use crate::signature_lifetimes::{
    NominalSignature, NominalSignatureKey, NominalSignatures, SignatureLayouts, stored_signature_lifetimes,
};
use crate::symbols::type_component;
use crate::type_parameters::{close_result_requirements, close_trait_environment, instantiate_parameter, substitute};

/// A source nominal and one closed argument list occurring in checked frame or field types.
#[derive(Clone, Debug, PartialEq)]
pub struct NominalInstance {
    pub declaration: NominalDeclaration,
    pub arguments: Arc<[IncanType]>,
    pub ancestors: Vec<String>,
    /// Checked source argument carrier bindings introduced by this application, for source and native owners.
    pub argument_identities: BTreeMap<String, CanonicalSymbolId>,
}

/// The first-seen work queue and exact membership index of one nominal specialization pass.
#[derive(Default)]
struct NominalInstances {
    ordered: Vec<NominalInstance>,
    arguments: HashMap<CanonicalSymbolId, HashSet<Arc<[IncanType]>>>,
    /// Shared unit argument authority, released by this worklist after discovery.
    identities: Arc<BTreeMap<String, CanonicalSymbolId>>,
}

impl NominalInstances {
    /// Check the same identity and normalized arguments that admission used, without extending discovery.
    fn contains(&self, owner: &CanonicalSymbolId, arguments: &[IncanType]) -> bool {
        self.arguments.get(owner).is_some_and(|known| known.contains(arguments))
    }
}

/// Match checked nominal uses by their retained carrier key; native owners retain their public Rust path.
pub fn template_base(declaration: &NominalDeclaration) -> String {
    declaration.template_carrier_name()
}

/// Encode a concrete nominal carrier independently of diagnostic aliases and field spellings.
pub fn nominal_symbol(base: &str, arguments: &[IncanType]) -> String {
    let mut name = format!("{base}__incan_instance");
    for argument in arguments {
        name.push_str(&type_component(argument));
    }
    name
}

/// The closed layout's retained arguments; missing specialization facts never trigger another frame traversal.
pub fn instance_arguments(declaration: &NominalDeclaration) -> Result<Vec<IncanType>, String> {
    if !declaration.native_type_arguments.is_empty() {
        return Ok(declaration.native_type_arguments.clone());
    }
    if declaration.type_parameter_count == 0 {
        return Ok(Vec::new());
    }
    Err(format!(
        "standard library type {} has no checked type arguments",
        declaration.name
    ))
}

/// Collect closed frame carriers, then append missing native layouts while preserving existing owner indices.
pub fn retain_frame_nominals(
    constructors: &ConstructorIndex,
    context: &BodyIrModule,
    templates: &BodyIrModule,
    body: &Body,
    retained_instances: &mut Vec<NominalInstance>,
) -> Result<Vec<NominalDeclaration>, String> {
    let mut instances = NominalInstances {
        identities: argument_sources(constructors, templates)?,
        ..Default::default()
    };
    for local in &body.locals {
        collect_nominal_type(constructors, templates, &local.ty, &mut instances, &[])?;
    }
    collect_nominal_type(constructors, templates, &body.return_type, &mut instances, &[])?;
    let mut added: Vec<NominalDeclaration> = Vec::new();
    let mut cursor = 0;
    while cursor < instances.ordered.len() {
        let instance = instances.ordered[cursor].clone();
        cursor += 1;
        let declaration = close_layout(&instance)?;
        if retains_declaration(&context.nominal_declarations, &declaration) || retains_declaration(&added, &declaration)
        {
            continue;
        }
        if declaration.native_item.is_empty() && !package_template(&declaration) {
            return Err(format!("unsupported late source nominal instance {}", declaration.name));
        }
        let mut lineage = instance.ancestors.clone();
        lineage.push(instance.declaration.canonical.render_compact());
        if !native_owner(&declaration) {
            for field in &declaration.field_types {
                collect_nominal_type(constructors, templates, field, &mut instances, &lineage)?;
            }
        }
        added.push(declaration);
        retained_instances.push(instance);
    }
    Ok(added)
}

/// An imported source template has consumer-owned closed storage rather than a nonexistent generic Rust item.
fn package_template(declaration: &NominalDeclaration) -> bool {
    matches!(declaration.canonical.origin, SymbolOrigin::Package { .. }) && declaration.type_parameter_count != 0
}

/// Reuse only an identical canonical declaration with the same closed specialization key.
fn retains_declaration(declarations: &[NominalDeclaration], declaration: &NominalDeclaration) -> bool {
    declarations
        .iter()
        .any(|retained| retained.name == declaration.name && retained.canonical == declaration.canonical)
}

/// Retain checked instances beside concrete layouts and dispatch records for native planning.
///
/// 1. Collect checked frame, external-signature and concrete enum-payload instances.
/// 2. Close their field and method dependencies.
/// 3. Retain concrete layouts, trait dispatch records and method frames together.
///
/// The closed enums that only instantiated generic frames name join `enum_layouts`, for the enum specialization that
/// follows.
pub(crate) fn specialize_nominals_with_instances(
    constructors: &ConstructorIndex,
    module: &mut BodyIrModule,
    enum_layouts: &mut EnumLayouts,
    signatures: &mut NominalSignatures,
    recorded: &RecordedLayouts,
) -> Result<Vec<NominalInstance>, String> {
    let mut instances = NominalInstances {
        identities: argument_sources(constructors, module)?,
        ..Default::default()
    };
    let mut selected: Vec<SelectedMember> = Vec::new();
    let instantiated = instantiated_nominal_frames(constructors, module, recorded)?;
    // A closed enum named only inside an instantiated generic frame has no layout among the module's own uses yet. Its
    // payloads demand nominal layouts like those of any other enum.
    let declared = enum_layouts.layouts().len();
    let frame_layouts = enum_layouts.close_frame_uses(
        module,
        instantiated
            .iter()
            .flat_map(|frame| frame.local_types().chain([frame.result()])),
    )?;
    collect_declared_instances(
        constructors,
        module,
        &enum_layouts.layouts()[..declared],
        &mut instances,
    )?;
    collect_enum_payloads(
        constructors,
        module,
        &enum_layouts.layouts()[frame_layouts],
        &mut instances,
    )?;
    let (visited, instantiated_count, described) = discover_frame_layouts(
        constructors,
        module,
        recorded,
        instantiated,
        &mut instances,
        &mut selected,
    )?;
    // A closed enum that a frame only asks to describe is no local of it either.
    let described = enum_layouts.close_frame_uses(module, &described)?;
    collect_enum_payloads(constructors, module, &enum_layouts.layouts()[described], &mut instances)?;
    let mut declarations: Vec<NominalDeclaration> = Vec::new();
    let mut implementations = nongeneric_implementations(module);
    for declaration in &module.nominal_declarations {
        if !declaration.type_parameters.is_empty() {
            continue;
        }
        declarations.push(declaration.clone());
        // A Rust layout's storage is rustc's. A field a body reads reaches the inventory through that body's checked
        // locals; an unread field must not demand layouts for the native type's private internals.
        if native_owner(declaration) {
            continue;
        }
        let lineage = [declaration.canonical.render_compact()];
        for field in &declaration.field_types {
            collect_nominal_type(constructors, module, field, &mut instances, &lineage)?;
        }
    }
    // 2. Close field and method dependencies until their checked instance inventory is complete. An instance lays out
    // its fields once; after a new member is selected, the worklist revisits only owner frames not yet closed.
    let templates = owner_templates(constructors, module)?;
    close_instance_dependencies(
        constructors,
        module,
        recorded,
        &mut instances,
        &templates,
        &mut selected,
        enum_layouts,
    )?;
    // 3. Retain concrete layouts, trait dispatch records and method frames together.
    let mut retained_names: BTreeMap<String, bool> = BTreeMap::new();
    for declaration in &declarations {
        retained_names.insert(declaration.name.clone(), true);
    }
    let mut owner_instances: HashMap<&CanonicalSymbolId, Vec<usize>> = HashMap::new();
    for (position, instance) in instances.ordered.iter().enumerate() {
        let declaration = close_layout(instance)?;
        if retained_names.contains_key(&declaration.name) {
            return Err(format!(
                "unsupported Body IR nominal instance symbol collision {}",
                declaration.name
            ));
        }
        retained_names.insert(declaration.name.clone(), true);
        declarations.push(declaration);
        append_closed_implementations(module, instance, &mut implementations)?;
        owner_instances
            .entry(&instance.declaration.canonical)
            .or_default()
            .push(position);
    }
    let replacements = specialized_owner_bodies(
        constructors,
        module,
        templates,
        &instances,
        &owner_instances,
        signatures,
    )?;
    let retained_bodies = module.bodies.len() - replacements.len();
    let inherited = specialize_classes(module, &declarations, recorded)?;
    replace_template_bodies(module, inherited, replacements);
    if crate::trace_channel::tracing_products() {
        let row = serde_json::json!({
            "borrowed_source_frames": visited - instantiated_count,
            "instantiated_frames": instantiated_count,
            "retained_source_bodies": retained_bodies,
        });
        crate::trace_channel::emit("nominal_frame_ownership", "", &row.to_string());
    }
    module.nominal_declarations = declarations;
    module.trait_implementations = implementations;
    Ok(instances.ordered)
}

/// Close each owner's selected frames in body order and retain the linked loans of valid concrete signatures.
fn specialized_owner_bodies(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    templates: Vec<Option<usize>>,
    instances: &NominalInstances,
    owner_instances: &HashMap<&CanonicalSymbolId, Vec<usize>>,
    signatures: &mut NominalSignatures,
) -> Result<Vec<(usize, Vec<Body>)>, String> {
    let mut replacements = Vec::new();
    for (index, owner) in templates.into_iter().enumerate() {
        let Some(owner) = owner else { continue };
        let body = &module.bodies[index];
        let canonical = &module.nominal_declarations[owner].canonical;
        let mut frames = Vec::new();
        if let Some(positions) = owner_instances.get(canonical) {
            for position in positions {
                let instance = &instances.ordered[*position];
                let closed = close_owner_body(body, instance)?;
                if retained_body_types(constructors, module, &closed, &instances)? {
                    if body.type_parameters.is_empty()
                        && let Some(key) = NominalSignatureKey::for_body(&closed)
                    {
                        let loans = if body.returned_view.is_none() {
                            stored_signature_lifetimes(
                                body,
                                &instance.declaration.type_parameters,
                                &instance.arguments,
                                module,
                                constructors,
                            )?
                        } else {
                            Vec::new()
                        };
                        let linked = SignatureLayouts { module, constructors }.linked_loans(
                            body,
                            &instance.declaration.type_parameters,
                            &instance.arguments,
                        );
                        if !loans.is_empty() || !linked.is_empty() {
                            signatures.insert(
                                key,
                                NominalSignature {
                                    lifetimes: loans,
                                    linked,
                                },
                            );
                        }
                    }
                    frames.push(closed);
                }
            }
        }
        replacements.push((index, frames));
    }
    Ok(replacements)
}

/// Discover storage and member closures from the same checked frame inputs on a fresh and a retained request. Returns
/// the frames visited, those of them that were instantiated, and the argument and reflected types they name.
fn discover_frame_layouts<'a>(
    constructors: &ConstructorIndex,
    module: &'a BodyIrModule,
    recorded: &'a RecordedLayouts,
    instantiated: Vec<NominalFrame<'a>>,
    instances: &mut NominalInstances,
    selected: &mut Vec<SelectedMember>,
) -> Result<(usize, usize, Vec<IncanType>), String> {
    let types = MemberReceiverTypes { module, constructors };
    let fields = ConstructorFields::new(constructors, &module.nominal_declarations);
    let instantiated_count = instantiated.len();
    let mut visited = 0;
    let mut described = Vec::new();
    let authored = module.bodies.iter().map(|body| (body, recorded.namespace_frame(body)));
    let statics = computed_static_frames(module)
        .map(|body| (body, recorded.namespace_role(body, CheckedBodyRole::StaticInitializer)));
    let declarations = authored.chain(statics).map(|(body, facts)| {
        facts.map(|facts| {
            facts.map_or(NominalFrame::Authored(body), |selection| {
                NominalFrame::Projected(body, selection.facts)
            })
        })
    });
    for frame in declarations.chain(instantiated.into_iter().map(Ok)) {
        let frame = frame?;
        visited += 1;
        let closed_result;
        let receiver = frame.receiver();
        let result = if frame.result().contains_self_type()
            && let Some(receiver) = receiver.filter(|ty| **ty != IncanType::SelfType)
        {
            let mut ty = frame.result().clone();
            ty.bind_self_type(receiver);
            closed_result = ty;
            &closed_result
        } else {
            frame.result()
        };
        if receiver_template(constructors, module, receiver)?.is_none()
            && closed_arguments(std::slice::from_ref(result))
        {
            frame.retain_called_members(&types, selected);
        }
        for ty in frame.local_types() {
            collect_nominal_type(constructors, module, ty, instances, &[])?;
        }
        frame.visit_argument_types(&fields, &mut |ty| {
            described.push(ty.clone());
            collect_nominal_type(constructors, module, ty, instances, &[])
        })?;
        collect_nominal_type(constructors, module, result, instances, &[])?;
    }
    Ok((visited, instantiated_count, described))
}

/// Collect the instances the module's declared signatures, storage, enum payloads and statics name, before any frame
/// or field dependency is followed.
fn collect_declared_instances(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    enum_layouts: &[EnumDeclaration],
    instances: &mut NominalInstances,
) -> Result<(), String> {
    for callable in &module.loaf_callables {
        if !callable.type_parameters.is_empty() {
            continue;
        }
        for parameter in &callable.parameters {
            collect_nominal_type(constructors, module, parameter, instances, &[])?;
        }
        collect_nominal_type(constructors, module, &callable.return_type, instances, &[])?;
        for argument in &callable.native_type_arguments {
            collect_nominal_type(constructors, module, argument, instances, &[])?;
        }
    }
    for ty in declaration_storage(module) {
        collect_nominal_type(constructors, module, ty, instances, &[])?;
    }
    collect_enum_payloads(constructors, module, enum_layouts, instances)?;
    for declaration in &module.static_declarations {
        collect_nominal_type(constructors, module, &declaration.ty, instances, &[])?;
    }
    Ok(())
}

/// Collect the instances the payloads of closed enum layouts name.
fn collect_enum_payloads(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    enum_layouts: &[EnumDeclaration],
    instances: &mut NominalInstances,
) -> Result<(), String> {
    for declaration in enum_layouts {
        for variant in &declaration.variants {
            for field in &variant.fields {
                collect_nominal_type(constructors, module, field, instances, &[])?;
            }
        }
    }
    Ok(())
}

/// Close field and method dependencies until the checked instance inventory is complete. An instance lays out its
/// fields once; after a new member is selected, the worklist revisits only owner frames not yet closed. The closed
/// enums only a closed method frame names join `enum_layouts`, like those of instantiated generic functions.
fn close_instance_dependencies(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    recorded: &RecordedLayouts,
    instances: &mut NominalInstances,
    templates: &[Option<usize>],
    selected: &mut Vec<SelectedMember>,
    enum_layouts: &mut EnumLayouts,
) -> Result<(), String> {
    let types = MemberReceiverTypes { module, constructors };
    let mut pending: Vec<Vec<usize>> = Vec::new();
    let mut cursor = 0;
    while cursor < instances.ordered.len() {
        if cursor == pending.len() {
            let owned = lay_out_instance(constructors, module, instances, cursor, templates)?;
            pending.push(owned);
        }
        if pending[cursor].is_empty() {
            cursor += 1;
            continue;
        }
        let instance = instances.ordered[cursor].clone();
        let mut lineage = instance.ancestors.clone();
        lineage.push(instance.declaration.canonical.render_compact());
        let previous = selected.len();
        let waiting = std::mem::take(&mut pending[cursor]);
        let owner = OwnerFrames {
            types: &types,
            recorded,
            instance: &instance,
            ancestors: &lineage,
        };
        pending[cursor] = owner.collect_body_types(&waiting, instances, selected, enum_layouts)?;
        cursor += 1;
        if selected.len() != previous {
            cursor = 0;
        }
    }
    Ok(())
}

/// Replace each open template body with its closed instance frames, in place, after the inherited class frames.
fn replace_template_bodies(module: &mut BodyIrModule, inherited: Vec<Body>, replacements: Vec<(usize, Vec<Body>)>) {
    if !inherited.is_empty() || !replacements.is_empty() {
        let mut bodies = inherited;
        let mut original = std::mem::take(&mut module.bodies).into_iter().map(|mut body| {
            body.bind_declaring_receiver_signature();
            body
        });
        let mut position = 0;
        for (index, specialized) in replacements {
            bodies.extend(original.by_ref().take(index - position));
            let _template = original.next();
            bodies.extend(specialized);
            position = index + 1;
        }
        bodies.extend(original);
        module.bodies = bodies;
    } else {
        for body in &mut module.bodies {
            body.bind_declaring_receiver_signature();
        }
    }
}

/// Each body's open receiver template as a declaration index, read once.
fn owner_templates(constructors: &ConstructorIndex, module: &BodyIrModule) -> Result<Vec<Option<usize>>, String> {
    module
        .bodies
        .iter()
        .map(|body| owner_template(constructors, module, body))
        .collect()
}

/// Collect one instance's field instances, then return the owner frames, in module order, it may close.
fn lay_out_instance(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    instances: &mut NominalInstances,
    index: usize,
    templates: &[Option<usize>],
) -> Result<Vec<usize>, String> {
    let instance = instances.ordered[index].clone();
    let declaration = close_layout(&instance)?;
    let mut lineage = instance.ancestors.clone();
    lineage.push(instance.declaration.canonical.render_compact());
    if !native_owner(&declaration) {
        for field in &declaration.field_types {
            collect_nominal_type(constructors, module, field, instances, &lineage)?;
        }
    }
    if let Some(inheritance) = &declaration.class_inheritance
        && let Some(parent) = module
            .nominal_declarations
            .iter()
            .find(|parent| parent.canonical == inheritance.parent && !parent.type_parameters.is_empty())
    {
        // Defaults and partial presets remain in the declaring layout at the child's checked argument list.
        let parent_type = IncanType::Generic {
            base: parent.template_carrier_name(),
            args: instance.arguments.to_vec(),
        };
        collect_nominal_type(constructors, module, &parent_type, instances, &lineage)?;
    }
    Ok(owner_bodies(module, templates, &instance))
}

/// The bodies whose open receiver template is declared as the instance's own declaration.
fn owner_bodies(module: &BodyIrModule, templates: &[Option<usize>], instance: &NominalInstance) -> Vec<usize> {
    let declarations: Vec<usize> = module
        .nominal_declarations
        .iter()
        .enumerate()
        .filter(|(_, declaration)| declaration.canonical == instance.declaration.canonical)
        .map(|(position, _)| position)
        .collect();
    templates
        .iter()
        .enumerate()
        .filter(|(_, owner)| owner.is_some_and(|owner| declarations.contains(&owner)))
        .map(|(body, _)| body)
        .collect()
}

/// Keep records whose owners need no nominal substitution; generic owners are retained per checked instance.
fn nongeneric_implementations(module: &BodyIrModule) -> Vec<TraitImplementation> {
    module
        .trait_implementations
        .iter()
        .filter(|implementation| !has_generic_implementation_owner(module, implementation))
        .cloned()
        .collect()
}

/// Whether the implementation's owner is a nominal this module declares with type parameters; an owner declared
/// elsewhere counts as not generic.
fn has_generic_implementation_owner(module: &BodyIrModule, implementation: &TraitImplementation) -> bool {
    for declaration in &module.nominal_declarations {
        if declaration.canonical == implementation.owner {
            return !declaration.type_parameters.is_empty();
        }
    }
    false
}

/// Close a checked instance's trait-slot and default-body bindings with the same substitution as its fields.
fn append_closed_implementations(
    module: &BodyIrModule,
    instance: &NominalInstance,
    retained: &mut Vec<TraitImplementation>,
) -> Result<(), String> {
    let names = &instance.declaration.type_parameters;
    for implementation in &module.trait_implementations {
        if implementation.owner != instance.declaration.canonical {
            continue;
        }
        let mut closed = implementation.clone();
        closed.slot_arguments.clear();
        for original in &implementation.slot_arguments {
            closed
                .slot_arguments
                .push(substitute(original, names, &instance.arguments)?);
        }
        for index in 0..closed.type_arguments.len() {
            closed.type_arguments[index].argument = substitute(
                &implementation.type_arguments[index].argument,
                names,
                &instance.arguments,
            )?;
        }
        retained.push(closed);
    }
    Ok(())
}

/// One instance's owner frames, closed against its arguments.
struct OwnerFrames<'a, 'm> {
    types: &'a MemberReceiverTypes<'m>,
    recorded: &'a RecordedLayouts,
    instance: &'a NominalInstance,
    ancestors: &'a [String],
}

impl OwnerFrames<'_, '_> {
    /// Collect the instances each selected pending frame names once closed, and return the frames not selected yet.
    ///
    /// A closed frame's enums, such as `Entry[str, int]` in a method of `Table[str]`, are not among the module's own
    /// uses: their layouts are closed into `enum_layouts` and their payload instances are collected here.
    fn collect_body_types(
        &self,
        pending: &[usize],
        instances: &mut NominalInstances,
        selected: &mut Vec<SelectedMember>,
        enum_layouts: &mut EnumLayouts,
    ) -> Result<Vec<usize>, String> {
        let (types, module) = (self.types, self.types.module);
        let mut waiting = Vec::new();
        for index in pending {
            let body = &module.bodies[*index];
            if !selected_owner_body(module, self.instance, body, selected) {
                waiting.push(*index);
                continue;
            }
            let closed = close_owner_body(body, self.instance)?;
            NominalFrame::checked(&closed, self.recorded)?.retain_called_members(types, selected);
            for ty in closed.locals.iter().map(|local| &local.ty).chain([&closed.return_type]) {
                collect_nominal_type(types.constructors, module, ty, instances, self.ancestors)?;
            }
            let mut described = Vec::new();
            NominalFrame::checked(body, self.recorded)?.visit_reflected_types(&mut |ty| {
                // The only refusal is a binder of the method itself, which contributes no layout.
                if let Ok(ty) = substitute(ty, &self.instance.declaration.type_parameters, &self.instance.arguments) {
                    collect_nominal_type(types.constructors, module, &ty, instances, self.ancestors)?;
                    described.push(ty);
                }
                Ok(())
            })?;
            let named = closed.locals.iter().map(|local| &local.ty).chain([&closed.return_type]);
            let named = named.chain(&described);
            let fresh = enum_layouts.close_frame_uses(module, named)?;
            collect_enum_payloads(types.constructors, module, &enum_layouts.layouts()[fresh], instances)?;
        }
        Ok(waiting)
    }
}

/// Match direct and adopted method identities before comparing each selected receiver's closed owner.
fn selected_owner_body(
    module: &BodyIrModule,
    instance: &NominalInstance,
    body: &Body,
    selected: &[SelectedMember],
) -> bool {
    let Some(identity) = &body.canonical else {
        return false;
    };
    if selected
        .iter()
        .any(|member| member.identity == *identity && selected_instance_receiver(&member.receiver, instance))
    {
        return true;
    }
    if instance.declaration.comparison_equality.as_ref() == Some(identity) {
        return true;
    }
    for implementation in &module.trait_implementations {
        if implementation.owner != instance.declaration.canonical || implementation.implementation != *identity {
            continue;
        }
        if selected.iter().any(|member| {
            implementation.method == member.identity && selected_instance_receiver(&member.receiver, instance)
        }) {
            return true;
        }
    }
    false
}

/// Match the exact checked receiver against a borrowed owner, stripping only reference carriers.
fn selected_instance_receiver(receiver: &IncanType, instance: &NominalInstance) -> bool {
    match receiver {
        IncanType::Ref(inner) | IncanType::RefMut(inner) => selected_instance_receiver(inner, instance),
        IncanType::Generic { base, args } => {
            *base == template_base(&instance.declaration) && args.as_slice() == instance.arguments.as_ref()
        }
        _ => false,
    }
}

/// Collect only closed checked types; open placeholders are templates, never arguments inferred from values.
fn collect_nominal_type(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    ty: &IncanType,
    instances: &mut NominalInstances,
    ancestors: &[String],
) -> Result<(), String> {
    match ty {
        IncanType::Generic { base, args } => {
            return collect_generic_nominal_type(constructors, module, base, args, instances, ancestors);
        }
        IncanType::Named(base)
            if constructors
                .generic_owners
                .get(base)
                .and_then(|index| module.nominal_declarations.get(*index))
                .is_some_and(opaque_rust_template) =>
        {
            return collect_generic_nominal_type(constructors, module, base, &[], instances, ancestors);
        }
        IncanType::Tuple(elements) => {
            for element in elements {
                collect_nominal_type(constructors, module, element, instances, ancestors)?;
            }
        }
        IncanType::Function { params, return_type } => {
            for parameter in params {
                collect_nominal_type(constructors, module, &parameter.ty, instances, ancestors)?;
            }
            collect_nominal_type(constructors, module, return_type, instances, ancestors)?;
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) => {
            return collect_nominal_type(constructors, module, inner, instances, ancestors);
        }
        _ => {}
    }
    Ok(())
}

/// Admit a closed method frame only when every nominal local and result already has retained storage.
fn retained_body_types(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
    instances: &NominalInstances,
) -> Result<bool, String> {
    for local in &body.locals {
        if !retained_type(constructors, module, &local.ty, instances)? {
            return Ok(false);
        }
    }
    retained_type(constructors, module, &body.return_type, instances)
}

/// Check one closed type recursively without extending the specialization inventory during final emission.
fn retained_type(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    ty: &IncanType,
    instances: &NominalInstances,
) -> Result<bool, String> {
    match ty {
        IncanType::Generic { base, args } => {
            for argument in args {
                if !retained_type(constructors, module, argument, instances)? {
                    return Ok(false);
                }
            }
            if !closed_arguments(args) {
                return Ok(true);
            }
            for index in named_declarations(constructors, module, base)? {
                let declaration = &module.nominal_declarations[index];
                if !admitted_owner(declaration) {
                    continue;
                }
                if !nominal_instance_arity_admits(declaration, args.len()) {
                    return Err(format!("unsupported Body IR nominal type argument arity on {base}"));
                }
                let retained = physical_arguments(constructors, &module.nominal_declarations, declaration, args);
                return Ok(instances.contains(&declaration.canonical, &retained));
            }
            Ok(true)
        }
        IncanType::Tuple(elements) => {
            for element in elements {
                if !retained_type(constructors, module, element, instances)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        IncanType::Function { params, return_type } => {
            for parameter in params {
                if !retained_type(constructors, module, &parameter.ty, instances)? {
                    return Ok(false);
                }
            }
            retained_type(constructors, module, return_type, instances)
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) => retained_type(constructors, module, inner, instances),
        _ => Ok(true),
    }
}

/// Resolve a closed carrier from its checked declaration; substitute every field template uniformly.
fn collect_generic_nominal_type(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    base: &str,
    arguments: &[IncanType],
    instances: &mut NominalInstances,
    ancestors: &[String],
) -> Result<(), String> {
    for argument in arguments {
        collect_nominal_type(constructors, module, argument, instances, ancestors)?;
    }
    if !closed_arguments(arguments) {
        return Ok(());
    }
    for index in named_declarations(constructors, module, base)? {
        let declaration = &module.nominal_declarations[index];
        if !admitted_owner(declaration) {
            continue;
        }
        if !nominal_instance_arity_admits(declaration, arguments.len()) {
            return Err(format!("unsupported Body IR nominal type argument arity on {base}"));
        }
        return retain_nominal_instance(
            constructors,
            &module.nominal_declarations,
            declaration,
            arguments,
            instances,
            ancestors,
        );
    }
    Ok(())
}

/// Opaque Rust storage has no source fields to substitute. The native driver verifies omitted rustc defaults.
pub(crate) fn opaque_rust_template(declaration: &NominalDeclaration) -> bool {
    native_owner(declaration) && declaration.fields.is_empty() && declaration.derives.is_empty()
}

/// Keep authored layouts exact, while an opaque Rust application's written arguments may omit trailing defaults.
fn nominal_instance_arity_admits(declaration: &NominalDeclaration, supplied: usize) -> bool {
    let template = declaration.type_parameters.len();
    template == supplied || (supplied < template && opaque_rust_template(declaration))
}

/// Borrow authored arguments and normalize physical native arguments at their checked representation boundary.
fn physical_arguments<'a>(
    constructors: &ConstructorIndex,
    declarations: &[NominalDeclaration],
    declaration: &NominalDeclaration,
    arguments: &'a [IncanType],
) -> Cow<'a, [IncanType]> {
    if native_owner(declaration) {
        Cow::Owned(representation_arguments(declarations, constructors, arguments))
    } else {
        Cow::Borrowed(arguments)
    }
}

/// Reuse exact source or physical native instances before rejecting a recursive field expansion of their owner.
fn retain_nominal_instance(
    constructors: &ConstructorIndex,
    declarations: &[NominalDeclaration],
    declaration: &NominalDeclaration,
    arguments: &[IncanType],
    instances: &mut NominalInstances,
    ancestors: &[String],
) -> Result<(), String> {
    let arguments = physical_arguments(constructors, declarations, declaration, arguments);
    if instances.contains(&declaration.canonical, &arguments) {
        return Ok(());
    }
    if ancestors.contains(&declaration.canonical.render_compact()) {
        return Err(format!(
            "unsupported Body IR recursive nominal field instantiation on {}",
            declaration.name
        ));
    }
    let identities = argument_identities(&instances.identities, &arguments);
    let arguments = match arguments {
        Cow::Borrowed(arguments) => Arc::from(arguments),
        Cow::Owned(arguments) => Arc::from(arguments),
    };
    instances
        .arguments
        .entry(declaration.canonical.clone())
        .or_default()
        .insert(Arc::clone(&arguments));
    instances.ordered.push(NominalInstance {
        declaration: declaration.clone(),
        arguments,
        ancestors: ancestors.to_vec(),
        argument_identities: identities,
    });
    Ok(())
}

/// Validate provider templates, close fields and retain source instance arguments.
pub fn close_layout(instance: &NominalInstance) -> Result<NominalDeclaration, String> {
    let template = &instance.declaration;
    let names = &template.type_parameters;
    let mut result = template.clone();
    result.linked_layout_witness = None;
    if !result.native_item.is_empty() {
        for argument in &template.native_type_arguments {
            substitute(argument, names, &instance.arguments)?;
        }
    }
    result.native_type_arguments = instance.arguments.to_vec();
    bind_argument_identities(&mut result.named_type_identities, &instance.argument_identities)?;
    if instance.arguments.is_empty() && !template.type_parameters.is_empty() && opaque_rust_template(template) {
        result.type_parameters.clear();
        result.type_parameter_count = 0;
    } else {
        result.name = nominal_symbol(&template.name, &instance.arguments);
    }
    result.field_types.clear();
    for ty in &template.field_types {
        result.field_types.push(substitute(ty, names, &instance.arguments)?);
    }
    result.retain_owned_callable_fields(template);
    result.trait_adoptions.clear();
    for adoption in &template.trait_adoptions {
        let mut closed = adoption.clone();
        closed.arguments.clear();
        for argument in &adoption.arguments {
            closed.arguments.push(substitute(argument, names, &instance.arguments)?);
        }
        result.trait_adoptions.push(closed);
    }
    if let Some(body) = &template.field_default_body {
        result.field_default_body = Some(close_owner_body(body, instance)?.into_box());
    }
    for index in 0..result.method_partial_defaults.len() {
        let closed = close_owner_body(&template.method_partial_defaults[index].frame, instance)?;
        result.method_partial_defaults[index].frame = closed.into_box();
    }
    Ok(result)
}

/// Locate an open receiver in the native table, borrowing each declaration instead of copying it.
fn owner_template(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body: &Body,
) -> Result<Option<usize>, String> {
    receiver_template(constructors, module, NominalFrame::Authored(body).receiver())
}

/// Resolve an authored or closed receiver against the same source declaration table.
fn receiver_template(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    receiver: Option<&IncanType>,
) -> Result<Option<usize>, String> {
    if let Some(IncanType::Generic { base, .. }) = receiver {
        for index in named_declarations(constructors, module, base)? {
            let declaration = &module.nominal_declarations[index];
            if admitted_owner(declaration) && !declaration.type_parameters.is_empty() {
                return Ok(Some(index));
            }
        }
    }
    Ok(None)
}

/// Positions of the declarations with this name, read from the index that covers this module's table.
fn named_declarations(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    name: &str,
) -> Result<Vec<usize>, String> {
    if constructors.count != module.nominal_declarations.len() {
        return Err("invalid Body IR nominal index for its declaration table".into());
    }
    Ok(named_positions(constructors, name))
}

/// Admit retained source owners and exact native carriers after the original module's layout validation.
fn admitted_owner(declaration: &NominalDeclaration) -> bool {
    !declaration.native_item.is_empty()
        || declaration.canonical.kind == SemanticSourceTargetKind::Class
        || declaration.canonical.kind == SemanticSourceTargetKind::Model
        || declaration.canonical.kind == SemanticSourceTargetKind::Newtype
}

/// Join only authenticated application bindings into a closed layout or its independent deferred-body scope.
/// Already complete scopes remain shared. Checked scopes retain their immutable dependency base and add only missing
/// local overlay bindings; native-extended scopes follow `IdentityScope::insert`'s effective-content contract.
/// Executable payloads are not copied for this extension.
/// Conflicting checked bindings are refused before mutation rather than overriding the template's authority.
fn bind_argument_identities(
    scope: &mut SharedIdentities,
    arguments: &BTreeMap<String, CanonicalSymbolId>,
) -> Result<(), String> {
    let mut missing = false;
    for (name, identity) in arguments {
        match scope.get(name) {
            Some(known) if known != identity => {
                return Err("closed nominal argument has conflicting checked identity".into());
            }
            Some(_) => {}
            None => missing = true,
        }
    }
    if missing {
        let scope = Arc::make_mut(scope);
        for (name, identity) in arguments {
            if !scope.contains_key(name) {
                scope.insert(name.clone(), identity.clone());
            }
        }
    }
    Ok(())
}

/// Close receiver and field-dependent frame types while leaving the method's own parameters open for scheduling.
pub fn close_owner_body(body: &Body, instance: &NominalInstance) -> Result<Body, String> {
    let mut closed = close_owner_body_at(body, &instance.declaration.type_parameters, &instance.arguments)?;
    bind_argument_identities(&mut closed.named_type_identities, &instance.argument_identities)?;
    closed.bind_declaring_receiver_signature();
    Ok(closed)
}

/// Close the declaring owner's binders before a selected frame runs on a specialized receiver.
pub(crate) fn close_owner_body_at(
    body: &Body,
    parameters: &[String],
    type_arguments: &[IncanType],
) -> Result<Body, String> {
    let mut names = parameters.to_vec();
    let mut arguments = type_arguments.to_vec();
    for name in &body.type_parameters {
        if names.contains(name) {
            return Err(format!(
                "unsupported Body IR shadowed nominal and method type parameter {name}"
            ));
        }
        names.push(name.clone());
        arguments.push(IncanType::TypeVar(name.clone()));
    }
    let mut result = body.clone();
    let owner_bindings: Vec<TraitTypeArgument> = parameters
        .iter()
        .zip(type_arguments)
        .map(|(parameter, argument)| TraitTypeArgument {
            parameter: parameter.clone(),
            argument: argument.clone(),
        })
        .collect();
    result.set_nominal_instantiation(owner_bindings);
    result.trait_default_instantiation =
        close_trait_environment(&body.trait_default_instantiation, &names, &arguments)?;
    for local in &mut result.locals {
        local.ty = substitute(&local.ty, &names, &arguments)?;
    }
    crate::type_parameters::settle_inferred_loans(&body.locals, &mut result.locals);
    // An owner type argument keeps a value parameter's owned ABI, as a callable's own type argument does.
    for parameter in &mut result.params {
        *parameter = instantiate_parameter(parameter, &names, &arguments)?;
    }
    result.return_type = substitute(&result.return_type, &names, &arguments)?;
    close_result_requirements(&mut result, &names, &arguments)?;
    Ok(result)
}
