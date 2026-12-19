//! Hashed collection layouts, primitive leaves and their runtime wrappers.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType, RvalueKind, SourceSpan,
    assign as plan_assign, list_leaf_type,
};
use incan_semantics_core::body_ir::{ArgumentElement, Operand as SourceOperand, OwnershipFact};
use incan_semantics_core::{IncanPrimitiveType, IncanType, NumericTypeId};

use crate::carrier_operands::element_plan_operand;
use crate::dictionary_key_text::dictionary_key_text;
use crate::frame::{Builder, drop_owned, forget_owned, place_type, read_place, temporary, terminate_call, value_type};
use crate::layout_types::{collection_leaf, shared_receiver_type};
use crate::lists::list_type_for_leaf;
use crate::models::runtime_storage_marker;
use crate::plan_indices::table_position;
use crate::types::primitive_type;

/// Select the canonical collection leaf for an admitted primitive carrier. Hash keys include exact-width integers
/// and frozen bytes, and exclude floating-point carriers that lack Eq and Hash. Generators keep their current subset.
pub fn primitive_leaf(ty: &IncanType, hashed: bool) -> Result<ListLeaf, String> {
    if let Some(PlanType::Decimal) = runtime_storage_marker(ty) {
        return Ok(ListLeaf::Decimal);
    }
    if native_byte_buffer(ty) {
        return Ok(ListLeaf::List(vec![ListLeaf::U8], 1));
    }
    match ty {
        IncanType::Decimal { .. } => return Ok(ListLeaf::Decimal),
        IncanType::Never => return Ok(ListLeaf::Never),
        IncanType::Primitive(primitive) => {
            let carrier = primitive_type(primitive)?;
            let admitted = if hashed {
                !matches!(carrier, PlanType::Float | PlanType::F32 | PlanType::F64)
            } else {
                !matches!(
                    primitive,
                    IncanPrimitiveType::FrozenBytes | IncanPrimitiveType::Numeric(_)
                )
            };
            if admitted {
                return collection_leaf(&carrier);
            }
        }
        _ => {}
    }
    Err(format!("unsupported Body IR collection leaf {ty}"))
}

/// The byte buffer's native storage after a governed argument preserves `Vec[u8]` rather than bytes.
fn native_byte_buffer(ty: &IncanType) -> bool {
    match ty {
        IncanType::Generic { base, args } if base == "List" && args.len() == 1 => {
            matches!(
                args[0],
                IncanType::Primitive(IncanPrimitiveType::Numeric(NumericTypeId::U8))
            )
        }
        _ => false,
    }
}

/// The exact admitted leaf layout without numeric type tags.
pub fn leaf_type(leaf: &ListLeaf) -> PlanType {
    list_leaf_type(leaf)
}

/// The owner representation behind any checked collection borrow.
pub fn collection_owned(ty: &PlanType) -> PlanType {
    match ty {
        PlanType::SetRef(leaf) | PlanType::SetMutRef(leaf) => PlanType::Set(leaf.clone()),
        PlanType::DictRef(key, value) | PlanType::DictMutRef(key, value) => PlanType::Dict(key.clone(), value.clone()),
        _ => ty.clone(),
    }
}

/// The hashed collection representations, independently of lists.
pub fn is_collection(ty: &PlanType) -> bool {
    matches!(collection_owned(ty), PlanType::Set(_) | PlanType::Dict(..))
}

/// Keep source parameter storage caller-owned with its checked exclusivity.
pub fn collection_reference(ty: &PlanType, mutable: bool) -> PlanType {
    match collection_owned(ty) {
        PlanType::Set(leaf) => {
            if mutable {
                PlanType::SetMutRef(leaf)
            } else {
                PlanType::SetRef(leaf)
            }
        }
        PlanType::Dict(key, value) => {
            if mutable {
                PlanType::DictMutRef(key, value)
            } else {
                PlanType::DictRef(key, value)
            }
        }
        _ => ty.clone(),
    }
}

/// Exactly the runtime's generic type arguments, including dictionary values.
pub fn collection_arguments(ty: &PlanType) -> Vec<PlanType> {
    match collection_owned(ty) {
        PlanType::Set(leaf) => vec![leaf_type(&leaf)],
        PlanType::Dict(key, value) => vec![leaf_type(&key), leaf_type(&value)],
        _ => Vec::new(),
    }
}

/// Name the typed runtime wrapper after collection layout admission. Dictionary indexing supplies a formatter, so
/// it uses a distinct symbol from the two-argument lookup in seed compiler plans.
pub fn collection_name(ty: &PlanType, operation: &str) -> Result<String, String> {
    match (collection_owned(ty), operation) {
        (PlanType::Set(_), _) => Ok(format!("{operation}_set")),
        (PlanType::Dict(..), "get" | "borrow_mut") => Ok(format!("{operation}_dict_with_key_text")),
        (PlanType::Dict(..), _) => Ok(format!("{operation}_dict")),
        _ => Err("unsupported Body IR noncollection runtime operation".into()),
    }
}

/// Owned lists, sets and dictionaries belong in the frame's drop ledger.
pub fn is_owned_collection(ty: &PlanType) -> bool {
    match ty {
        PlanType::List(..) => true,
        _ => is_collection(ty) && collection_owned(ty) == *ty,
    }
}

/// Retain hashed runtime signatures with exactly their checked generic instantiation.
#[allow(clippy::too_many_arguments)] // The Incan helper's eight parts of one runtime call.
pub fn collection_call(
    builder: &mut Builder,
    ty: &PlanType,
    operation: &str,
    parameters: Vec<PlanType>,
    result: PlanType,
    operands: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let declaration = collection_declaration(ty, operation, parameters, result, span)?;
    emit_collection_declaration(builder, declaration, operands, destination, span)
}

/// Admit operands and emit a selected hashed ABI without recomputing its generic signature.
pub(crate) fn emit_collection_declaration(
    builder: &mut Builder,
    declaration: ExternalFunction,
    operands: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let admitted = admit_runtime_operands(builder, &declaration, operands, span)?;
    emit_collection_result(builder, declaration, admitted, destination, span);
    Ok(())
}

/// Enforce the runtime's key and carrier rules before registering the external call.
fn admit_runtime_operands(
    builder: &mut Builder,
    declaration: &ExternalFunction,
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    let formatter = dictionary_key_text(builder, declaration, span)?;
    if declaration.parameters.len() != operands.len() + usize::from(formatter.is_some()) {
        return Err("unsupported Body IR collection runtime arity".into());
    }
    let mut admitted = Vec::with_capacity(operands.len());
    for (operand, parameter) in operands.into_iter().zip(&declaration.parameters) {
        match owned_runtime_operand(builder, operand, parameter, span)? {
            Some(operand) => admitted.push(operand),
            None => return Err("unsupported Body IR collection runtime argument coercion".into()),
        }
    }
    admitted.extend(formatter);
    Ok(admitted)
}

/// Register the already selected ABI and retain any owned runtime result.
fn emit_collection_result(
    builder: &mut Builder,
    declaration: ExternalFunction,
    admitted: Vec<Operand>,
    destination: Place,
    span: &SourceSpan,
) {
    let result = &declaration.return_type;
    let owned_result = *result == PlanType::String || is_owned_collection(result);
    let local = destination.local;
    let callee = register_collection_declaration(builder, declaration);
    terminate_call(builder, callee, admitted, destination, span);
    if owned_result {
        builder.owned.push(local);
    }
}

/// Supply the same missing-key formatter for ordinary indexing and indexing under a static guard.
pub(crate) fn dictionary_index_formatter_reference(
    collection: &PlanType,
    operation: &str,
) -> Result<Option<(PlanType, PlanType)>, String> {
    let (PlanType::Dict(key, _) | PlanType::DictRef(key, _) | PlanType::DictMutRef(key, _)) = collection else {
        return Ok(None);
    };
    if !matches!(operation, "get" | "borrow_mut") {
        return Ok(None);
    }
    let key = leaf_type(key);
    let reference = shared_receiver_type(key.clone())?;
    Ok(Some((key, reference)))
}

/// Declare one hashed runtime operation with exactly its checked generic instantiation, and name it as a callee.
pub fn declare_collection_runtime(
    builder: &mut Builder,
    ty: &PlanType,
    operation: &str,
    parameters: Vec<PlanType>,
    result: PlanType,
    span: &SourceSpan,
) -> Result<CalleeKind, String> {
    let declared = collection_declaration(ty, operation, parameters, result, span)?;
    Ok(register_collection_declaration(builder, declared))
}

/// Register one exact hashed runtime ABI and produce the matching instantiated callee.
pub(crate) fn register_collection_declaration(builder: &mut Builder, declared: ExternalFunction) -> CalleeKind {
    let callee = CalleeKind::Instantiated(declared.path.clone(), declared.type_arguments.clone());
    builder.externals.push(declared);
    callee
}

/// Declare one hashed collection operation from its checked carrier and exact runtime signature.
pub(crate) fn collection_declaration(
    ty: &PlanType,
    operation: &str,
    mut parameters: Vec<PlanType>,
    return_type: PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    if let Some((_, reference)) = dictionary_index_formatter_reference(ty, operation)? {
        parameters.push(crate::dictionary_key_text::formatter_pointer(reference));
    }
    Ok(ExternalFunction {
        path: format!("incan_native_runtime::{}", collection_name(ty, operation)?),
        type_arguments: collection_arguments(ty),
        parameters,
        return_type,
        span: span.clone(),
    })
}

/// Pass an evaluated operand at the runtime parameter's exact carrier. A checked key or value can need the same
/// conversion as an inserted element: a module text constant carries frozen text until a runtime slot takes ownership.
pub fn owned_runtime_operand(
    builder: &mut Builder,
    operand: Operand,
    parameter: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    if value_type(builder, &operand)? == *parameter {
        return Ok(Some(operand));
    }
    let operand = element_plan_operand(builder, operand, parameter, span)?;
    Ok((value_type(builder, &operand)? == *parameter).then_some(operand))
}

/// Borrow owners, a model's collection field among them, and reborrow parameters, never copying an exclusive reference.
pub fn borrow_collection(
    builder: &mut Builder,
    place: &Place,
    mutable: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let ty = place_type(&builder.locals, place);
    let mut source = place.clone();
    let owned = collection_owned(&ty);
    if owned != ty {
        if mutable && ty != collection_reference(&ty, true) {
            return Err("unsupported Body IR mutable access through shared collection parameter".into());
        }
        source = crate::frame::dereferenced_place(&source, owned, span)?;
    }
    let reference = temporary(builder, collection_reference(&ty, mutable), span);
    let operation = if mutable {
        RvalueKind::MutBorrow(source)
    } else {
        RvalueKind::Borrow(source)
    };
    builder.emit(plan_assign(reference.clone(), operation, span));
    Ok(read_place(reference, mutable, span))
}

/// Insert already evaluated operands through a short exclusive borrow of the selected collection storage.
pub fn insert_collection(
    builder: &mut Builder,
    receiver: &Place,
    values: Vec<Operand>,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = place_type(&builder.locals, receiver);
    let types = collection_arguments(&ty);
    let admitted = prepare_insert_values(builder, values, &types, span)?;
    emit_insert(
        builder,
        receiver,
        admitted,
        || collection_insert_declaration(&ty, span),
        span,
    )
}

/// Prepare the replacement from its declared ABI before acquiring the receiver's exclusive loan.
pub(crate) fn insert_declared_collection(
    builder: &mut Builder,
    receiver: &Place,
    values: Vec<Operand>,
    declaration: ExternalFunction,
    span: &SourceSpan,
) -> Result<(), String> {
    let (_, types) = declaration
        .parameters
        .split_first()
        .ok_or("checked collection insertion has no receiver ABI")?;
    let admitted = prepare_insert_values(builder, values, types, span)?;
    emit_insert(builder, receiver, admitted, || Ok(declaration), span)
}

/// Materialize inserted keys and values before the method can borrow its destination.
fn prepare_insert_values(
    builder: &mut Builder,
    values: Vec<Operand>,
    types: &[PlanType],
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    if values.len() != types.len() {
        return Err("unsupported Body IR collection insert arity".into());
    }
    let mut admitted = Vec::with_capacity(values.len());
    for (value, parameter) in values.into_iter().zip(types) {
        match owned_runtime_operand(builder, value, parameter, span)? {
            Some(operand) => admitted.push(operand),
            None => return Err("unsupported Body IR collection element coercion".into()),
        }
    }
    Ok(admitted)
}

/// Take the exclusive loan after input materialization and invoke the selected insertion.
fn emit_insert(
    builder: &mut Builder,
    receiver: &Place,
    admitted: Vec<Operand>,
    declaration: impl FnOnce() -> Result<ExternalFunction, String>,
    span: &SourceSpan,
) -> Result<(), String> {
    let reference = borrow_collection(builder, receiver, true, span)?;
    let mut operands = vec![reference];
    operands.extend(admitted);
    let unit = temporary(builder, PlanType::Unit, span);
    let declaration = declaration()?;
    let callee = register_collection_declaration(builder, declaration);
    terminate_call(builder, callee, operands, unit, span);
    Ok(())
}

/// Declare the insert ABI of the checked set or dictionary, including the exclusive receiver.
pub(crate) fn collection_insert_declaration(ty: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let mut parameters = vec![collection_reference(ty, true)];
    parameters.extend(collection_arguments(ty));
    collection_declaration(ty, "insert", parameters, PlanType::Unit, span)
}

/// Allocate a typed owner for a checked literal without overwriting a live destination.
pub fn begin_collection(builder: &mut Builder, destination: &Place, span: &SourceSpan) -> Result<Place, String> {
    let ty = builder.locals[table_position(destination.local)].ty.clone();
    if ty != collection_owned(&ty) {
        return Err("unsupported Body IR whole borrowed collection assignment".into());
    }
    let output = temporary(builder, ty.clone(), span);
    let declaration = empty_collection_declaration(&ty, span)?;
    let callee = register_collection_declaration(builder, declaration);
    terminate_call(builder, callee, Vec::new(), output.clone(), span);
    builder.owned.push(output.local);
    Ok(output)
}

/// Declare the empty owner of a set or dictionary literal from its checked carrier.
pub(crate) fn empty_collection_declaration(ty: &PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    collection_declaration(ty, "empty", Vec::new(), ty.clone(), span)
}

/// Replace a collection binding only after its complete value is initialized.
pub fn finish_collection(builder: &mut Builder, destination: &Place, output: Place, span: &SourceSpan) {
    drop_owned(builder, destination.local, span);
    forget_owned(builder, output.local);
    builder.emit(plan_assign(
        destination.clone(),
        RvalueKind::Use(read_place(output, true, span)),
        span,
    ));
    builder.owned.push(destination.local);
}

/// Transfer an already materialized owned collection, preserving the drop ledger.
pub fn transfer_collection(
    builder: &mut Builder,
    destination: &Place,
    argument: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = &builder.locals[table_position(destination.local)].ty;
    if *ty != collection_owned(ty) {
        return Err("unsupported Body IR whole borrowed collection assignment".into());
    }
    match &argument.kind {
        OperandKind::Move(place) => forget_owned(builder, place.local),
        _ => return Err("unsupported Body IR collection transfer without owned value".into()),
    }
    drop_owned(builder, destination.local, span);
    builder.emit(plan_assign(destination.clone(), RvalueKind::Use(argument), span));
    builder.owned.push(destination.local);
    Ok(())
}

/// Project one typed dictionary operation onto its native runtime signature.
pub fn dictionary_method_signature(
    ty: &PlanType,
    method: DictMethodId,
    arity: i64,
) -> Result<(String, Vec<PlanType>, PlanType), String> {
    let PlanType::Dict(key, value) = collection_owned(ty) else {
        return Err(format!(
            "unsupported Body IR dictionary Method {method:?} on non-dictionary"
        ));
    };
    if method == DictMethodId::Get {
        if arity != 3 {
            return Err(format!("unsupported Body IR dictionary method arity {method:?}"));
        }
        return Ok(("default".into(), collection_arguments(ty), leaf_type(&value)));
    }
    if arity != 1 {
        return Err(format!("unsupported Body IR dictionary method arity {method:?}"));
    }
    match method {
        DictMethodId::Keys => Ok(("keys".into(), Vec::new(), list_type_for_leaf(key)?)),
        DictMethodId::Values => Ok(("values".into(), Vec::new(), list_type_for_leaf(value)?)),
        _ => Err(format!("unsupported Body IR dictionary Method {method:?}")),
    }
}

/// Require the frontend's exclusive-access decision before mutating a method receiver.
pub fn require_mutable_receiver(arguments: &[ArgumentElement]) -> Result<(), String> {
    let Some(first) = arguments.first() else {
        return Err("unsupported Body IR collection method without receiver".into());
    };
    if let Some(SourceOperand::Place(read)) = first.as_one()
        && read.fact == OwnershipFact::MutBorrow
    {
        return Ok(());
    }
    Err("unsupported Body IR collection receiver without mutable borrow fact".into())
}

/// Splice one checked owner into a set constructor or dictionary literal, then consume that owner.
pub fn extend_collection(
    builder: &mut Builder,
    destination: &Place,
    source: &Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let OperandKind::Move(source_place) = &source.kind else {
        return Err("unsupported Body IR collection spread without owned source".into());
    };
    let ty = builder.locals[table_position(destination.local)].ty.clone();
    let source_type = builder.locals[table_position(source_place.local)].ty.clone();
    let (_, declaration) = collection_extension(&ty, &source_type, span)?;
    let source_reference_type = declaration.parameters[1].clone();
    let reference = temporary(builder, source_reference_type.clone(), span);
    builder.emit(plan_assign(
        reference.clone(),
        RvalueKind::Borrow(source_place.clone()),
        span,
    ));
    let receiver = borrow_collection(builder, destination, true, span)?;
    let output = temporary(builder, PlanType::Unit, span);
    emit_collection_declaration(
        builder,
        declaration,
        vec![receiver, read_place(reference, false, span)],
        output,
        span,
    )?;
    drop_owned(builder, source_place.local, span);
    Ok(())
}

/// Declare a checked set or dictionary splice through the same borrowed source ABI as emission.
pub(crate) fn collection_extension(
    target: &PlanType,
    source: &PlanType,
    span: &SourceSpan,
) -> Result<(&'static str, ExternalFunction), String> {
    let (operation, reference) = if *source == collection_owned(target) {
        ("extend", collection_reference(source, false))
    } else {
        let PlanType::Set(leaf) = target else {
            return Err("unsupported Body IR dictionary spread source".into());
        };
        let PlanType::List(source_leaf, depth) = crate::lists::list_type_for_leaf(leaf.clone())? else {
            return Err("unsupported Body IR set constructor source".into());
        };
        if *source != PlanType::List(source_leaf.clone(), depth) {
            return Err("unsupported Body IR set constructor source".into());
        }
        ("extend_list", PlanType::ListRef(source_leaf, depth))
    };
    let declaration = collection_declaration(
        target,
        operation,
        vec![collection_reference(target, true), reference],
        PlanType::Unit,
        span,
    )?;
    Ok((operation, declaration))
}
