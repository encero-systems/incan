//! A set element or a dict key of an enum type needs the enum's hash authority: a local enum's own Eq and Hash, or,
//! for a union a Loaf publishes and a program shares, members that all hash.

use super::{Leaf, Scalar, validate_array_length};
use crate::plan::{EnumDeclaration, Function, Plan, PlanType};
use incan_mir_plan_native::record_types::CheckedType;
use incan_mir_plan_native::{EnumVariant, source_span};

/// One enum holding one member per variant, declared with `derives`; a non-empty `library_item` makes it a Loaf's,
/// and `union` gives it an anonymous union's checked identity.
fn declaration(members: &[PlanType], derives: &[&str], library_item: &str, union: bool) -> EnumDeclaration {
    let variants = members
        .iter()
        .enumerate()
        .map(|(position, member)| EnumVariant {
            name: format!("V{position}"),
            fields: vec![member.clone()],
        })
        .collect();
    let derives = derives.iter().map(|derive| (*derive).to_owned()).collect();
    let mut declaration = EnumDeclaration::new("Keyed".into(), true, variants, derives, source_span("keys.incn", 1, 1));
    declaration.library_item = library_item.into();
    declaration.semantic_key = Some(if union {
        CheckedType::Generic(incan_lang::lang::types::UNION_TYPE_NAME.into(), Vec::new())
    } else {
        CheckedType::Named("Keyed".into())
    });
    declaration
}

/// Validate a set and a dict keyed by the plan's one enum; both must give the same answer.
fn hashed_keys_admitted(declaration: EnumDeclaration) -> Result<bool, Box<dyn std::error::Error>> {
    let span = source_span("keys.incn", 1, 1);
    let plan = Plan::new(vec![declaration], Vec::new(), Vec::new(), Vec::new(), span.clone());
    let indexes = crate::native_declarations::DeclarationIndexes::new(&plan.functions, &plan.externals);
    let declarations = crate::native_declarations::DeclarationInputs::from_plan(&plan, &indexes);
    let function = Function::new("keys".into(), Vec::new(), PlanType::Unit, Vec::new(), Vec::new(), span);
    let set = validate_array_length(&declarations, &function, Scalar::Set(Leaf::Enum(0))).is_ok();
    let dict = validate_array_length(&declarations, &function, Scalar::Dict(Leaf::Enum(0), Leaf::Int)).is_ok();
    if set != dict {
        return Err(format!("a set and a dict disagree on the same key: set {set}, dict {dict}").into());
    }
    Ok(set)
}

/// A local enum hashes when it derives Eq and Hash. A Loaf's alias of `int | str` hashes, though it lists only Clone,
/// because every member hashes; a Loaf's union with a float member, a Loaf's enum that is no union, and a local enum
/// without Eq and Hash are refused by the driver itself, never left to rustc.
#[test]
fn an_enum_key_hashes_through_its_own_or_its_members_authority() -> Result<(), Box<dyn std::error::Error>> {
    let text = [PlanType::Int, PlanType::String];
    let float = [PlanType::Int, PlanType::Float];
    let owner = "incan_std_data::regex::Union_Int_Str";
    let all = ["Clone", "PartialEq", "Eq", "Hash"];
    assert!(hashed_keys_admitted(declaration(&text, &all, "", false))?);
    assert!(hashed_keys_admitted(declaration(&text, &["Clone"], owner, true))?);
    assert!(!hashed_keys_admitted(declaration(&float, &["Clone"], owner, true))?);
    assert!(!hashed_keys_admitted(declaration(&text, &["Clone"], owner, false))?);
    assert!(!hashed_keys_admitted(declaration(
        &text,
        &["Clone", "PartialEq"],
        "",
        false
    ))?);
    Ok(())
}
