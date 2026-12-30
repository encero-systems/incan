//! Typed declared-content transport uses the native-plan request codec and its shared one-admission dispatch.
//!
//! Lowering owns supplier selection and witness validation. The native codec owns typed field identities, exact
//! description admission, bounded wire encoding and moving each admitted record out of its input backing.

pub(crate) use incan_mir_plan_native::{
    DeclaredContentRecord as ContentRecord, DeclaredContentSupplierRecord as ContentSupplierRecord,
    encode_declared_content_native as encode_native, encode_declared_content_supplier as encode_supplier,
};

#[cfg(test)]
pub(crate) use incan_mir_plan_native::decode_declared_content as decode;
