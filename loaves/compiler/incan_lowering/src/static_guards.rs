//! Reads that run under a guarded static's storage lock (RFC 052) and let only their own result leave it: one field
//! copied out of a model static, one element copied out of a static's list or dictionary, or one read-only collection
//! operation on a static's dictionary or set; and one collection mutation under a set or dictionary static’s exclusive
//! guard.
//!
//! A read never loads a snapshot of the whole stored value. Its operands are evaluated before the accessor takes the
//! shared guard, as every guarded accessor's are, and its result is an owned local of the reading frame, so a later
//! write of the static cannot change a value already read.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::methods::CLEAR;
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, FieldProjection, Function, Local, Operand, Parameter, Place, PlanType,
    Projection, RvalueKind, SourceSpan, TerminatorKind, Unwind, assign as plan_assign, block as plan_block,
    place as plan_place,
};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{
    ArgumentElement, GlobalPlace, Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem,
};

use crate::builtins::list_declaration;
use crate::call_arguments::call_argument_operand;
use crate::collections::{
    collection_arguments, collection_declaration, collection_insert_declaration, collection_reference,
    is_owned_collection, owned_runtime_operand,
};
use crate::computed_statics::{
    guarded_static_call, has_native_static_cell, initialize_module_statics, is_computed_static, static_owner,
};
use crate::decls::static_slot;
use crate::frame::{Builder, read_place, temporary, terminate_call};
use crate::hashed_lookups::{HashedLookup, KeyProbe};
use crate::list_values::list_index_operand;
use crate::lists::list_element;
use crate::models::field_path;
use crate::plan_indices::plan_index;
use crate::statements::is_nominal_type;
use crate::static_storage::{snapshot_owns, static_carrier};

/// How a guarded accessor takes one field's value out of the borrowed static.
#[derive(Clone)]
pub enum FieldCopy {
    /// A plain value, copied out of its place.
    Copy,
    /// An owned value: the field is borrowed as `reference` and `callee` clones it.
    Clone { reference: PlanType, callee: CalleeKind },
}

/// Name a field copier by its stable static and statement identities and its checked field path.
pub(crate) fn field_copy_name(owner: &str, suffix: &str, fields: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let mut name = format!("{owner}__incan_static_field{suffix}");
    for field in fields {
        name.push('_');
        name.push_str(&hex::encode(field.as_ref()));
    }
    name
}

/// Copy the selected field, or the whole receiver when the path is empty, while the guard is held.
pub fn field_copier(
    name: String,
    receiver: PlanType,
    result: PlanType,
    fields: Vec<FieldProjection>,
    copy: FieldCopy,
    span: &SourceSpan,
) -> Function {
    let field = Place {
        local: 1,
        projection: if fields.is_empty() {
            Projection::Deref(result.clone())
        } else {
            Projection::DerefFields(fields)
        },
        span: span.clone(),
    };
    let mut locals = vec![local(&result, span), local(&receiver, span)];
    let blocks = match copy {
        FieldCopy::Clone { reference, callee } => {
            locals.push(local(&reference, span));
            let borrowed = plan_assign(plan_place(2, span), RvalueKind::Borrow(field), span);
            let arguments = vec![read_place(plan_place(2, span), false, span)];
            vec![
                plan_block(vec![borrowed], call(callee, arguments, span), span),
                plan_block(Vec::new(), TerminatorKind::Return, span),
            ]
        }
        FieldCopy::Copy => {
            let copied = plan_assign(
                plan_place(0, span),
                RvalueKind::Use(read_place(field, false, span)),
                span,
            );
            vec![plan_block(vec![copied], TerminatorKind::Return, span)]
        }
    };
    Function::new(
        name,
        vec![parameter("__incan_receiver", &receiver, span)],
        result,
        locals,
        blocks,
        span.clone(),
    )
}

/// A read-only collection call's static receiver, with the cell's slot, the reference its accessor receives,
/// the field path from the cell to the collection, and the collection's type. A root collection has no fields.
pub struct GuardedCollection {
    slot: usize,
    root: PlanType,
    fields: Vec<FieldProjection>,
    pub collection: PlanType,
}

impl GuardedCollection {
    /// Borrow the hashed collection that occupies the entire static cell.
    pub(crate) fn at_root(slot: usize, collection: PlanType) -> Self {
        Self {
            slot,
            root: collection_reference(&collection, false),
            fields: Vec::new(),
            collection,
        }
    }
}

/// Identify an owned hash carrier whose static cell can lend it under its guard.
pub(crate) fn has_guarded_hash_storage(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Dict(..) | PlanType::Set(_))
}

/// Resolve the guarded receiver of a read-only hashed collection call: the static itself or one of its model fields.
pub fn guarded_collection(
    builder: &Builder,
    arguments: &[ArgumentElement],
) -> Result<Option<GuardedCollection>, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    if !matches!(
        read.fact,
        OwnershipFact::Borrow | OwnershipFact::Clone | OwnershipFact::Copy
    ) {
        return Ok(None);
    }
    let Some(global) = read.place.global() else {
        return Ok(None);
    };
    let slot = static_slot(&builder.program.statics, global)?;
    if !has_native_static_cell(&builder.program.statics[slot]) {
        return Ok(None);
    }
    let ty = static_carrier(builder, global)?;
    if read.place.projection.is_empty() {
        return Ok(has_guarded_hash_storage(&ty).then(|| GuardedCollection::at_root(slot, ty)));
    }
    guarded_field_collection(builder, slot, &ty, &read.place.projection, has_guarded_hash_storage)
}

/// Resolve the collection that field steps from a model static reach, when `admitted` takes its type.
fn guarded_field_collection(
    builder: &Builder,
    slot: usize,
    root: &PlanType,
    steps: &[PlaceElem],
    admitted: fn(&PlanType) -> bool,
) -> Result<Option<GuardedCollection>, String> {
    let PlanType::Model(index, name) = root else {
        return Ok(None);
    };
    if !steps.iter().all(|step| matches!(step, PlaceElem::Field { .. })) {
        return Ok(None);
    }
    let fields = field_path(builder.tables(), root.clone(), steps, steps.len())?;
    let Some(last) = fields.last() else {
        return Ok(None);
    };
    if fields.iter().any(|field| field.variant >= 0) || !admitted(&last.ty) {
        return Ok(None);
    }
    Ok(Some(GuardedCollection {
        slot,
        root: PlanType::ModelRef(*index, name.clone()),
        collection: last.ty.clone(),
        fields,
    }))
}

/// Copy the one element that an index or a key selects in a guarded list or dictionary, without copying the rest.
/// Return it with the number of projection steps that reach it.
///
/// The collection is the static itself or a field of a model static. The index or key is evaluated before the accessor
/// takes the shared guard, and only the element is copied under it.
pub(crate) fn guarded_element(
    builder: &mut Builder,
    value: &SourcePlace,
    slot: usize,
    root: &PlanType,
    span: &SourceSpan,
) -> Result<Option<(Place, usize)>, String> {
    let steps = &value.projection;
    let Some(position) = steps.iter().position(|step| !matches!(step, PlaceElem::Field { .. })) else {
        return Ok(None);
    };
    let PlaceElem::Index(index) = &steps[position] else {
        return Ok(None);
    };
    let receiver = if position > 0 {
        guarded_field_collection(builder, slot, root, &steps[..position], has_guarded_elements)?
    } else {
        has_guarded_elements(root).then(|| GuardedCollection {
            slot,
            root: guarded_reference(root),
            fields: Vec::new(),
            collection: root.clone(),
        })
    };
    let Some(receiver) = receiver else {
        return Ok(None);
    };
    let Some(declaration) = guarded_element_declaration(&receiver.collection, span)? else {
        return Ok(None);
    };
    if is_computed_static(&builder.program.statics[slot]) {
        let owner_module = static_owner(&builder.program.statics[slot]);
        initialize_module_statics(builder, &owner_module, span)?;
    }
    let mut arguments = Vec::with_capacity(2);
    if let Some(formatter) = crate::dictionary_key_text::dictionary_key_text(builder, &declaration, span)? {
        let key = declaration
            .parameters
            .get(1)
            .ok_or("guarded dictionary entry has no key ABI")?;
        let key = call_argument_operand(builder, index, key, span, false, IncanInputAccess::Inferred)?;
        arguments.extend([key, formatter]);
    } else {
        arguments.push(list_index_operand(builder, value, position, span)?);
    }
    let result = declaration.return_type.clone();
    // Each read has a reader of its own, so a failed lookup names the place in the source that asked for the element.
    let site = builder.static_helper_suffix(slot);
    let name = GuardedReadSignature::element_name(&builder.name, &site, &steps[..position]);
    if !builder.synthesized.iter().any(|helper| helper.name == name) {
        let inputs = declaration.parameters.get(1..).unwrap_or_default();
        let signature = GuardedReadSignature::new(name.clone(), receiver.root.clone(), inputs, result.clone(), span);
        let callee = builder.claim_declared(declaration, span)?.callee(builder);
        let reference = guarded_reference(&receiver.collection);
        let accessor = collection_accessor(signature, &receiver, reference, callee);
        builder.synthesized.push(accessor);
    }
    let output = temporary(builder, result.clone(), span);
    let callee = guarded_static_call(builder, slot, name, false)?;
    terminate_call(builder, callee, arguments, output.clone(), span);
    // The copied element is a new owner, as the element that a snapshot's read copies is.
    if result == PlanType::String || is_owned_collection(&result) || is_nominal_type(&result) {
        builder.owned.push(output.local);
    }
    Ok(Some((output, position + 1)))
}

/// Whether one element of this storage can be copied out of a static under its guard.
fn has_guarded_elements(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Dict(..) | PlanType::List(..))
}

/// The shared reference to a collection that its element read takes.
fn guarded_reference(collection: &PlanType) -> PlanType {
    match collection {
        PlanType::List(leaf, depth) => PlanType::ListRef(leaf.clone(), *depth),
        _ => collection_reference(collection, false),
    }
}

/// Declare the native read that copies one element of a borrowed collection: the element at a signed index of a list,
/// or the value of a key that the runtime can observe.
fn guarded_element_declaration(collection: &PlanType, span: &SourceSpan) -> Result<Option<ExternalFunction>, String> {
    if let PlanType::List(leaf, depth) = collection {
        let element = list_element(leaf, *depth);
        let inputs = vec![guarded_reference(collection), PlanType::Int];
        return Ok(Some(list_declaration(
            "get_list",
            element.clone(),
            inputs,
            element,
            span,
        )));
    }
    let types = collection_arguments(collection);
    let [key, _] = types.as_slice() else {
        return Ok(None);
    };
    HashedLookup::EntryCopy
        .declare(collection, &KeyProbe::stored(key)?, None, span)
        .map(Some)
}

/// Call one read-only operation on a guarded static collection, writing its result to `destination`. The operands
/// are already evaluated for the declaration's parameters after the collection; the accessor borrows the collection
/// under the shared guard and only the result leaves it.
pub fn guarded_collection_call(
    builder: &mut Builder,
    receiver: &GuardedCollection,
    native: ExternalFunction,
    operands: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let Some((_, parameters)) = native.parameters.split_first() else {
        return Err("guarded collection operation has no receiver ABI".into());
    };
    if parameters.len() != operands.len() {
        return Err("unsupported Body IR guarded collection arity".into());
    }
    let result = native.return_type.clone();
    let mut admitted = Vec::with_capacity(operands.len());
    for (operand, parameter) in operands.into_iter().zip(parameters) {
        match owned_runtime_operand(builder, operand, parameter, span)? {
            Some(operand) => admitted.push(operand),
            None => return Err("unsupported Body IR collection runtime argument coercion".into()),
        }
    }
    let reference = collection_reference(&receiver.collection, false);
    let name = GuardedReadSignature::name(&builder.name, &builder.static_helper_suffix(receiver.slot));
    let signature = GuardedReadSignature::new(name.clone(), receiver.root.clone(), parameters, result.clone(), span);
    let callee = builder.claim_declared(native, span)?.callee(builder);
    let accessor = collection_accessor(signature, receiver, reference, callee);
    builder.synthesized.push(accessor);
    let declaration = &builder.program.statics[receiver.slot];
    if is_computed_static(declaration) {
        let owner_module = static_owner(declaration);
        initialize_module_statics(builder, &owner_module, span)?;
    }
    let local = destination.local;
    let callee = guarded_static_call(builder, receiver.slot, name, false)?;
    terminate_call(builder, callee, admitted, destination, span);
    if result == PlanType::String || is_owned_collection(&result) {
        builder.owned.push(local);
    }
    Ok(())
}

/// Declare the native collection operation forwarded by both the guard header and emitted helper.
pub(crate) fn guarded_collection_declaration(
    collection: &PlanType,
    operation: &str,
    inputs: &[PlanType],
    result: &PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let parameters = std::iter::once(collection_reference(collection, false))
        .chain(inputs.iter().cloned())
        .collect();
    crate::collections::collection_declaration(collection, operation, parameters, result.clone(), span)
}

/// The copy a field copier's declaration selected, with the native declaration the copy calls, if any.
#[derive(Clone)]
pub(crate) struct DeclaredFieldCopy {
    pub(crate) copy: FieldCopy,
    pub(crate) declaration: Option<ExternalFunction>,
}

impl DeclaredFieldCopy {
    /// Name the callee of the native copy this declaration selected. A plain copy or a model's own clone calls no
    /// native declaration.
    pub(crate) fn claim(self, builder: &mut Builder, span: &SourceSpan) -> Result<FieldCopy, String> {
        match (self.copy, self.declaration) {
            (FieldCopy::Clone { reference, .. }, Some(declaration)) => Ok(FieldCopy::Clone {
                reference,
                callee: builder.claim_declared(declaration, span)?.callee(builder),
            }),
            (copy, None) => Ok(copy),
            (FieldCopy::Copy, Some(_)) => Err("checked static field copy declares a call it does not make".into()),
        }
    }
}

/// The helper signature fixed by a checked guarded read.
pub(crate) struct GuardedReadSignature {
    pub(crate) name: String,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) result: PlanType,
    pub(crate) span: SourceSpan,
}

impl GuardedReadSignature {
    /// Match the exact name the caller's guarded read will publish.
    pub(crate) fn name(owner: &str, suffix: &str) -> String {
        format!("{owner}__incan_static_call{suffix}")
    }

    /// Declare the checked root loan followed by the forwarded operation inputs.
    pub(crate) fn new(name: String, root: PlanType, inputs: &[PlanType], result: PlanType, span: &SourceSpan) -> Self {
        let parameters = std::iter::once(parameter("__incan_receiver", &root, span))
            .chain(
                inputs
                    .iter()
                    .enumerate()
                    .map(|(index, input)| parameter(&format!("__incan_argument_{index}"), input, span)),
            )
            .collect();
        Self {
            name,
            parameters,
            result,
            span: span.clone(),
        }
    }

    /// Identify the reader of one element by its native owner, the read's site and the fields that reach the
    /// collection.
    fn element_name(owner: &str, site: &str, fields: &[PlaceElem]) -> String {
        let mut name = format!("{owner}__incan_static_entry{site}");
        for step in fields {
            if let PlaceElem::Field { name: field, .. } = step {
                name.push('_');
                name.push_str(&hex::encode(field));
            }
        }
        name
    }

    /// Name the guarded observer and declare its root loan followed by its already evaluated inputs.
    pub(crate) fn observation(
        owner: &str,
        suffix: &str,
        root: PlanType,
        inputs: impl IntoIterator<Item = PlanType>,
        result: PlanType,
        span: &SourceSpan,
    ) -> Self {
        let parameters = std::iter::once(root)
            .chain(inputs)
            .enumerate()
            .map(|(index, ty)| Parameter {
                name: format!("__incan_input_{index}"),
                ty,
                span: span.clone(),
            })
            .collect();
        Self {
            name: format!("{owner}__incan_static_observation{suffix}"),
            parameters,
            result,
            span: span.clone(),
        }
    }
}

/// Emit the accessor for the exact prepared root and forward the operation's inputs after borrowing the selected field.
fn collection_accessor(
    signature: GuardedReadSignature,
    receiver: &GuardedCollection,
    reference: PlanType,
    callee: CalleeKind,
) -> Function {
    let GuardedReadSignature {
        name,
        parameters,
        result,
        span,
        ..
    } = signature;
    let span = &span;
    let mut locals = std::iter::once(local(&result, span))
        .chain(parameters.iter().map(|parameter| local(&parameter.ty, span)))
        .collect::<Vec<_>>();
    let mut statements = Vec::new();
    let collection = if receiver.fields.is_empty() {
        plan_place(1, span)
    } else {
        let borrowed = plan_place(plan_index(locals.len()), span);
        locals.push(local(&reference, span));
        let field = Place {
            local: 1,
            projection: Projection::DerefFields(receiver.fields.clone()),
            span: span.clone(),
        };
        statements.push(plan_assign(borrowed.clone(), RvalueKind::Borrow(field), span));
        borrowed
    };
    let mut arguments = vec![read_place(collection, false, span)];
    for (index, input) in parameters.iter().skip(1).enumerate() {
        arguments.push(read_place(
            plan_place(plan_index(index) + 2, span),
            snapshot_owns(&input.ty),
            span,
        ));
    }
    Function::new(
        name,
        parameters,
        result,
        locals,
        vec![
            plan_block(statements, call(callee, arguments, span), span),
            plan_block(Vec::new(), TerminatorKind::Return, span),
        ],
        span.clone(),
    )
}

/// The slot and dictionary type of a dictionary static whose native cell takes a keyed write under its exclusive
/// guard; None for any other static, which keeps its snapshot write.
pub fn guarded_dictionary_static(builder: &Builder, global: &GlobalPlace) -> Result<Option<(usize, PlanType)>, String> {
    Ok(guarded_hashed_static(builder, global)?.filter(|(_, ty)| matches!(ty, PlanType::Dict(..))))
}

/// Resolve a guarded set or dictionary root by its checked declaration identity.
fn guarded_hashed_static(builder: &Builder, global: &GlobalPlace) -> Result<Option<(usize, PlanType)>, String> {
    let slot = static_slot(&builder.program.statics, global)?;
    if !has_native_static_cell(&builder.program.statics[slot]) {
        return Ok(None);
    }
    let ty = static_carrier(builder, global)?;
    Ok(matches!(ty, PlanType::Dict(..) | PlanType::Set(_)).then_some((slot, ty)))
}

/// Resolve a native hashed collection cell when a checked exclusive receiver names the whole static.
pub fn guarded_hashed_receiver(
    builder: &Builder,
    arguments: &[ArgumentElement],
) -> Result<Option<(usize, PlanType)>, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    let Some(global) = read.place.global() else {
        return Ok(None);
    };
    if !read.place.projection.is_empty() || read.fact != OwnershipFact::MutBorrow {
        return Ok(None);
    }
    guarded_hashed_static(builder, global)
}

/// Native mutations shared by the checked declaration table and guarded hash emission.
#[derive(Clone, Copy)]
pub(crate) enum GuardedHashMutation {
    /// Insert the selected element or key/value pair.
    Insert,
    /// Remove every entry.
    Clear,
}

impl GuardedHashMutation {
    /// Declare the native ABI used inside the selected static's exclusive guard.
    pub(crate) fn declare(self, ty: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
        match self {
            Self::Insert => collection_insert_declaration(ty, span),
            Self::Clear => {
                collection_declaration(ty, CLEAR, vec![collection_reference(ty, true)], PlanType::Unit, span)
            }
        }
    }

    /// Identify the helper by its selected mutation, enclosing occurrence and guarded cell.
    pub(crate) fn name(self, owner: &str, suffix: &str) -> String {
        let operation = match self {
            Self::Insert => incan_lang::lang::surface::dict_methods::as_str(DictMethodId::Insert),
            Self::Clear => CLEAR,
        };
        format!("{owner}__incan_static_{operation}{suffix}")
    }

    /// Coerce the evaluated operands before acquiring the guard, then forward the declared operation.
    pub(crate) fn emit(
        self,
        builder: &mut Builder,
        slot: usize,
        ty: &PlanType,
        operands: Vec<Operand>,
        span: &SourceSpan,
    ) -> Result<(), String> {
        let declaration = self.declare(ty, span)?;
        let (reference, types) = declaration
            .parameters
            .split_first()
            .ok_or("guarded mutation has no receiver")?;
        if types.len() != operands.len() {
            return Err("unsupported Body IR guarded collection mutation arity".into());
        }
        let mut admitted = Vec::with_capacity(operands.len());
        for (operand, parameter) in operands.into_iter().zip(types) {
            match owned_runtime_operand(builder, operand, parameter, span)? {
                Some(operand) => admitted.push(operand),
                None => return Err("unsupported Body IR collection element coercion".into()),
            }
        }
        let reference = reference.clone();
        let types = types.to_vec();
        let callee = builder.claim_declared(declaration, span)?.callee(builder);
        let name = self.name(&builder.name, &builder.static_helper_suffix(slot));
        builder
            .synthesized
            .push(write_accessor(name.clone(), reference, callee, &types, span));
        let storage = &builder.program.statics[slot];
        if is_computed_static(storage) {
            let owner_module = static_owner(storage);
            initialize_module_statics(builder, &owner_module, span)?;
        }
        let output = temporary(builder, PlanType::Unit, span);
        let callee = guarded_static_call(builder, slot, name, true)?;
        terminate_call(builder, callee, admitted, output, span);
        Ok(())
    }
}

/// Forward a guarded write to the runtime with the collection borrowed exclusively.
fn write_accessor(
    name: String,
    reference: PlanType,
    callee: CalleeKind,
    types: &[PlanType],
    span: &SourceSpan,
) -> Function {
    let mut parameters = vec![parameter("__incan_receiver", &reference, span)];
    let mut locals = vec![local(&PlanType::Unit, span), local(&reference, span)];
    let mut arguments = vec![read_place(plan_place(1, span), true, span)];
    for (index, input) in types.iter().enumerate() {
        parameters.push(parameter(&format!("__incan_argument_{index}"), input, span));
        locals.push(local(input, span));
        arguments.push(read_place(
            plan_place(plan_index(index) + 2, span),
            snapshot_owns(input),
            span,
        ));
    }
    Function::new(
        name,
        parameters,
        PlanType::Unit,
        locals,
        vec![
            plan_block(Vec::new(), call(callee, arguments, span), span),
            plan_block(Vec::new(), TerminatorKind::Return, span),
        ],
        span.clone(),
    )
}

/// An accessor's single call, writing its result to the return slot and continuing at the return block.
fn call(callee: CalleeKind, arguments: Vec<Operand>, span: &SourceSpan) -> TerminatorKind {
    TerminatorKind::Call(
        Callee {
            kind: callee,
            span: span.clone(),
        },
        arguments,
        plan_place(0, span),
        1,
        Unwind::Continue,
    )
}

/// A plan local of type `ty` placed at the accessor's span.
fn local(ty: &PlanType, span: &SourceSpan) -> Local {
    Local {
        ty: ty.clone(),
        span: span.clone(),
    }
}

/// A named accessor parameter of type `ty` placed at the accessor's span.
fn parameter(name: &str, ty: &PlanType, span: &SourceSpan) -> Parameter {
    Parameter {
        name: name.into(),
        ty: ty.clone(),
        span: span.clone(),
    }
}
