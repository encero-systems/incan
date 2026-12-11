//! Native layouts whose literal and probe keys share a portable equality fingerprint.

use crate::{PlanType, tuple_element_type};

/// Whether the compiler can bake buckets for this key while preserving the runtime equality operation.
pub fn key_is_indexed(ty: &PlanType) -> bool {
    match ty {
        PlanType::Bool
        | PlanType::Int
        | PlanType::I8
        | PlanType::I16
        | PlanType::I32
        | PlanType::I128
        | PlanType::ISize
        | PlanType::U8
        | PlanType::U16
        | PlanType::U32
        | PlanType::U64
        | PlanType::U128
        | PlanType::USize
        | PlanType::Float
        | PlanType::F32
        | PlanType::F64
        | PlanType::StaticText
        | PlanType::StaticBytes
        | PlanType::FrozenStr
        | PlanType::FrozenBytes => true,
        PlanType::Tuple(fields) => {
            (1..=12).contains(&fields.len()) && fields.iter().all(|field| key_is_indexed(&tuple_element_type(field)))
        }
        _ => false,
    }
}
