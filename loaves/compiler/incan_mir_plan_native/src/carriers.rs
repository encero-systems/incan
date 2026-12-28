//! Carrier positions during lowering, and their fold into the plan's one enum table.
//!
//! While a unit lowers, a standard carrier lowering admits is named by its own position among the carriers, offset by
//! [`CARRIER_BASE`](crate::nominal::CARRIER_BASE), and a source enum by its position among the source enums. Each table
//! only appends, so a module whose enums arrive in a later lowering attempt moves no carrier a frame already names. The
//! plan keeps one enum table, the source enums then the carriers; publication folds every carrier position into it
//! once, after the last append.

use crate::body::{
    Callee, CalleeKind, Constant, FrozenValue, Operand, OperandKind, Place, Projection, RvalueKind, StatementKind,
    TerminatorKind,
};
use crate::body_uses::NativeBodyUseIndex;
use crate::nominal::{NominalKind, NominalRemap, folding_remap, remap_element, remap_leaf, remap_type, remap_types};
use crate::plan::{
    EnumDeclaration, ExternalFunction, Function, FunctionSlot, GenericEnumDeclaration, GenericLayoutType,
    GenericModelDeclaration, ModelDeclaration, Plan, ZipCarrier,
};
use crate::types::PlanType;

/// Name every carrier by its place in the plan's enum table, after the `sources` source enums.
///
/// Every other position, and every source enum position, is kept. The plan is folded in place, one declaration at a
/// time, so lowering's peak never holds a second complete plan.
pub fn fold_carrier_positions(mut plan: Plan, sources: i64) -> Result<Plan, String> {
    let mut remap = folding_remap(sources);
    for cell in &mut plan.statics {
        cell.ty = remap_type(&cell.ty, &mut remap)?;
    }
    for carrier in &mut plan.zip_carriers {
        *carrier = ZipCarrier {
            left: remap_element(&carrier.left, &mut remap)?,
            right: remap_element(&carrier.right, &mut remap)?,
            target: remap_type(&carrier.target, &mut remap)?,
        };
    }
    fold_positioned_slots(&mut plan.functions, &mut remap)?;
    fold_declaration_tables(&mut plan.models, &mut plan.enums, &mut plan.externals, &mut remap)?;
    for declaration in &mut plan.generic_models {
        fold_generic_model(declaration, &mut remap)?;
    }
    for declaration in &mut plan.generic_enums {
        fold_generic_enum(declaration, &mut remap)?;
    }
    Ok(plan)
}

/// Fold a unit's carrier positions in place once its last carrier is appended after its `sources` source enums.
pub fn fold_inventories(
    functions: &mut [Function],
    models: &mut [ModelDeclaration],
    enums: &mut [EnumDeclaration],
    externals: &mut [ExternalFunction],
    sources: i64,
) -> Result<(), String> {
    let mut remap = folding_remap(sources);
    for function in functions {
        fold_function(function, &mut remap, None)?;
    }
    fold_declaration_tables(models, enums, externals, &mut remap)
}

/// Fold the ordinary inventory, retaining slots whose checked products carry no nominal positions.
pub fn fold_function_slots(
    functions: &mut [FunctionSlot],
    models: &mut [ModelDeclaration],
    enums: &mut [EnumDeclaration],
    externals: &mut [ExternalFunction],
    sources: i64,
) -> Result<(), String> {
    let mut remap = folding_remap(sources);
    fold_positioned_slots(functions, &mut remap)?;
    fold_declaration_tables(models, enums, externals, &mut remap)
}

/// Place one requested native frame against the unit's already settled source enum prefix.
pub fn fold_native_frame(function: &mut Function, source_enums: i64) -> Result<(), String> {
    fold_function(function, &mut folding_remap(source_enums), None)
}

/// Place one checked executable and its external ABI equations. Index the selected effects during the same
/// carrier fold so the native consumer can verify them without traversing the executable again.
pub fn fold_native_product(
    mut function: Function,
    externals: &mut [ExternalFunction],
    source_enums: i64,
) -> Result<FunctionSlot, String> {
    let mut remap = folding_remap(source_enums);
    let mut uses = NativeBodyUseIndex::default();
    fold_function(&mut function, &mut remap, Some(&mut uses))?;
    for external in externals {
        fold_external(external, &mut remap)?;
    }
    let slot = FunctionSlot::from(function);
    slot.attach_native_uses(uses);
    Ok(slot)
}

/// Place a declared ABI type independently of a native executable.
pub fn fold_native_type(ty: &PlanType, source_enums: i64) -> Result<PlanType, String> {
    remap_type(ty, &mut folding_remap(source_enums))
}

/// Place a declared callee against the same source enum prefix as its callable and executable.
pub fn fold_native_callee(callee: &mut Callee, source_enums: i64) -> Result<(), String> {
    fold_callee(callee, &mut folding_remap(source_enums))
}

/// Index the declaration uses during ordinary native placement, leaving a retained immutable placement untouched.
fn fold_positioned_slots(functions: &mut [FunctionSlot], remap: &mut NominalRemap) -> Result<(), String> {
    for slot in functions.iter_mut().filter(|slot| !slot.keeps_placement()) {
        let mut uses = NativeBodyUseIndex::default();
        fold_function(slot.make_mut(), remap, Some(&mut uses))?;
        slot.attach_native_uses(uses);
    }
    Ok(())
}

/// Fold the ordered layout and external declarations after the unit's source enum prefix settles.
fn fold_declaration_tables(
    models: &mut [ModelDeclaration],
    enums: &mut [EnumDeclaration],
    externals: &mut [ExternalFunction],
    remap: &mut NominalRemap,
) -> Result<(), String> {
    for model in models.iter_mut() {
        fold_model(model, remap)?;
    }
    for declaration in enums.iter_mut() {
        fold_enum(declaration, remap)?;
    }
    for external in externals.iter_mut() {
        fold_external(external, remap)?;
    }
    Ok(())
}

/// Fold each value of an ordered table, keeping the first refusal.
fn collect<T, R>(values: &[T], mut fold: impl FnMut(&T) -> Result<R, String>) -> Result<Vec<R>, String> {
    values.iter().map(&mut fold).collect()
}

/// Fold the carrier positions in an enum's payloads and closed SDK arguments.
fn fold_enum(declaration: &mut EnumDeclaration, remap: &mut NominalRemap) -> Result<(), String> {
    for variant in &mut declaration.variants {
        variant.fields = remap_types(&variant.fields, remap)?;
    }
    declaration.library_type_arguments = remap_types(&declaration.library_type_arguments, remap)?;
    Ok(())
}

/// Fold the carrier positions in a model's fields, closed SDK arguments and checked bridge carriers.
fn fold_model(declaration: &mut ModelDeclaration, remap: &mut NominalRemap) -> Result<(), String> {
    for field in &mut declaration.fields {
        field.ty = remap_type(&field.ty, remap)?;
    }
    declaration.library_type_arguments = remap_types(&declaration.library_type_arguments, remap)?;
    declaration.callable_signature = remap_types(&declaration.callable_signature, remap)?;
    if let Some(methods) = &mut declaration.iterator {
        methods.item = remap_type(&methods.item, remap)?;
    }
    if let Some(methods) = &mut declaration.fallible_iterator {
        methods.item = remap_type(&methods.item, remap)?;
        methods.error = remap_type(&methods.error, remap)?;
    }
    Ok(())
}

/// Fold the carrier positions in a dependency signature.
fn fold_external(external: &mut ExternalFunction, remap: &mut NominalRemap) -> Result<(), String> {
    external.type_arguments = remap_types(&external.type_arguments, remap)?;
    external.parameters = remap_types(&external.parameters, remap)?;
    external.return_type = remap_type(&external.return_type, remap)?;
    Ok(())
}

/// Fold the concrete carrier positions in a published model template.
fn fold_generic_model(declaration: &mut GenericModelDeclaration, remap: &mut NominalRemap) -> Result<(), String> {
    for field in &mut declaration.fields {
        field.ty = fold_layout(&field.ty, remap)?;
    }
    Ok(())
}

/// Fold the concrete carrier positions in a published enum template.
fn fold_generic_enum(declaration: &mut GenericEnumDeclaration, remap: &mut NominalRemap) -> Result<(), String> {
    for variant in &mut declaration.variants {
        variant.fields = collect(&variant.fields, |ty| fold_layout(ty, remap))?;
    }
    Ok(())
}

/// Fold the concrete types inside a template layout type.
fn fold_layout(ty: &GenericLayoutType, remap: &mut NominalRemap) -> Result<GenericLayoutType, String> {
    Ok(match ty {
        GenericLayoutType::Concrete(concrete) => GenericLayoutType::Concrete(remap_type(concrete, remap)?),
        GenericLayoutType::Applied(name, arguments) => GenericLayoutType::Applied(
            name.clone(),
            collect(arguments, |argument| fold_layout(argument, remap))?,
        ),
        GenericLayoutType::Tuple(elements) => {
            GenericLayoutType::Tuple(collect(elements, |element| fold_layout(element, remap))?)
        }
        GenericLayoutType::FunctionPointer(types) => {
            GenericLayoutType::FunctionPointer(collect(types, |element| fold_layout(element, remap))?)
        }
        GenericLayoutType::SharedReference(referent) => {
            GenericLayoutType::SharedReference(Box::new(fold_layout(referent, remap)?))
        }
        GenericLayoutType::CallableView(signature, exclusive) => {
            GenericLayoutType::CallableView(collect(signature, |element| fold_layout(element, remap))?, *exclusive)
        }
        GenericLayoutType::Parameter(_) => ty.clone(),
    })
}

/// Fold every carrier position in a function's signature, locals, blocks, loans and future callee.
fn fold_function(
    function: &mut Function,
    remap: &mut NominalRemap,
    mut uses: Option<&mut NativeBodyUseIndex>,
) -> Result<(), String> {
    for parameter in &mut function.parameters {
        parameter.ty = remap_type(&parameter.ty, remap)?;
    }
    function.return_type = remap_type(&function.return_type, remap)?;
    for local in &mut function.locals {
        local.ty = remap_type(&local.ty, remap)?;
    }
    let has_parameters = !function.parameters.is_empty();
    let open = !function.open_parameters.is_empty();
    for (position, block) in function.blocks.iter_mut().enumerate() {
        let mut uses = uses.as_deref_mut();
        for (index, statement) in block.statements.iter_mut().enumerate() {
            if let StatementKind::Assign(target, value) = &mut statement.kind {
                fold_place(target, remap)?;
                fold_rvalue(&mut value.kind, remap)?;
            }
            if let Some(uses) = uses.as_deref_mut() {
                uses.note_statement(position, index, &statement.kind);
            }
        }
        fold_terminator(&mut block.terminator.kind, remap)?;
        if let Some(uses) = uses {
            uses.note_exit(position, &block.terminator.kind, has_parameters, open);
        }
    }
    for loan in &mut function.generic_loans {
        loan.ty = remap_type(&loan.ty, remap)?;
    }
    if let Some(callee) = &mut function.future_callee {
        fold_callee(callee, remap)?;
    }
    Ok(())
}

/// Fold the places, operands and callee a terminator holds while preserving control-flow edges.
fn fold_terminator(kind: &mut TerminatorKind, remap: &mut NominalRemap) -> Result<(), String> {
    match kind {
        TerminatorKind::SwitchBool(condition, ..) => fold_operand(condition, remap)?,
        TerminatorKind::Call(callee, arguments, destination, ..) => {
            fold_callee(callee, remap)?;
            fold_operands(arguments, remap)?;
            fold_place(destination, remap)?;
        }
        TerminatorKind::Drop(dropped, ..) => fold_place(dropped, remap)?,
        TerminatorKind::AssertOverflow(flag, _, left, right, ..) => {
            fold_operand(flag, remap)?;
            fold_operand(left, remap)?;
            fold_operand(right, remap)?;
        }
        TerminatorKind::Await(future, output, ..) => {
            fold_place(future, remap)?;
            fold_place(output, remap)?;
        }
        _ => {}
    }
    Ok(())
}

/// Fold a callee's enum owner, type arguments, generator leaves, operand and foreign signature.
fn fold_callee(callee: &mut Callee, remap: &mut NominalRemap) -> Result<(), String> {
    match &mut callee.kind {
        CalleeKind::CloneEnum(owner, _) => fold_enum_owner(owner, remap)?,
        CalleeKind::Instantiated(_, types)
        | CalleeKind::FutureMethod(_, types)
        | CalleeKind::SharedCallableBody(types)
        | CalleeKind::CallClosure(types)
        | CalleeKind::CallClosureOnce(types)
        | CalleeKind::CallNativeClosureOnce(types, ..)
        | CalleeKind::CallBorrowingClosureOnce(types)
        | CalleeKind::CallBorrowingClosure(types)
        | CalleeKind::CallExclusiveClosure(types)
        | CalleeKind::CallLendingClosure(types)
        | CalleeKind::CloneClosure(types)
        | CalleeKind::InstallPanicHook(types) => *types = remap_types(types, remap)?,
        CalleeKind::SpawnGenerator(_, leaf, _)
        | CalleeKind::YieldGenerator(leaf, _)
        | CalleeKind::CollectGenerator(leaf, _) => *leaf = remap_leaf(leaf, remap)?,
        CalleeKind::Value(operand) => fold_operand(operand, remap)?,
        CalleeKind::FormatValue(ty, _) => *ty = remap_type(ty, remap)?,
        CalleeKind::Foreign(foreign) => {
            foreign.parameters = remap_types(&foreign.parameters, remap)?;
            foreign.return_type = remap_type(&foreign.return_type, remap)?;
        }
        _ => {}
    }
    Ok(())
}

/// Fold the owned carrier positions in an rvalue without copying operands, spans or scalar payloads.
fn fold_rvalue(kind: &mut RvalueKind, remap: &mut NominalRemap) -> Result<(), String> {
    match kind {
        RvalueKind::Use(operand)
        | RvalueKind::FrozenText(operand)
        | RvalueKind::Unary(_, operand)
        | RvalueKind::IntToFloat(operand)
        | RvalueKind::FloatToInt(operand)
        | RvalueKind::BoolToInt(operand)
        | RvalueKind::TagToInt(operand)
        | RvalueKind::UnsizeSlice(operand)
        | RvalueKind::ReifyFunction(operand)
        | RvalueKind::FunctionAddress(operand)
        | RvalueKind::PointerAddress(operand) => fold_operand(operand, remap)?,
        RvalueKind::NativeAlias(operand, source, target)
        | RvalueKind::NumericCast(operand, source, target)
        | RvalueKind::UnsizeTraitObject(operand, source, target) => {
            fold_operand(operand, remap)?;
            *source = remap_type(source, remap)?;
            *target = remap_type(target, remap)?;
        }
        RvalueKind::FrozenCollection(ty, values) => {
            *ty = remap_type(ty, remap)?;
            for value in values {
                fold_frozen(value, remap)?;
            }
        }
        RvalueKind::Binary(_, left, right) | RvalueKind::PointerOffset(left, right) => {
            fold_operand(left, remap)?;
            fold_operand(right, remap)?;
        }
        RvalueKind::Array(operands)
        | RvalueKind::Model(_, operands)
        | RvalueKind::OpenModel(_, operands)
        | RvalueKind::Tuple(operands)
        | RvalueKind::Range(operands) => fold_operands(operands, remap)?,
        RvalueKind::Enum(owner, _, operands) => {
            fold_enum_owner(owner, remap)?;
            fold_operands(operands, remap)?;
        }
        RvalueKind::Discriminant(target)
        | RvalueKind::Borrow(target)
        | RvalueKind::MutBorrow(target)
        | RvalueKind::ClosureObject(target)
        | RvalueKind::IsVariant(target, _)
        | RvalueKind::RawAddressOf(target, _) => fold_place(target, remap)?,
        RvalueKind::FunctionItem(callee) => fold_callee(callee, remap)?,
        RvalueKind::PointerCast(operand, ty) => {
            fold_operand(operand, remap)?;
            *ty = remap_type(ty, remap)?;
        }
        RvalueKind::UnitFunction(_) | RvalueKind::FrozenBytes(_) => {}
    }
    Ok(())
}

/// Fold a static value's constants and nested collection types without copying byte literals.
fn fold_frozen(value: &mut FrozenValue, remap: &mut NominalRemap) -> Result<(), String> {
    match value {
        FrozenValue::Scalar(constant) => fold_constant(constant, remap)?,
        FrozenValue::Collection(ty, values) => {
            *ty = remap_type(ty, remap)?;
            for nested in values {
                fold_frozen(nested, remap)?;
            }
        }
        FrozenValue::Bytes(_) => {}
    }
    Ok(())
}

/// Fold an ordered operand list in its existing storage.
fn fold_operands(operands: &mut [Operand], remap: &mut NominalRemap) -> Result<(), String> {
    for operand in operands {
        fold_operand(operand, remap)?;
    }
    Ok(())
}

/// Fold an operand's place or constant type, leaving its source location in place.
fn fold_operand(operand: &mut Operand, remap: &mut NominalRemap) -> Result<(), String> {
    match &mut operand.kind {
        OperandKind::Copy(target) | OperandKind::Move(target) => fold_place(target, remap),
        OperandKind::Literal(constant) => fold_constant(constant, remap),
    }
}

/// Fold a typed constant's carrier while retaining the literal's original storage.
fn fold_constant(constant: &mut Constant, remap: &mut NominalRemap) -> Result<(), String> {
    match constant {
        Constant::Numeric(_, ty) | Constant::RustItem(_, ty) => *ty = remap_type(ty, remap)?,
        Constant::TypeToken(types) => *types = remap_types(types, remap)?,
        _ => {}
    }
    Ok(())
}

/// Fold the types a place's projection names without rebuilding its field path.
fn fold_place(target: &mut Place, remap: &mut NominalRemap) -> Result<(), String> {
    match &mut target.projection {
        Projection::NumericValue(ty)
        | Projection::VariantField(_, _, ty)
        | Projection::Field(_, ty)
        | Projection::Deref(ty)
        | Projection::DerefField(_, ty) => *ty = remap_type(ty, remap)?,
        Projection::Fields(steps) | Projection::DerefFields(steps) => {
            for step in steps {
                step.ty = remap_type(&step.ty, remap)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Fold one enum owner position using the same translation as types.
fn fold_enum_owner(owner: &mut i64, remap: &mut NominalRemap) -> Result<(), String> {
    *owner = remap.slot(NominalKind::Enum, *owner, "")?.index;
    Ok(())
}
