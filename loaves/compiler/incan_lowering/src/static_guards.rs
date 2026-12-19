//! Reads that run under a guarded static's storage lock (RFC 052) and let only their own result leave it: one field
//! copied out of a model static, or one read-only collection operation on a static's dictionary or set; and one
//! collection mutation under a set or dictionary static’s exclusive guard.
//!
//! A read never loads a snapshot of the whole stored value. Its operands are evaluated before the accessor takes the
//! shared guard, as every guarded accessor's are, and its result is an owned local of the reading frame, so a later
//! write of the static cannot change a value already read.

use incan_lang::lang::derives::DeriveId;
use incan_lang::lang::surface::{dict_methods::DictMethodId, methods::CLEAR, set_methods::SetMethodId};
use incan_mir_plan_native::{
    Callee, CalleeKind, ExternalFunction, FieldProjection, Function, Local, Operand, Parameter, Place, PlanType,
    Projection, RvalueKind, SourceSpan, TerminatorKind, Unwind, assign as plan_assign, block as plan_block,
    place as plan_place,
};
use incan_semantics_core::body_ir::{ArgumentElement, GlobalPlace, Operand as SourceOperand, OwnershipFact, PlaceElem};

use internal_models_native::namespace_nominal_records::StaticCollectionOperation;

use crate::collections::{
    collection_arguments, collection_declaration, collection_insert_declaration, collection_name, collection_reference,
    is_owned_collection, owned_runtime_operand,
};
use crate::computed_statics::{
    guarded_static_call, has_native_static_cell, initialize_module_statics, is_computed_static, static_owner,
};
use crate::decls::{has_derive, static_slot};
use crate::frame::{Builder, read_place, temporary, terminate_call};
use crate::lists::list_element;
use crate::models::field_path;
use crate::plan_indices::plan_index;
use crate::static_storage::{snapshot_owns, static_carrier};

/// How a guarded accessor takes one field's value out of the borrowed static.
pub enum FieldCopy {
    /// A plain value, copied out of its place.
    Copy,
    /// An owned value: the field is borrowed as `reference` and `callee` clones it.
    Clone { reference: PlanType, callee: CalleeKind },
}

/// Select how a field of type `result` is copied under the guard, declaring the runtime clone it calls; None for a
/// carrier this route does not copy. Intrinsic carriers use the native Clone of their concrete payload layout.
pub fn field_copy(builder: &mut Builder, result: &PlanType, span: &SourceSpan) -> Result<Option<FieldCopy>, String> {
    let allowed = enum_field_clone_supported(builder.enums(), result);
    field_copy_declaration(result, allowed, span, &mut builder.externals)
}

/// Test the source enum's Clone capability before selecting its exact native operation.
pub(crate) fn enum_field_clone_supported(
    enums: &[incan_semantics_core::body_ir::EnumDeclaration],
    result: &PlanType,
) -> bool {
    let PlanType::Enum(index, _) = result else { return true };
    !usize::try_from(*index)
        .ok()
        .and_then(|slot| enums.get(slot))
        .is_some_and(|declaration| {
            declaration.native_item.is_empty() && !has_derive(&declaration.derives, DeriveId::Clone)
        })
}

/// Select the field copy and its external linkage from the admitted carrier.
pub(crate) fn field_copy_declaration(
    result: &PlanType,
    enum_clone_supported: bool,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<FieldCopy>, String> {
    if !snapshot_owns(result) {
        return Ok(Some(FieldCopy::Copy));
    }
    let (reference, callee) = match result {
        PlanType::String => {
            let path = "incan_native_runtime::clone_text";
            declare(externals, path, Vec::new(), vec![PlanType::StringRef], result, span);
            (PlanType::StringRef, CalleeKind::External(path.into()))
        }
        PlanType::Enum(index, name) => {
            if !enum_clone_supported {
                return Ok(None);
            }
            let reference = PlanType::EnumRef(*index, name.clone());
            let path = "core::clone::Clone::clone";
            declare(
                externals,
                path,
                vec![result.clone()],
                vec![reference.clone()],
                result,
                span,
            );
            (reference, CalleeKind::Instantiated(path.into(), vec![result.clone()]))
        }
        PlanType::Tuple(elements) => {
            let reference = PlanType::TupleRef(elements.clone());
            let path = "core::clone::Clone::clone";
            declare(
                externals,
                path,
                vec![result.clone()],
                vec![reference.clone()],
                result,
                span,
            );
            (reference, CalleeKind::Instantiated(path.into(), vec![result.clone()]))
        }
        PlanType::Model(index, name) => (
            PlanType::ModelRef(*index, name.clone()),
            CalleeKind::CloneModel(*index, name.clone()),
        ),
        PlanType::List(leaf, depth) => {
            let reference = PlanType::ListRef(leaf.clone(), *depth);
            let path = "incan_native_runtime::clone_list";
            let element = list_element(leaf, *depth);
            declare(
                externals,
                path,
                vec![element.clone()],
                vec![reference.clone()],
                result,
                span,
            );
            (reference, CalleeKind::Instantiated(path.into(), vec![element]))
        }
        PlanType::Dict(..) | PlanType::Set(..) => {
            let reference = collection_reference(result, false);
            let path = format!("incan_native_runtime::{}", collection_name(result, "clone")?);
            let arguments = collection_arguments(result);
            declare(
                externals,
                &path,
                arguments.clone(),
                vec![reference.clone()],
                result,
                span,
            );
            (reference, CalleeKind::Instantiated(path, arguments))
        }
        _ => return Ok(None),
    };
    Ok(Some(FieldCopy::Clone { reference, callee }))
}

/// Declare one external a guarded accessor calls.
fn declare(
    externals: &mut Vec<ExternalFunction>,
    path: &str,
    type_arguments: Vec<PlanType>,
    parameters: Vec<PlanType>,
    result: &PlanType,
    span: &SourceSpan,
) {
    externals.push(ExternalFunction {
        path: path.into(),
        type_arguments,
        parameters,
        return_type: result.clone(),
        span: span.clone(),
    });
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
    let PlanType::Model(index, name) = &ty else {
        return Ok(None);
    };
    let steps = &read.place.projection;
    if !steps.iter().all(|step| matches!(step, PlaceElem::Field { .. })) {
        return Ok(None);
    }
    let fields = field_path(builder.tables(), ty.clone(), steps, steps.len())?;
    let Some(last) = fields.last() else {
        return Ok(None);
    };
    if fields.iter().any(|field| field.variant >= 0) || !has_guarded_hash_storage(&last.ty) {
        return Ok(None);
    }
    Ok(Some(GuardedCollection {
        slot,
        root: PlanType::ModelRef(*index, name.clone()),
        collection: last.ty.clone(),
        fields,
    }))
}

/// One read-only runtime operation on a guarded collection: its name, the parameters after the collection reference,
/// its result, and the evaluated operands for those parameters.
pub struct GuardedOperation<'a> {
    pub operation: &'a str,
    pub parameters: Vec<PlanType>,
    pub result: PlanType,
    pub operands: Vec<Operand>,
}

/// Call one read-only operation on a guarded static collection, writing its result to `destination`. The operands
/// are already evaluated; the accessor borrows the collection under the shared guard and only the result leaves it.
/// Indexing initializes computed storage before evaluating its key. Method calls initialize it here.
pub fn guarded_collection_call(
    builder: &mut Builder,
    receiver: &GuardedCollection,
    request: GuardedOperation<'_>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let GuardedOperation {
        operation,
        parameters,
        result,
        operands,
    } = request;
    if parameters.len() != operands.len() {
        return Err("unsupported Body IR guarded collection arity".into());
    }
    let mut admitted = Vec::with_capacity(operands.len());
    for (operand, parameter) in operands.into_iter().zip(&parameters) {
        match owned_runtime_operand(builder, operand, parameter, span)? {
            Some(operand) => admitted.push(operand),
            None => return Err("unsupported Body IR collection runtime argument coercion".into()),
        }
    }
    let reference = collection_reference(&receiver.collection, false);
    let native = guarded_collection_declaration(&receiver.collection, operation, &parameters, &result, span)?;
    admitted.extend(crate::dictionary_key_text::dictionary_key_text(builder, &native, span)?);
    let name = GuardedReadSignature::name(&builder.name, &builder.static_helper_suffix(receiver.slot));
    let signature = GuardedReadSignature::new(
        name.clone(),
        receiver.root.clone(),
        &native.parameters[1..],
        result.clone(),
        span,
    );
    let callee = crate::collections::register_collection_declaration(builder, native);
    let accessor = collection_accessor(signature, receiver, reference, callee);
    builder.synthesized.push(accessor);
    let declaration = &builder.program.statics[receiver.slot];
    if operation != "get" && is_computed_static(declaration) {
        let owner_module = static_owner(declaration);
        initialize_module_statics(builder, &owner_module, span);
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

/// The helper signature fixed by a checked guarded read.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct GuardedReadSignature {
    pub(crate) name: String,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) result: PlanType,
    pub(crate) span: SourceSpan,
    pub(crate) native_effects: Vec<Callee>,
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
            native_effects: Vec::new(),
        }
    }

    /// Declare the entry reader shared by calls that supply a key for the same checked dictionary.
    pub(crate) fn dictionary_entry(
        owner: &str,
        binding: &str,
        root: &PlanType,
        key: &PlanType,
        formatter: &PlanType,
        result: PlanType,
        span: &SourceSpan,
    ) -> Self {
        Self {
            name: Self::dictionary_entry_name(owner, binding),
            parameters: vec![
                parameter("__incan_receiver", root, span),
                parameter("__incan_key", key, span),
                parameter("__incan_formatter", formatter, span),
            ],
            result,
            span: span.clone(),
            native_effects: Vec::new(),
        }
    }

    /// Identify the reader by its native owner and the dictionary supplying its receiver and key ABI.
    pub(crate) fn dictionary_entry_name(owner: &str, binding: &str) -> String {
        format!("{owner}__incan_static_entry{binding}")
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
            native_effects: Vec::new(),
        }
    }

    /// Lend the helper's signature independently of its selected field projections.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::independent(&self.native_effects),
            rust_items: &[],
            future_callee: None,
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
    /// Resolve the checked method against the exact closed storage carrier.
    pub(crate) fn for_operation(operation: StaticCollectionOperation, root: &PlanType) -> Option<Self> {
        match (operation, root) {
            (StaticCollectionOperation::DictionaryWrite(DictMethodId::Insert), PlanType::Dict(..))
            | (StaticCollectionOperation::SetWrite(SetMethodId::Add), PlanType::Set(..)) => Some(Self::Insert),
            (StaticCollectionOperation::DictionaryWrite(DictMethodId::Clear), PlanType::Dict(..))
            | (StaticCollectionOperation::SetWrite(SetMethodId::Clear), PlanType::Set(..)) => Some(Self::Clear),
            _ => None,
        }
    }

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
        let callee = CalleeKind::Instantiated(declaration.path.clone(), declaration.type_arguments.clone());
        let name = self.name(&builder.name, &builder.static_helper_suffix(slot));
        builder
            .synthesized
            .push(write_accessor(name.clone(), reference.clone(), callee, types, span));
        builder.externals.push(declaration);
        let storage = &builder.program.statics[slot];
        if is_computed_static(storage) {
            let owner_module = static_owner(storage);
            initialize_module_statics(builder, &owner_module, span);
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
