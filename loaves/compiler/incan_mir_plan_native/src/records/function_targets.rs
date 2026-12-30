//! Native call targets use their product's declaration and compact shape authorities.

use super::{restore_named_binding, restore_runtime_binding, store_binding};
use crate::body::CalleeKind;
use crate::nominal::{NominalKind, NominalRemap, remap_leaf};
use crate::records::body::{restore_operand, restore_type, restore_types, store_operand, store_type, store_types};
use crate::records::wire_function_records::StoredTarget;

/// Retain direct references, checked instantiations and nominal clones by their owner's product-local ordinal.
pub(super) fn store_target(target: &CalleeKind, remap: &mut NominalRemap) -> Result<StoredTarget, String> {
    Ok(match target {
        CalleeKind::Planned(name) => StoredTarget::Planned(name.clone()),
        CalleeKind::External(path) => StoredTarget::External(store_binding(path)?),
        CalleeKind::Instantiated(path, arguments) => {
            StoredTarget::Instantiated(store_binding(path)?, store_types(arguments, remap)?)
        }
        CalleeKind::CloneModel(owner, name) => {
            StoredTarget::CloneModel(remap.slot(NominalKind::Model, *owner, name)?.index)
        }
        CalleeKind::CloneEnum(owner, name) => {
            StoredTarget::CloneEnum(remap.slot(NominalKind::Enum, *owner, name)?.index)
        }
        // The formatted carrier names its model or enum by product-local ordinal, like any stored type.
        CalleeKind::FormatValue(ty, debug) => StoredTarget::FormatValue(store_type(ty, remap)?, *debug),
        CalleeKind::FieldMetadata(owner, carrier) => StoredTarget::FieldMetadata(
            remap.slot(NominalKind::Model, *owner, "")?.index,
            remap.slot(NominalKind::Model, *carrier, "")?.index,
        ),

        CalleeKind::ShapeMetadata(name, carrier, shape) => StoredTarget::ShapeMetadata(
            name.clone(),
            remap.slot(NominalKind::Model, *carrier, "")?.index,
            crate::shape_authority::ShapeScope::admit(&mut remap.shapes, shape)?,
        ),
        // A static cell is named by its declaration, through a product-local ordinal like a model or enum.
        CalleeKind::StaticLoad(slot) => StoredTarget::StaticLoad(remap.slot(NominalKind::Static, *slot, "")?.index),
        CalleeKind::StaticStore(slot) => StoredTarget::StaticStore(remap.slot(NominalKind::Static, *slot, "")?.index),
        CalleeKind::StaticForce(slot) => StoredTarget::StaticForce(remap.slot(NominalKind::Static, *slot, "")?.index),
        CalleeKind::ModuleInitialized(slot) => {
            StoredTarget::ModuleInitialized(remap.slot(NominalKind::Static, *slot, "")?.index)
        }
        CalleeKind::ModuleComplete(slot) => {
            StoredTarget::ModuleComplete(remap.slot(NominalKind::Static, *slot, "")?.index)
        }
        CalleeKind::InstallPanicHook(signature) => StoredTarget::InstallPanicHook(store_types(signature, remap)?),
        CalleeKind::StaticMethod(slot, name) => {
            StoredTarget::StaticMethod(remap.slot(NominalKind::Static, *slot, "")?.index, name.clone())
        }
        CalleeKind::LinkedStaticMethod(path, name) => {
            StoredTarget::LinkedStaticMethod(store_binding(path)?, name.clone())
        }
        CalleeKind::SpawnGenerator(name, leaf, depth) => {
            StoredTarget::SpawnGenerator(name.clone(), remap_leaf(leaf, remap)?, *depth)
        }
        CalleeKind::YieldGenerator(leaf, depth) => StoredTarget::YieldGenerator(remap_leaf(leaf, remap)?, *depth),
        CalleeKind::CollectGenerator(leaf, depth) => StoredTarget::CollectGenerator(remap_leaf(leaf, remap)?, *depth),
        _ => return store_closure_target(target, remap),
    })
}

/// Retain calls into lifted closure frames and callable values; the frames travel in the same product.
fn store_closure_target(target: &CalleeKind, remap: &mut NominalRemap) -> Result<StoredTarget, String> {
    Ok(match target {
        CalleeKind::ClosureBody(name, captures) => StoredTarget::ClosureBody(name.clone(), *captures),
        CalleeKind::ClosureBodyOnce(name, captures) => StoredTarget::ClosureBodyOnce(name.clone(), *captures),
        CalleeKind::CallClosure(signature) => StoredTarget::CallClosure(store_types(signature, remap)?),
        CalleeKind::CallBorrowingClosureOnce(signature) => {
            StoredTarget::CallBorrowingClosureOnce(store_types(signature, remap)?)
        }
        CalleeKind::CallClosureOnce(signature) => StoredTarget::CallClosureOnce(store_types(signature, remap)?),
        CalleeKind::CallNativeClosureOnce(signature, send, sync) => {
            StoredTarget::CallNativeClosureOnce(store_types(signature, remap)?, *send, *sync)
        }
        CalleeKind::CallBorrowingClosure(signature) => {
            StoredTarget::CallBorrowingClosure(store_types(signature, remap)?)
        }
        CalleeKind::CallExclusiveClosure(signature) => {
            StoredTarget::CallExclusiveClosure(store_types(signature, remap)?)
        }
        CalleeKind::CallLendingClosure(signature) => StoredTarget::CallLendingClosure(store_types(signature, remap)?),
        CalleeKind::SharedCallableBody(signature) => StoredTarget::SharedCallableBody(store_types(signature, remap)?),
        CalleeKind::CloneClosure(signature) => StoredTarget::CloneClosure(store_types(signature, remap)?),
        CalleeKind::Value(operand) => StoredTarget::Value(store_operand(operand, remap)?),
        _ => return Err("native products refuse dynamic or owner-dependent callees".to_owned()),
    })
}

/// Restore the exact reference kind, selecting its native implementation in this adapter.
pub(super) fn restore_target(target: &StoredTarget, remap: &mut NominalRemap) -> Result<CalleeKind, String> {
    Ok(match target {
        StoredTarget::Planned(name) => CalleeKind::Planned(name.clone()),
        StoredTarget::External(identity) => CalleeKind::External(restore_runtime_binding(identity, remap)?),
        StoredTarget::Instantiated(identity, arguments) => CalleeKind::Instantiated(
            restore_runtime_binding(identity, remap)?,
            restore_types(arguments, remap)?,
        ),
        StoredTarget::FieldMetadata(owner, carrier) => CalleeKind::FieldMetadata(
            remap.slot(NominalKind::Model, *owner, "")?.index,
            remap.slot(NominalKind::Model, *carrier, "")?.index,
        ),

        StoredTarget::ShapeMetadata(name, carrier, shape) => CalleeKind::ShapeMetadata(
            name.clone(),
            remap.slot(NominalKind::Model, *carrier, "")?.index,
            crate::shape_authority::ShapeScope::restore(&remap.shapes, *shape)?,
        ),
        StoredTarget::CloneModel(ordinal) => {
            let slot = remap.slot(NominalKind::Model, *ordinal, "")?;
            CalleeKind::CloneModel(slot.index, slot.name)
        }
        StoredTarget::CloneEnum(ordinal) => {
            let slot = remap.slot(NominalKind::Enum, *ordinal, "")?;
            CalleeKind::CloneEnum(slot.index, slot.name)
        }
        StoredTarget::ClosureBody(name, captures) => CalleeKind::ClosureBody(name.clone(), *captures),
        StoredTarget::ClosureBodyOnce(name, captures) => CalleeKind::ClosureBodyOnce(name.clone(), *captures),
        StoredTarget::CallClosure(signature) => CalleeKind::CallClosure(restore_types(signature, remap)?),
        StoredTarget::CallBorrowingClosureOnce(signature) => {
            CalleeKind::CallBorrowingClosureOnce(restore_types(signature, remap)?)
        }
        StoredTarget::CallClosureOnce(signature) => CalleeKind::CallClosureOnce(restore_types(signature, remap)?),
        StoredTarget::CallNativeClosureOnce(signature, send, sync) => {
            CalleeKind::CallNativeClosureOnce(restore_types(signature, remap)?, *send, *sync)
        }
        StoredTarget::CallBorrowingClosure(signature) => {
            CalleeKind::CallBorrowingClosure(restore_types(signature, remap)?)
        }
        StoredTarget::CallExclusiveClosure(signature) => {
            CalleeKind::CallExclusiveClosure(restore_types(signature, remap)?)
        }
        StoredTarget::CallLendingClosure(signature) => CalleeKind::CallLendingClosure(restore_types(signature, remap)?),
        StoredTarget::SharedCallableBody(signature) => CalleeKind::SharedCallableBody(restore_types(signature, remap)?),
        StoredTarget::CloneClosure(signature) => CalleeKind::CloneClosure(restore_types(signature, remap)?),
        StoredTarget::Value(operand) => CalleeKind::Value(restore_operand(operand, remap)?),
        StoredTarget::FormatValue(ty, debug) => CalleeKind::FormatValue(restore_type(ty, remap)?, *debug),
        StoredTarget::StaticLoad(ordinal) => {
            CalleeKind::StaticLoad(remap.slot(NominalKind::Static, *ordinal, "")?.index)
        }
        StoredTarget::StaticStore(ordinal) => {
            CalleeKind::StaticStore(remap.slot(NominalKind::Static, *ordinal, "")?.index)
        }
        StoredTarget::StaticForce(ordinal) => {
            CalleeKind::StaticForce(remap.slot(NominalKind::Static, *ordinal, "")?.index)
        }
        StoredTarget::ModuleInitialized(ordinal) => {
            CalleeKind::ModuleInitialized(remap.slot(NominalKind::Static, *ordinal, "")?.index)
        }
        StoredTarget::ModuleComplete(ordinal) => {
            CalleeKind::ModuleComplete(remap.slot(NominalKind::Static, *ordinal, "")?.index)
        }
        StoredTarget::InstallPanicHook(signature) => CalleeKind::InstallPanicHook(restore_types(signature, remap)?),
        StoredTarget::StaticMethod(ordinal, name) => {
            CalleeKind::StaticMethod(remap.slot(NominalKind::Static, *ordinal, "")?.index, name.clone())
        }
        StoredTarget::LinkedStaticMethod(path, name) => {
            CalleeKind::LinkedStaticMethod(restore_named_binding(path, remap)?, name.clone())
        }
        StoredTarget::SpawnGenerator(name, leaf, depth) => {
            CalleeKind::SpawnGenerator(name.clone(), remap_leaf(leaf, remap)?, *depth)
        }
        StoredTarget::YieldGenerator(leaf, depth) => CalleeKind::YieldGenerator(remap_leaf(leaf, remap)?, *depth),
        StoredTarget::CollectGenerator(leaf, depth) => CalleeKind::CollectGenerator(remap_leaf(leaf, remap)?, *depth),
    })
}
