//! Stable payload keys for anonymous union order and native owner names; existing scalar keys remain unchanged.

use incan_lang::lang::types::numerics::{NUMERIC_TYPES, NumericTypeId};
use incan_mir_plan_native::{PlanType, list_leaf_type, tuple_element_type};

/// Name one closed payload independently of declaration-table indices. Composite keys recurse into the same
/// canonical nominal names and numeric registry that their scalar members use, preserving the existing ABI keys.
pub(crate) fn payload_key(ty: &PlanType) -> Result<String, String> {
    Ok(match ty {
        PlanType::Int => "i64".into(),
        PlanType::Float => "f64".into(),
        PlanType::Bool => "bool".into(),
        PlanType::String => "String".into(),
        PlanType::FrozenStr => "FrozenStr".into(),
        PlanType::FrozenBytes => "FrozenBytes".into(),
        PlanType::U8 => "u8".into(),
        PlanType::Decimal => incan_lang::lang::types::numerics::decimal_constructor_info_for(
            incan_lang::lang::types::numerics::DecimalTypeConstructorId::Decimal,
        )
        .canonical
        .into(),
        PlanType::Model(_, name) | PlanType::Enum(_, name) => name.clone(),
        PlanType::ModelRef(_, name) | PlanType::EnumRef(_, name) => format!("&{name}"),
        PlanType::ModelMutRef(_, name) | PlanType::EnumMutRef(_, name) => format!("&mut {name}"),
        PlanType::List(leaf, depth) => nested_list(payload_key(&list_leaf_type(leaf))?, *depth)?,
        PlanType::Generator(leaf, depth) => application(
            incan_lang::lang::types::collections::as_str(
                incan_lang::lang::types::collections::CollectionTypeId::Generator,
            ),
            &[crate::generators::generator_element(leaf, *depth)],
        )?,
        PlanType::Set(leaf) => format!("HashSet<{}>", payload_key(&list_leaf_type(leaf))?),
        PlanType::Dict(key, value) => format!(
            "HashMap<{},{}>",
            payload_key(&list_leaf_type(key))?,
            payload_key(&list_leaf_type(value))?
        ),
        PlanType::Tuple(fields) => {
            let mut key = String::from("(");
            for field in fields {
                key.push_str(&payload_key(&tuple_element_type(field))?);
                key.push(',');
            }
            key.push(')');
            key
        }
        PlanType::FrozenCollection(name, arguments) | PlanType::Applied(name, arguments) => {
            application(name, arguments)?
        }
        PlanType::ScalarRef(inner) => format!("&{}", one(inner)?),
        PlanType::ScalarMutRef(inner) => format!("&mut {}", one(inner)?),
        PlanType::StringRef => "&String".into(),
        PlanType::StringMutRef => "&mut String".into(),
        PlanType::StrRef => "&str".into(),
        PlanType::NativeArray(inner, count) => format!("[{};{count}]", one(inner)?),
        PlanType::RawPointer(mutable, inner) => format!("*{} {}", if *mutable { "mut" } else { "const" }, one(inner)?),
        PlanType::TypeToken(inner) => application("TypeToken", inner)?,
        _ if crate::numerics::numeric_carrier(ty) => NUMERIC_TYPES
            .iter()
            .find(|info| {
                info.id != NumericTypeId::Bool
                    && crate::numerics::numeric_type(info.id).is_ok_and(|native| native == *ty)
            })
            .ok_or("invalid numeric union payload")?
            .canonical
            .into(),
        _ => return Err(format!("unsupported Body IR union member {ty:?}")),
    })
}

/// Build a nested Vec key in linear output work, without copying each earlier prefix again.
fn nested_list(element: String, depth: i64) -> Result<String, String> {
    let depth = usize::try_from(depth).map_err(|_| "invalid union list nesting depth")?;
    if depth == 0 {
        return Err("invalid union list nesting depth".into());
    }
    let mut key = "Vec<".repeat(depth);
    key.push_str(&element);
    key.push_str(&">".repeat(depth));
    Ok(key)
}

/// Keep a native generic owner's exact name and each ordered payload type in the key.
fn application(name: &str, arguments: &[PlanType]) -> Result<String, String> {
    let mut key = format!("{}:{name}<", name.len());
    for argument in arguments {
        key.push_str(&payload_key(argument)?);
        key.push(',');
    }
    key.push('>');
    Ok(key)
}

/// References, arrays and tokens have one checked referent; malformed plans cannot acquire an alias key.
fn one(arguments: &[PlanType]) -> Result<String, String> {
    let [inner] = arguments else {
        return Err("invalid singleton union payload".into());
    };
    payload_key(inner)
}
