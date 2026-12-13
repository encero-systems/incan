//! Concrete standard Option and Result layouts shared with native enum operations.

use incan_lang::lang::derives::{self, DeriveId};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::size_of;
use std::sync::Arc;
use std::time::Instant;

use incan_lang::lang::surface::constructors::{ConstructorId, from_str as builtin_constructor};
use incan_lang::lang::surface::option_methods::OptionMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type};
use incan_mir_plan_native::{
    CalleeKind, Carrier, Constant, EnumDeclaration, EnumVariant, ExternalFunction, Operand as PlanOperand, OperandKind,
    Place, PlanType, Projection, RvalueKind, SourceSpan, TerminatorKind, Unwind, assign as plan_assign,
    carrier_position, place as plan_place, source_span,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, LoafCallable, Operand, OwnershipFact, Place as SourcePlace, StaticInitializer,
};
use incan_semantics_core::body_ir::{Constant as SourceConstant, Pattern, ResultVariantKind};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, IncanType, OPTIONAL_CALLABLE_INPUT, SymbolOrigin, generic};

use crate::body_index::BodyIndex;
use crate::callable_optionals::optional_input;
use crate::carrier_operands::boundary_plan_operand;
use crate::carrier_reads::{CarrierRead, visit_carrier_reads};
use crate::checked_values::scalar_place;
use crate::compiler_record_adapters::{authored_plan_checked_type, native_checked_type};
use crate::enums::validate_payload_patterns;
use crate::formatting::display_plan_value;
use crate::frame::{
    Builder, cleanup_exit, dereferenced_place, drop_all_owned, drop_owned, forget_owned, place_type, read_place,
    temporary, terminate_call, track_rvalue_moves, variant_payload_place,
};
use crate::frozen_plan::frozen_observation_type;
use crate::layout_types::{mutable_receiver_type, native_source_type};
use crate::native_type_identity::{ConstructorIndex, native_owner};
use crate::nominal_frames::{closed_arguments, closed_type, declaration_storage};
use crate::nominal_records::RecordedLayouts;
use crate::numerics::numeric_carrier;
use crate::plan_indices::{plan_index, table_position};
use crate::program_entries::frame_label;
use crate::static_matches::binding_carrier;
use crate::text_plan::clone_text;
use crate::trace_channel::{emit, tracing_products};
use crate::tuples::{is_tuple_type, tuple_fields, tuple_has_owners};
use crate::type_parameters::substitute;
use crate::unions::lower_union_declaration;

#[cfg(test)]
#[path = "tests/carrier_signatures.rs"]
mod carrier_signatures;

/// Retain concrete carriers after any layouts whose indices an earlier lowering already published.
///
/// `body_indices` belongs to this specialized module so carrier discovery and frame dispatch select the same
/// checked bodies in the same order.
pub(crate) fn intrinsic_declarations(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    body_indices: &BodyIndex,
    file: &str,
    retained: Vec<EnumDeclaration>,
    phase: &str,
    closed_signatures: Option<&mut ClosedCarrierSignatures>,
    recorded: &RecordedLayouts,
) -> Result<Vec<EnumDeclaration>, String> {
    let mut declarations = retained;
    let retained_count = declarations.len();
    let tracing = tracing_products();
    let started = tracing.then(Instant::now);
    let signatures = CarrierSignatures::new(body_indices, module);
    let mut pass = CarrierPass::new(
        constructors,
        module,
        &mut declarations,
        file,
        Some(&signatures),
        closed_signatures,
    );
    let mut bodies = Vec::new();
    for ty in declaration_storage(module) {
        if closed_type(ty) {
            pass.retain(ty)?;
        }
    }
    for delegation in &module.loaf_callables {
        if !delegation.type_parameters.is_empty() || !closed_arguments(&delegation.native_type_arguments) {
            continue;
        }
        for parameter in &delegation.parameters {
            if closed_type(parameter) {
                pass.retain(parameter)?;
            }
        }
        // A checked native instantiation may still contain its enclosing source function's binders. Its closed
        // function frame schedules those carriers; the declaration template does not authorize an open layout.
        if closed_type(&delegation.return_type) {
            pass.retain(&delegation.return_type)?;
        }
    }
    for declaration in &module.nominal_declarations {
        for ty in &declaration.field_types {
            // A Rust layout keeps a field without a carrier opaque; that field grants no read, write or construction.
            if native_owner(declaration) {
                let _ = pass.retain(ty);
            } else {
                pass.retain(ty)?;
            }
        }
    }
    for declaration in &module.enum_declarations {
        for variant in &declaration.variants {
            for ty in &variant.fields {
                pass.retain(ty)?;
            }
        }
    }
    for body in &module.bodies {
        if !body.type_parameters.is_empty() {
            continue;
        }
        pass.retain_body(body, recorded)?;
        if tracing {
            bodies.push(body);
        }
    }
    for declaration in &module.static_declarations {
        pass.retain(&declaration.ty)?;
        if let StaticInitializer::Computed(body) = &declaration.initial {
            pass.retain_role(body, recorded, CheckedBodyRole::StaticInitializer)?;
        }
    }
    if let Some(started) = started {
        let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let owners: Vec<String> = bodies.into_iter().map(frame_label).collect();
        let row = serde_json::json!({
            "phase": phase,
            "elapsed_ns": elapsed_ns,
            "bodies": owners,
            "nominals": module.nominal_declarations.len(),
            "enums": module.enum_declarations.len(),
            "statics": module.static_declarations.len(),
            "callable_candidates": pass.body_candidates + pass.loaf_candidates,
            "body_candidates": pass.body_candidates,
            "loaf_candidates": pass.loaf_candidates,
            "source_parameter_copy_slot_bytes": 0,
            "borrowed_parameter_slot_bytes": pass.borrowed_parameter_bytes,
            "borrowed_body_position_bytes": pass.borrowed_position_bytes,
            "loaf_signatures_indexed": module.loaf_callables.len(),
            "reused_closed_targets": pass.reused_closed_targets,
            "carriers_constructed": pass.declarations.len() - retained_count,
            "ordered_layouts": pass.declarations,
        });
        emit("carrier_traversal", "", &row.to_string());
    }
    Ok(declarations)
}

/// Append closed frame and poll carriers without renumbering layouts; refusal names its declaring frame position.
pub fn retain_body_carriers(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    declarations: &mut Vec<EnumDeclaration>,
    body: &Body,
    file: &str,
    recorded: &RecordedLayouts,
) -> Result<(), String> {
    CarrierPass::new(constructors, module, declarations, file, None, None).retain_body(body, recorded)
}

/// Retain a closed frame's carriers, borrowing the original operations if no role record already describes them.
pub(crate) fn retain_instance_carriers(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    declarations: &mut Vec<EnumDeclaration>,
    body: &Body,
    template: &Body,
    file: &str,
    recorded: &RecordedLayouts,
    role: CheckedBodyRole,
) -> Result<(), String> {
    CarrierPass::new(constructors, module, declarations, file, None, None).retain_frame(body, template, recorded, role)
}

/// Borrow ordered source positions and the current checked Loaf signatures for a whole declaration pass.
///
/// Runtime continuation replaces the linked callable table. Its checked records are indexed anew, while the body
/// positions belong to the shared append-only execution context.
struct CarrierSignatures<'a> {
    bodies: &'a BodyIndex,
    loaves: BTreeMap<&'a CanonicalSymbolId, Vec<&'a LoafCallable>>,
}

impl<'a> CarrierSignatures<'a> {
    /// Index each current linked signature once, preserving the checked table's order and borrowing its payload.
    fn new(bodies: &'a BodyIndex, module: &'a BodyIrModule) -> Self {
        let mut loaves: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for callable in &module.loaf_callables {
            loaves.entry(&callable.canonical).or_default().push(callable);
        }
        Self { bodies, loaves }
    }

    /// The linked candidates for this canonical owner in their checked declaration order.
    fn linked(&self, identity: &CanonicalSymbolId) -> impl Iterator<Item = &'a LoafCallable> + '_ {
        self.loaves.get(identity).into_iter().flatten().copied()
    }
}

/// The fields a linked callable contributes to closed carrier signature selection.
struct LinkedCarrierSignature {
    binders: Vec<String>,
    parameters: Vec<IncanType>,
    result: IncanType,
}

impl LinkedCarrierSignature {
    /// Copy only the checked signature fields used in carrier substitution.
    fn new(callable: &LoafCallable) -> Self {
        Self {
            binders: callable.type_parameters.clone(),
            parameters: callable.parameters.clone(),
            result: callable.return_type.clone(),
        }
    }

    /// Compare the fields this callable contributes to the previous closed type sequence.
    fn matches(&self, callable: &LoafCallable) -> bool {
        self.binders == callable.type_parameters
            && self.parameters == callable.parameters
            && self.result == callable.return_type
    }
}

/// The ordered checked candidates for one owner and each successful closed type sequence they supplied.
struct ClosedCarrierOwner {
    source_positions: Vec<usize>,
    linked: Vec<LinkedCarrierSignature>,
    closed: BTreeMap<Vec<IncanType>, Arc<[IncanType]>>,
}

/// Substitution results retained within one planning request as its runtime context grows.
///
/// Ordinary source bodies keep their earlier positions through continuation. The linked table can be replaced, so
/// each owner also retains its exact ordered signature projection. Type sequences still take the current pass's
/// carrier retention route, which can see newly admitted nominal declarations.
#[derive(Default)]
pub(crate) struct ClosedCarrierSignatures {
    owners: BTreeMap<CanonicalSymbolId, ClosedCarrierOwner>,
}

impl ClosedCarrierSignatures {
    /// Discard results whose ordered source or linked candidates changed since the last pass.
    fn keep_selected(&mut self, signatures: &CarrierSignatures<'_>) {
        self.owners.retain(|identity, owner| {
            if owner.source_positions.as_slice() != signatures.bodies.positions(identity) {
                return false;
            }
            let mut current = signatures.linked(identity);
            owner
                .linked
                .iter()
                .all(|stored| current.next().is_some_and(|item| stored.matches(item)))
                && current.next().is_none()
        });
    }

    /// Share a successful prior substitution by canonical owner and exact type arguments.
    fn lookup(&self, identity: &CanonicalSymbolId, arguments: &[IncanType]) -> Option<Arc<[IncanType]>> {
        self.owners.get(identity)?.closed.get(arguments).cloned()
    }

    /// Keep a fully retained substitution with the candidate projection that produced it.
    fn remember(
        &mut self,
        signatures: &CarrierSignatures<'_>,
        identity: &CanonicalSymbolId,
        arguments: &[IncanType],
        types: Vec<IncanType>,
    ) {
        let owner = self
            .owners
            .entry(identity.clone())
            .or_insert_with(|| ClosedCarrierOwner {
                source_positions: signatures.bodies.positions(identity).to_vec(),
                linked: signatures.linked(identity).map(LinkedCarrierSignature::new).collect(),
                closed: BTreeMap::new(),
            });
        owner.closed.insert(arguments.to_vec(), types.into());
    }
}

/// A type can name a validated carrier, or have completed its full retention including nested types, or both.
#[derive(Default)]
struct CarrierTypeState {
    declares_layout: bool,
    retained: bool,
}

/// The successful type work and the validated prefix of a pass's append-only carrier declarations.
#[derive(Default)]
struct CarrierInventory {
    types: HashMap<IncanType, CarrierTypeState>,
    checked_layouts: usize,
}

impl CarrierInventory {
    /// Find a matching layout in the validated prefix or advance to the first match or refusal in declaration order.
    fn has_layout(&mut self, declarations: &[EnumDeclaration], ty: &IncanType) -> Result<bool, String> {
        if self.types.get(ty).is_some_and(|state| state.declares_layout) {
            return Ok(true);
        }
        for declaration in &declarations[self.checked_layouts..] {
            let key = declaration.semantic_key.as_ref().map(native_checked_type).transpose()?;
            self.checked_layouts += 1;
            if let Some(key) = key {
                let matches = key == *ty;
                self.types.entry(key).or_default().declares_layout = true;
                if matches {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

/// One carrier inventory pass over a module context: the carriers it appends and the closed types it has retained.
///
/// A pass only appends carriers. Once [`retain_carrier`] has accepted a type, every later call for an equal type finds
/// that type's carriers and changes nothing, so the pass skips the call instead of comparing the type with every
/// carrier again; a whole-program inventory names the same types in thousands of frames. A refused type is not
/// remembered and refuses again.
struct CarrierPass<'a> {
    constructors: &'a ConstructorIndex,
    module: &'a BodyIrModule,
    declarations: &'a mut Vec<EnumDeclaration>,
    file: &'a str,
    signatures: Option<&'a CarrierSignatures<'a>>,
    closed_signatures: Option<&'a mut ClosedCarrierSignatures>,
    inventory: CarrierInventory,
    retained_calls: HashSet<(&'a CanonicalSymbolId, &'a [IncanType])>,
    body_candidates: usize,
    loaf_candidates: usize,
    reused_closed_targets: usize,
    borrowed_position_bytes: usize,
    /// In-place source parameter type slots, excluding allocations made later by type substitution.
    borrowed_parameter_bytes: usize,
}

impl<'a> CarrierPass<'a> {
    /// Start demand discovery against one checked context and its already assigned carrier slots.
    fn new(
        constructors: &'a ConstructorIndex,
        module: &'a BodyIrModule,
        declarations: &'a mut Vec<EnumDeclaration>,
        file: &'a str,
        signatures: Option<&'a CarrierSignatures<'a>>,
        mut closed_signatures: Option<&'a mut ClosedCarrierSignatures>,
    ) -> Self {
        if let (Some(signatures), Some(closed)) = (signatures, closed_signatures.as_deref_mut()) {
            closed.keep_selected(signatures);
        }
        Self {
            constructors,
            module,
            declarations,
            file,
            signatures,
            closed_signatures,
            inventory: CarrierInventory::default(),
            retained_calls: HashSet::new(),
            body_candidates: 0,
            loaf_candidates: 0,
            reused_closed_targets: 0,
            borrowed_position_bytes: 0,
            borrowed_parameter_bytes: 0,
        }
    }

    /// Retain one closed type's carriers, once per pass.
    fn retain(&mut self, ty: &IncanType) -> Result<(), String> {
        if self.inventory.types.get(ty).is_some_and(|state| state.retained) {
            return Ok(());
        }
        retain_carrier_with_inventory(
            self.constructors,
            self.module,
            self.declarations,
            ty,
            self.file,
            &mut self.inventory,
        )?;
        self.inventory.types.entry(ty.clone()).or_default().retained = true;
        Ok(())
    }

    /// Retain a frame's result, local and statement carrier inputs in their native layout order.
    fn retain_body(&mut self, body: &'a Body, recorded: &'a RecordedLayouts) -> Result<(), String> {
        self.retain_role(body, recorded, CheckedBodyRole::Callable)
    }

    /// Retain the checked layout for one frame role without confusing a replacement's carriers with its wrapper.
    fn retain_role(
        &mut self,
        body: &'a Body,
        recorded: &'a RecordedLayouts,
        role: CheckedBodyRole,
    ) -> Result<(), String> {
        self.retain_frame(body, body, recorded, role)
    }

    /// Interpret the template's carrier demands against the effective local storage.
    fn retain_frame(
        &mut self,
        body: &'a Body,
        template: &'a Body,
        recorded: &'a RecordedLayouts,
        role: CheckedBodyRole,
    ) -> Result<(), String> {
        self.retain(&body.return_type)
            .map_err(|reason| format!("{reason} in {} return carrier", body.name))?;
        for (index, local) in body.locals.iter().enumerate() {
            self.retain(&local.ty)
                .map_err(|reason| format!("{reason} in {} local {index} carrier", body.name))?;
        }
        self.retain_body_reads(body, template, recorded, role)
            .map_err(|reason| format!("{reason} in {} iteration carriers", body.name))
    }

    /// Apply authenticated operations to the current frame storage, or read the producer's live statements.
    fn retain_body_reads(
        &mut self,
        body: &'a Body,
        template: &'a Body,
        recorded: &'a RecordedLayouts,
        role: CheckedBodyRole,
    ) -> Result<(), String> {
        let frame = if role == CheckedBodyRole::Callable {
            recorded.namespace_frame(body)?
        } else {
            recorded.namespace_role(body, role)?
        };
        if let Some(frame) = frame {
            for read in &frame.facts.demands.carriers {
                self.retain_read(body, read.into(), frame.rebound_calls)?;
            }
            return Ok(());
        }
        visit_carrier_reads(template, &mut |read| self.retain_read(body, read, None))
    }

    /// Select one carrier using current local types and the checked dispatch locator.
    fn retain_read(
        &mut self,
        body: &'a Body,
        read: CarrierRead<'a>,
        rebindings: Option<&'a BTreeMap<CanonicalSymbolId, CanonicalSymbolId>>,
    ) -> Result<(), String> {
        match read {
            CarrierRead::Call(target, arguments, rebindable) => {
                let identity = if rebindable {
                    rebindings.and_then(|moved| moved.get(target)).unwrap_or(target)
                } else {
                    target
                };
                self.retain_call(identity, arguments)
            }
            CarrierRead::Argument(ty) => self.retain(ty),
            CarrierRead::Iteration(item) => {
                let local = item
                    .and_then(|item| body.locals.get(item))
                    .ok_or("unsupported Body IR consuming iteration global item")?;
                self.retain(&generic("Option".into(), vec![local.ty.clone()]))
            }
            CarrierRead::MatchBinding(local) => {
                let local = body.locals.get(local).ok_or("invalid checked static match binding")?;
                self.retain(&binding_carrier(&local.ty))
            }
            CarrierRead::StoredWalk(local) => {
                let local = body.locals.get(local).ok_or("invalid checked stored walk receiver")?;
                crate::stored_collection_abi::retain_walk_carriers(&local.ty, &mut |ty| self.retain(ty))
            }
        }
    }

    /// Retain closed source and published free-function signatures, including carriers absent from locals.
    fn retain_call(&mut self, identity: &'a CanonicalSymbolId, arguments: &'a [IncanType]) -> Result<(), String> {
        // Local spellings can name the same closed target. This pass holds one immutable candidate table.
        let demand = (identity, arguments);
        if self.retained_calls.contains(&demand) {
            return Ok(());
        }
        if let Some(types) = self
            .closed_signatures
            .as_deref()
            .and_then(|closed| closed.lookup(identity, arguments))
        {
            for ty in types.iter() {
                self.retain(ty)?;
            }
            self.reused_closed_targets += 1;
            self.retained_calls.insert(demand);
            return Ok(());
        }
        let module = self.module;
        if let Some(signatures) = self.signatures {
            let positions = signatures.bodies.positions(identity);
            self.borrowed_position_bytes += std::mem::size_of_val(positions);
            let bodies = positions.iter().map(|position| &module.bodies[*position]);
            let mut closed = self.closed_signatures.is_some().then(Vec::new);
            self.retain_signatures(identity, arguments, bodies, signatures.linked(identity), &mut closed)?;
            if let (Some(cache), Some(types)) = (self.closed_signatures.as_deref_mut(), closed) {
                cache.remember(signatures, identity, arguments, types);
            }
        } else {
            self.retain_signatures(
                identity,
                arguments,
                module.bodies.iter(),
                module.loaf_callables.iter(),
                &mut None,
            )?;
        }
        self.retained_calls.insert(demand);
        Ok(())
    }

    /// Close matching source signatures before linked signatures, preserving checked arity and refusal rules.
    fn retain_signatures<'b>(
        &mut self,
        identity: &CanonicalSymbolId,
        arguments: &[IncanType],
        bodies: impl Iterator<Item = &'b Body>,
        loaves: impl Iterator<Item = &'b LoafCallable>,
        closed: &mut Option<Vec<IncanType>>,
    ) -> Result<(), String> {
        for candidate in bodies {
            self.body_candidates += 1;
            if candidate.canonical.as_ref() != Some(identity) || candidate.type_parameters.len() != arguments.len() {
                continue;
            }
            self.borrowed_parameter_bytes += candidate.params.len() * size_of::<IncanType>();
            self.retain_closed_signature(
                candidate.params.iter().map(|parameter| &parameter.ty),
                &candidate.return_type,
                &candidate.type_parameters,
                arguments,
                closed,
            )?;
        }
        for delegation in loaves {
            self.loaf_candidates += 1;
            if &delegation.canonical != identity {
                continue;
            }
            if arguments.len() != delegation.type_parameters.len() {
                return Err("the standard library carrier type argument count is unsupported".into());
            }
            self.retain_closed_signature(
                delegation.parameters.iter(),
                &delegation.return_type,
                &delegation.type_parameters,
                arguments,
                closed,
            )?;
        }
        Ok(())
    }

    /// Close a retained callable's signature from checked type arguments before any operand needs its carrier.
    fn retain_closed_signature<'b>(
        &mut self,
        parameters: impl Iterator<Item = &'b IncanType>,
        result: &'b IncanType,
        names: &[String],
        arguments: &[IncanType],
        closed: &mut Option<Vec<IncanType>>,
    ) -> Result<(), String> {
        for ty in parameters.chain(std::iter::once(result)) {
            let instantiated = substitute(ty, names, arguments)?;
            self.retain(&instantiated)?;
            if let Some(types) = closed {
                types.push(instantiated);
            }
        }
        Ok(())
    }
}

/// Retain one concrete standard layout once; nested carriers precede their containing carrier.
pub fn retain_carrier(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    declarations: &mut Vec<EnumDeclaration>,
    ty: &IncanType,
    file: &str,
) -> Result<(), String> {
    retain_carrier_with_inventory(
        constructors,
        module,
        declarations,
        ty,
        file,
        &mut CarrierInventory::default(),
    )
}

/// Retain nested layouts in order, sharing the current pass's validated prefix as declarations are appended.
fn retain_carrier_with_inventory(
    constructors: &ConstructorIndex,
    module: &BodyIrModule,
    declarations: &mut Vec<EnumDeclaration>,
    ty: &IncanType,
    file: &str,
    inventory: &mut CarrierInventory,
) -> Result<(), String> {
    match ty {
        IncanType::Tuple(elements) => {
            // A carrier held only as a tuple element still needs its own layout.
            for element in elements {
                retain_carrier_with_inventory(constructors, module, declarations, element, file, inventory)?;
            }
        }
        IncanType::Generic { base, args } => {
            for argument in args {
                retain_carrier_with_inventory(constructors, module, declarations, argument, file, inventory)?;
            }
            if let IncanType::Function { params, .. } = ty.callable_view_signature()
                && !matches!(ty, IncanType::Function { .. })
            {
                for parameter in params.iter().filter(|parameter| parameter.has_default) {
                    let optional = optional_input(parameter.ty.clone());
                    retain_carrier_with_inventory(constructors, module, declarations, &optional, file, inventory)?;
                }
            }
            let kind = collection_type(base);
            let is_option = kind == Some(CollectionTypeId::Option) || base == OPTIONAL_CALLABLE_INPUT;
            let is_result = kind == Some(CollectionTypeId::Result);
            if !is_option && !is_result && !ty.is_union() {
                return Ok(());
            }
            if inventory.has_layout(declarations, ty)? {
                return Ok(());
            }
            if ty.is_union() {
                let declaration = lower_union_declaration(constructors, module, ty, file, declarations)?;
                declarations.push(declaration);
                return Ok(());
            }
            if (is_option && args.len() != 1) || (is_result && args.len() != 2) {
                return Err(format!("unsupported Body IR type {ty}"));
            }
            let mut fields = Vec::with_capacity(args.len());
            for (index, argument) in args.iter().enumerate() {
                let field = native_source_type(
                    constructors,
                    &module.nominal_declarations,
                    &module.enum_declarations,
                    &[],
                    argument,
                    declarations,
                    "",
                )
                .map_err(|reason| format!("{reason} in {base} payload {index} of {ty}"))?;
                fields.push(field);
            }
            let (variants, carrier) = if is_result {
                (
                    vec![
                        EnumVariant {
                            name: "Ok".into(),
                            fields: vec![fields[0].clone()],
                        },
                        EnumVariant {
                            name: "Err".into(),
                            fields: vec![fields[1].clone()],
                        },
                    ],
                    Carrier::Result,
                )
            } else {
                (
                    vec![
                        EnumVariant {
                            name: "None".into(),
                            fields: Vec::new(),
                        },
                        EnumVariant {
                            name: "Some".into(),
                            fields: vec![fields[0].clone()],
                        },
                    ],
                    Carrier::Option,
                )
            };
            let semantic_key =
                authored_plan_checked_type(ty, file, &constructors.source_files, &constructors.package_versions)?;
            let mut declaration = EnumDeclaration::new(
                format!("__IncanCarrier{}", declarations.len()),
                false,
                variants,
                vec![derives::as_str(DeriveId::Clone).into()],
                source_span(file, 1, 1),
            );
            declaration.carrier = carrier;
            declaration.semantic_key = Some(semantic_key);
            declaration.source_type = ty.to_string();
            declaration.closure_items = carrier_closure_items(&declaration);
            declarations.push(declaration);
        }
        IncanType::Function { params, return_type } => {
            for parameter in params {
                retain_carrier_with_inventory(constructors, module, declarations, &parameter.ty, file, inventory)?;
            }
            retain_carrier_with_inventory(constructors, module, declarations, return_type, file, inventory)?;
        }
        IncanType::Ref(inner) | IncanType::RefMut(inner) => {
            retain_carrier_with_inventory(constructors, module, declarations, inner, file, inventory)?;
        }
        _ => {}
    }
    Ok(())
}

/// Name one private callable object alias for each owning callable a carrier's payloads hold, in payload order.
fn carrier_closure_items(declaration: &EnumDeclaration) -> Vec<String> {
    declaration
        .variants
        .iter()
        .flat_map(|variant| variant.fields.iter())
        .enumerate()
        .filter(|(_, field)| matches!(field, PlanType::Closure(_)))
        .map(|(index, _)| format!("{}_callable_{index}", declaration.name))
        .collect()
}

/// Evaluate an owned replacement before dropping its old field, keeping the enclosing owner initialized.
pub fn replace_owned_destination(builder: &mut Builder, target: Place, operation: RvalueKind, span: &SourceSpan) {
    if target.projection == Projection::Whole {
        track_rvalue_moves(builder, &operation);
        drop_owned(builder, target.local, span);
        let local = target.local;
        builder.emit(plan_assign(target, operation, span));
        builder.owned.push(local);
        return;
    }
    let replacement = temporary(builder, place_type(&builder.locals, &target), span);
    track_rvalue_moves(builder, &operation);
    builder.emit(plan_assign(replacement.clone(), operation, span));
    builder.owned.push(replacement.local);
    let continuation = builder.new_block(span);
    let cleanup = cleanup_exit(builder, span);
    builder.finish(
        TerminatorKind::Drop(target.clone(), continuation, Unwind::Cleanup(cleanup)),
        span,
    );
    builder.select(continuation);
    forget_owned(builder, replacement.local);
    builder.emit(plan_assign(
        target,
        RvalueKind::Use(read_place(replacement, true, span)),
        span,
    ));
}

/// Copy scalar and frozen payloads, including baked text and byte slices in tuples. Clone an active owned payload.
pub fn carrier_payload_value(builder: &mut Builder, place: Place, span: &SourceSpan) -> Result<PlanOperand, String> {
    let ty = place_type(&builder.locals, &place);
    if matches!(ty, PlanType::Tuple(_)) {
        return clone_tuple_operand(builder, place, span);
    }
    if let PlanType::Closure(signature) = &ty {
        return crate::callable_values::cloned_closure(builder, place, signature, span);
    }
    let declaration = carrier_payload_clone_declaration(&ty, span)
        .map_err(|error| format!("{error} in {} at {}", builder.name, span.line))?;
    let Some(declaration) = declaration else {
        return Ok(read_place(place, false, span));
    };
    let output = emit_borrowed_native_value(builder, place, declaration, span);
    Ok(read_place(output, true, span))
}

/// Declare the native Clone of a checked active payload. Primitive and already borrowed payloads copy in place.
pub(crate) fn carrier_payload_clone_declaration(
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    if numeric_carrier(ty) || matches!(ty, PlanType::Bool | PlanType::Unit) || frozen_observation_type(ty) {
        return Ok(None);
    }
    let reference = match ty {
        PlanType::FunctionPointer(_)
        | PlanType::ScalarRef(_)
        | PlanType::StringRef
        | PlanType::ListRef(..)
        | PlanType::SetRef(_)
        | PlanType::DictRef(..)
        | PlanType::TupleRef(_)
        | PlanType::ModelRef(..)
        | PlanType::EnumRef(..)
        | PlanType::ValidationErrorRef => return Ok(None),
        PlanType::String => PlanType::StringRef,
        PlanType::ValidationError => PlanType::ValidationErrorRef,
        PlanType::List(leaf, depth) => PlanType::ListRef(leaf.clone(), *depth),
        PlanType::Set(leaf) => PlanType::SetRef(leaf.clone()),
        PlanType::Dict(key, value) => PlanType::DictRef(key.clone(), value.clone()),
        PlanType::Enum(owner, name) => PlanType::EnumRef(*owner, name.clone()),
        PlanType::Model(owner, name) => PlanType::ModelRef(*owner, name.clone()),
        _ => return Err(format!("unsupported Body IR intrinsic payload clone type {ty:?}")),
    };
    Ok(Some(ExternalFunction {
        path: "core::clone::Clone::clone".into(),
        type_arguments: vec![ty.clone()],
        parameters: vec![reference],
        return_type: ty.clone(),
        span: span.clone(),
    }))
}

/// Snapshot tuple elements without partially moving an owned tuple, cloning each owned element in place.
pub fn clone_tuple_operand(builder: &mut Builder, value: Place, span: &SourceSpan) -> Result<PlanOperand, String> {
    let ty = place_type(&builder.locals, &value);
    let mut operands = Vec::new();
    for field in tuple_fields(&value, &ty, span)? {
        let field_type = place_type(&builder.locals, &field);
        if field_type == PlanType::String {
            operands.push(read_place(clone_text(builder, field, span)?, true, span));
        } else if is_tuple_type(&field_type) {
            operands.push(clone_tuple_operand(builder, field, span)?);
        } else {
            // Scalars are copied; an owned list or enum carrier is cloned through its real Clone implementation.
            operands.push(carrier_payload_value(builder, field, span)?);
        }
    }
    // A tuple read through a shared or exclusive reference clones into the owned tuple it names.
    let owned_type = match ty {
        PlanType::TupleRef(elements) | PlanType::TupleMutRef(elements) => PlanType::Tuple(elements),
        other => other,
    };
    let result = temporary(builder, owned_type.clone(), span);
    let operation = RvalueKind::Tuple(operands);
    track_rvalue_moves(builder, &operation);
    builder.emit(plan_assign(result.clone(), operation, span));
    let owned = tuple_has_owners(&owned_type);
    if owned {
        builder.owned.push(result.local);
    }
    Ok(read_place(result, true, span))
}

/// Instantiate one native callee against a checked carrier or payload type and its shared reference.
pub fn borrowed_native_value(
    builder: &mut Builder,
    path: &str,
    source: Place,
    ty: PlanType,
    reference_type: PlanType,
    result_type: PlanType,
    span: &SourceSpan,
) -> Place {
    let declaration = ExternalFunction {
        path: path.to_owned(),
        type_arguments: vec![ty],
        parameters: vec![reference_type],
        return_type: result_type,
        span: span.clone(),
    };
    emit_borrowed_native_value(builder, source, declaration, span)
}

/// Borrow storage once and emit the selected native transformation of that exact reference.
fn emit_borrowed_native_value(
    builder: &mut Builder,
    source: Place,
    declaration: ExternalFunction,
    span: &SourceSpan,
) -> Place {
    let reference = temporary(builder, declaration.parameters[0].clone(), span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(source), span));
    let output = temporary(builder, declaration.return_type.clone(), span);
    let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
    builder.externals.push(declaration);
    terminate_call(
        builder,
        callee,
        vec![read_place(reference, false, span)],
        output.clone(),
        span,
    );
    builder.owned.push(output.local);
    output
}

/// Match intrinsic Result facts; ordinary source constructor spellings never authorize a standard carrier.
pub fn intrinsic_pattern(declaration: &EnumDeclaration, pattern: &Pattern) -> Result<i64, String> {
    if matches!(pattern, Pattern::Wildcard) {
        return Ok(-1);
    }
    if let Some((carrier, slot, fields)) = intrinsic_variant(pattern)
        && carrier == declaration.carrier
    {
        validate_payload_patterns(fields)?;
        return Ok(slot);
    }
    if matches!(pattern, Pattern::Result { .. }) {
        return Err("invalid Body IR Result pattern".into());
    }
    Err("unsupported Body IR intrinsic carrier pattern".into())
}

/// Select the canonical carrier and slot from checked pattern identity without opening scrutinee storage.
pub(crate) fn intrinsic_variant(pattern: &Pattern) -> Option<(Carrier, i64, &[Pattern])> {
    match pattern {
        Pattern::Literal(SourceConstant::None) => Some((Carrier::Option, 0, &[])),
        Pattern::Enum {
            canonical: Some(canonical),
            fields,
            ..
        } if canonical.origin == SymbolOrigin::Builtin => match builtin_constructor(&canonical.declaration_name) {
            Some(ConstructorId::Some) if fields.len() == 1 => Some((Carrier::Option, 1, fields)),
            Some(ConstructorId::None) if fields.is_empty() => Some((Carrier::Option, 0, fields)),
            _ => None,
        },
        Pattern::Result { variant, fields } if fields.len() == 1 => {
            Some((Carrier::Result, i64::from(*variant == ResultVariantKind::Err), fields))
        }
        _ => None,
    }
}

/// Test a checked variant through the adapter's native discriminant comparison.
pub fn variant_condition(builder: &mut Builder, source: &Place, slot: i64, span: &SourceSpan) -> PlanOperand {
    let condition = temporary(builder, PlanType::Bool, span);
    builder.emit(plan_assign(
        condition.clone(),
        RvalueKind::IsVariant(source.clone(), slot),
        span,
    ));
    read_place(condition, false, span)
}

/// Require a retained concrete Result carrier before reading its variant payload layout.
pub fn result_layout(builder: &Builder, ty: &PlanType) -> Result<(i64, EnumDeclaration), String> {
    if let PlanType::Enum(owner, _) = ty
        && *owner >= plan_index(builder.enums().len())
    {
        let declaration = &builder.intrinsics[table_position(carrier_position(*owner))];
        if declaration.carrier == Carrier::Result {
            return Ok((*owner, declaration.clone()));
        }
    }
    Err("unsupported Body IR TryPropagate outside Result".into())
}

/// Move the selected payload once; error returns drop every other initialized owner before returning. A `const` str
/// error becomes the owned text the enclosing `Result[T, str]` carries, as at any other owned text boundary; any other
/// differing error type is refused. A kept payload whose storage differs from the destination's, such as a native
/// `Option[list[u8]]` kept as `Option[bytes]`, converts at the destination as a pattern binding's payload does.
pub fn propagate_result(
    builder: &mut Builder,
    source: Place,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let (_, input) = result_layout(builder, &place_type(&builder.locals, &source))?;
    let output_type = builder.locals[0].ty.clone();
    let (output_owner, output) = result_layout(builder, &output_type)?;
    let owns_text = input.variants[1].fields.as_slice() == [PlanType::FrozenStr]
        && output.variants[1].fields.as_slice() == [PlanType::String];
    if input.variants[1].fields != output.variants[1].fields && !owns_text {
        return Err("unsupported Body IR TryPropagate error conversion without retained conversion target".into());
    }
    let failure = builder.new_block(span);
    let success = builder.new_block(span);
    let condition = variant_condition(builder, &source, 0, span);
    builder.finish(TerminatorKind::SwitchBool(condition, failure, success), span);
    // The carrier has one active payload. Both edges move it, so neither drops the emptied carrier.
    forget_owned(builder, source.local);
    let owners = builder.owned.clone();
    builder.select(failure);
    let error_type = input.variants[1].fields[0].clone();
    let error = variant_payload_place(&source, 1, 0, error_type, span)?;
    let mut propagated = read_place(error.clone(), true, span);
    if owns_text {
        let text = display_plan_value(builder, read_place(error, false, span), span, false)?;
        propagated = read_place(text, true, span);
    }
    builder.emit(plan_assign(
        plan_place(0, span),
        RvalueKind::Enum(output_owner, 1, vec![propagated]),
        span,
    ));
    drop_all_owned(builder, span);
    builder.finish(TerminatorKind::Return, span);
    builder.select(success);
    builder.owned = owners;
    let value_type = input.variants[0].fields[0].clone();
    let value = variant_payload_place(&source, 0, 0, value_type.clone(), span)?;
    let local = destination.local;
    let destination_type = place_type(&builder.locals, &destination);
    let mut kept = read_place(value, true, span);
    if value_type != destination_type {
        kept = boundary_plan_operand(builder, kept, &destination_type, span)?;
        track_rvalue_moves(builder, &RvalueKind::Use(kept.clone()));
    }
    builder.emit(plan_assign(destination, RvalueKind::Use(kept), span));
    if matches!(
        destination_type,
        PlanType::ValidationError | PlanType::String | PlanType::Enum(..) | PlanType::Model(..) | PlanType::List(..)
    ) {
        builder.owned.push(local);
    }
    Ok(())
}

/// Resolve only a retained standard carrier, keeping source enums on their existing canonical path.
pub fn carrier_layout(builder: &Builder, ty: &PlanType) -> Result<(i64, EnumDeclaration), String> {
    retained_carrier_layout(builder.enums().len(), &builder.intrinsics, ty)
        .map(|(owner, declaration)| (owner, declaration.clone()))
        .ok_or_else(|| "unsupported Body IR intrinsic carrier receiver".into())
}

/// Lend intrinsic carrier metadata independently of the executable frame that uses its payload.
pub(crate) fn retained_carrier_layout<'a>(
    source_enum_count: usize,
    intrinsics: &'a [EnumDeclaration],
    ty: &PlanType,
) -> Option<(i64, &'a EnumDeclaration)> {
    let PlanType::Enum(owner, _) = ty else { return None };
    if *owner < plan_index(source_enum_count) {
        return None;
    }
    intrinsics
        .get(table_position(carrier_position(*owner)))
        .map(|declaration| (*owner, declaration))
}

/// Materialize None using the checked unit or concrete Option destination contract.
pub fn none_operand(builder: &mut Builder, ty: &PlanType, span: &SourceSpan) -> Result<PlanOperand, String> {
    if *ty == PlanType::Unit {
        return Ok(PlanOperand {
            kind: OperandKind::Literal(Constant::Unit),
            span: span.clone(),
        });
    }
    let (owner, declaration) = carrier_layout(builder, ty)?;
    if declaration.carrier != Carrier::Option {
        return Err("unsupported Body IR None outside Option".into());
    }
    let output = temporary(builder, ty.clone(), span);
    replace_owned_destination(builder, output.clone(), RvalueKind::Enum(owner, 0, Vec::new()), span);
    Ok(read_place(output, true, span))
}

/// Render a retained standard carrier through legacy Debug formatting, without moving the source.
pub fn format_carrier(builder: &mut Builder, source: Place, span: &SourceSpan) -> Result<Place, String> {
    let (owner, declaration) = carrier_layout(builder, &place_type(&builder.locals, &source))?;
    let ty = PlanType::Enum(owner, declaration.name.clone());
    Ok(borrowed_native_value(
        builder,
        "incan_native_runtime::format_carrier",
        source,
        ty,
        PlanType::EnumRef(owner, declaration.name),
        PlanType::String,
        span,
    ))
}

/// Transfer active payload owners before replacing and tracking one concrete carrier destination.
pub fn assign_carrier(
    builder: &mut Builder,
    target: Place,
    owner: i64,
    slot: i64,
    operands: Vec<PlanOperand>,
    span: &SourceSpan,
) {
    replace_owned_destination(builder, target, RvalueKind::Enum(owner, slot, operands), span);
}

/// Lend the active Option payload through its original place, preserving the tag and the source owner.
pub fn lower_option_as_mut(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let [ArgumentElement::One(Operand::Place(read))] = arguments else {
        return Err("invalid Body IR Option.as_mut receiver".into());
    };
    if read.fact != OwnershipFact::MutBorrow {
        return Err("invalid Body IR Option.as_mut without exclusive receiver access".into());
    }
    let mut source = scalar_place(builder, &read.place, span)?;
    if let PlanType::EnumMutRef(owner, name) = place_type(&builder.locals, &source) {
        source = dereferenced_place(&source, PlanType::Enum(owner, name), span)?;
    }
    let Some(destination) = destination else {
        return Ok(());
    };
    let output = scalar_place(builder, destination, span)?;
    let (_, input) = carrier_layout(builder, &place_type(&builder.locals, &source))?;
    let (owner, result) = carrier_layout(builder, &place_type(&builder.locals, &output))?;
    if input.carrier != Carrier::Option || result.carrier != Carrier::Option {
        return Err("invalid Body IR Option.as_mut carrier".into());
    }
    let [payload] = input.variants[1].fields.as_slice() else {
        return Err("invalid Body IR Option.as_mut payload".into());
    };
    let reference = mutable_receiver_type(payload.clone())?;
    if result.variants[1].fields.as_slice() != [reference.clone()] {
        return Err("invalid Body IR Option.as_mut result payload".into());
    }

    let absent = builder.new_block(span);
    let present = builder.new_block(span);
    let join = builder.new_block(span);
    let condition = variant_condition(builder, &source, 1, span);
    builder.finish(TerminatorKind::SwitchBool(condition, absent, present), span);
    let owners = builder.owned.clone();
    builder.select(absent);
    assign_carrier(builder, output.clone(), owner, 0, Vec::new(), span);
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(present);
    builder.owned = owners;
    let field = variant_payload_place(&source, 1, 0, payload.clone(), span)?;
    let loan = temporary(builder, reference, span);
    builder.emit(plan_assign(loan.clone(), RvalueKind::MutBorrow(field), span));
    assign_carrier(builder, output, owner, 1, vec![read_place(loan, true, span)], span);
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(join);
    Ok(())
}

/// Lower retained carrier predicates and eager defaults using the shared discriminant and payload machinery.
pub fn lower_carrier_method_plan(
    builder: &mut Builder,
    option_method: Option<OptionMethodId>,
    result_method: Option<ResultMethodId>,
    source: Place,
    target: Place,
    fallback: Option<PlanOperand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (_, declaration) = carrier_layout(builder, &place_type(&builder.locals, &source))?;
    let mut present = if declaration.carrier == Carrier::Option { 1 } else { 0 };
    let predicate = matches!(option_method, Some(OptionMethodId::IsSome | OptionMethodId::IsNone))
        || matches!(result_method, Some(ResultMethodId::IsOk | ResultMethodId::IsErr));
    if predicate {
        if option_method == Some(OptionMethodId::IsNone) || result_method == Some(ResultMethodId::IsErr) {
            present = 1 - present;
        }
        let condition = variant_condition(builder, &source, present, span);
        builder.emit(plan_assign(target, RvalueKind::Use(condition), span));
        return Ok(());
    }
    if option_method == Some(OptionMethodId::Unwrap) || result_method == Some(ResultMethodId::Unwrap) {
        return lower_carrier_unwrap(builder, &declaration, present, source, target, span);
    }
    if option_method != Some(OptionMethodId::UnwrapOr) && result_method != Some(ResultMethodId::UnwrapOr) {
        return Err("unsupported Body IR intrinsic carrier method".into());
    }
    match fallback {
        Some(value) => lower_carrier_default(builder, &declaration, present, (source, target), value, span),
        None => Err("unsupported Body IR carrier missing default".into()),
    }
}

/// Project a carrier's payload where the carrier lives, keeping the field or reference path that reached it.
fn carrier_payload_place(source: &Place, variant: i64, ty: PlanType, span: &SourceSpan) -> Result<Place, String> {
    variant_payload_place(source, variant, 0, ty, span)
}

/// Whether a carrier payload owns resources its destination must drop.
fn payload_owns(ty: &PlanType) -> bool {
    !numeric_carrier(ty) && *ty != PlanType::Bool && *ty != PlanType::Unit
}

/// Select the active borrowed payload, or fail through the runtime exactly as legacy's `unwrap` does.
fn lower_carrier_unwrap(
    builder: &mut Builder,
    declaration: &EnumDeclaration,
    present: i64,
    source: Place,
    target: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let payload_type = declaration.variants[table_position(present)].fields[0].clone();
    let selected = builder.new_block(span);
    let missing = builder.new_block(span);
    let incoming = builder.owned.clone();
    let condition = variant_condition(builder, &source, present, span);
    builder.finish(TerminatorKind::SwitchBool(condition, missing, selected), span);
    // `None` fails with the standard message; `Err` passes a clone of its payload so the message renders it as Debug.
    builder.select(missing);
    let unit = temporary(builder, PlanType::Unit, span);
    if declaration.carrier == Carrier::Option {
        unwrap_failure(builder, "unwrap_none", Vec::new(), Vec::new(), unit, span);
    } else {
        let error_type = declaration.variants[table_position(1 - present)].fields[0].clone();
        let error_place = carrier_payload_place(&source, 1 - present, error_type.clone(), span)?;
        let error = carrier_payload_value(builder, error_place, span)?;
        unwrap_failure(builder, "unwrap_err", vec![error_type], vec![error], unit, span);
    }
    builder.finish(TerminatorKind::Unreachable, span);
    builder.select(selected);
    builder.owned = incoming;
    let projected = carrier_payload_place(&source, present, payload_type.clone(), span)?;
    let payload = carrier_payload_value(builder, projected, span)?;
    let value = RvalueKind::Use(payload);
    track_rvalue_moves(builder, &value);
    let local = target.local;
    builder.emit(plan_assign(target, value, span));
    if payload_owns(&payload_type) {
        builder.owned.push(local);
    }
    Ok(())
}

/// Call the runtime failure for an absent carrier payload; its type argument is the `Err` payload's carrier.
fn unwrap_failure(
    builder: &mut Builder,
    name: &str,
    type_arguments: Vec<PlanType>,
    arguments: Vec<PlanOperand>,
    destination: Place,
    span: &SourceSpan,
) {
    let declaration = crate::frame_carrier_methods::unwrap_failure_declaration(name, type_arguments, span);
    // Keep the full instantiation next to the signature that declares it, as `list_call` does.
    let callee = if declaration.type_arguments.is_empty() {
        CalleeKind::External(declaration.path.clone())
    } else {
        CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone())
    };
    builder.externals.push(declaration);
    terminate_call(builder, callee, arguments, destination, span);
}

/// Select the active borrowed payload or the eager default, releasing the unused default on the payload edge.
fn lower_carrier_default(
    builder: &mut Builder,
    declaration: &EnumDeclaration,
    present: i64,
    (source, target): (Place, Place),
    fallback: PlanOperand,
    span: &SourceSpan,
) -> Result<(), String> {
    let payload_type = declaration.variants[table_position(present)].fields[0].clone();
    let selected = builder.new_block(span);
    let missing = builder.new_block(span);
    let join = builder.new_block(span);
    let owners = builder.owned.clone();
    let condition = variant_condition(builder, &source, present, span);
    builder.finish(TerminatorKind::SwitchBool(condition, missing, selected), span);
    builder.select(selected);
    let projected = carrier_payload_place(&source, present, payload_type.clone(), span)?;
    let payload = carrier_payload_value(builder, projected, span)?;
    let value = RvalueKind::Use(payload);
    track_rvalue_moves(builder, &value);
    builder.emit(plan_assign(target.clone(), value, span));
    if let OperandKind::Move(place) = &fallback.kind {
        drop_owned(builder, place.local, span);
    }
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(missing);
    builder.owned = owners;
    let value = RvalueKind::Use(fallback);
    track_rvalue_moves(builder, &value);
    let local = target.local;
    builder.emit(plan_assign(target, value, span));
    let retained = builder.owned.clone();
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(join);
    builder.owned = retained;
    if payload_owns(&payload_type) {
        builder.owned.push(local);
    }
    Ok(())
}
