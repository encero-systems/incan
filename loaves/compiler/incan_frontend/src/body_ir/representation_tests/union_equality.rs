//! Two values of a union are equal when they hold the same member and that member's values are equal. The union's
//! native carrier derives that equality only when every member has one, nested carriers included, and a total one
//! (`Eq`) only when every member's is total. `==` and `!=` call it, and so does a model's derived equality over a
//! union field.

use super::borrowed_plans::lowered;
use incan_lang::lang::derives::{self, DeriveId};

const SOURCE: &str = r#"
model Plain:
    value: int

@derive(Eq)
model Keyed:
    value: int

enum Shade:
    Light
    Dark

@derive(Eq)
model Holder:
    choice: int | str

def same(left: int | str, right: int | str) -> bool:
    return left == right

def differ(left: Keyed | list[float] | Shade, right: Keyed | list[float] | Shade) -> bool:
    return left != right

def nested(left: Option[int | str] | bytes, right: Option[int | str] | bytes) -> bool:
    return left == right

def held(value: Plain | int) -> Plain | int:
    return value

def stored(value: Callable[(int) -> int] | int) -> Callable[(int) -> int] | int:
    return value

def holders(left: Holder, right: Holder) -> bool:
    return left == right
"#;

/// A union carrier derives PartialEq exactly when every member compares and Eq when every member's equality is total,
/// and its `==` and `!=` call the derived equality instead of being refused.
#[test]
fn union_values_compare_through_their_carriers_equality() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(SOURCE)?;
    let (partial, total) = (derives::as_str(DeriveId::PartialEq), derives::as_str(DeriveId::Eq));
    // A carrier is found by its checked union spelling, in which a source nominal appears by its carrier key. The
    // result is whether it derives PartialEq and whether it derives Eq.
    let equality = |spelled: fn(&str) -> bool| -> Result<(bool, bool), String> {
        let carrier = plan
            .enums
            .iter()
            .find(|declaration| declaration.semantic_key.is_some() && spelled(&declaration.source_type))
            .ok_or_else(|| {
                let carriers: Vec<_> = plan.enums.iter().map(|declaration| &declaration.source_type).collect();
                format!("missing union carrier among {carriers:?}")
            })?;
        let derives = |name: &str| carrier.derives.iter().any(|derive| derive == name);
        Ok((derives(partial), derives(total)))
    };
    assert_eq!(equality(|union| union == "Union[int, str]")?, (true, true));
    assert_eq!(
        equality(|union| union.starts_with("Union[List[float], "))?,
        (true, false)
    );
    assert_eq!(
        equality(|union| union == "Union[Option[Union[int, str]], bytes]")?,
        (true, true)
    );
    let plain = |union: &str| union.starts_with("Union[__incan_carrier_model") && union.ends_with(", int]");
    assert_eq!(equality(plain)?, (false, false));
    assert_eq!(
        equality(|union| union.starts_with("Union[<owned-callable>"))?,
        (false, false)
    );
    let calls = |name: &str| -> Result<String, String> {
        let function = plan
            .functions
            .iter()
            .find(|function| function.name == name)
            .ok_or_else(|| format!("missing planned function {name}"))?;
        Ok(format!("{:?}", function.blocks))
    };
    for (name, path) in [
        ("same", "core::cmp::PartialEq::eq"),
        ("differ", "core::cmp::PartialEq::ne"),
        ("nested", "core::cmp::PartialEq::eq"),
    ] {
        let blocks = calls(name)?;
        assert!(blocks.contains(path), "{name}: {blocks}");
    }
    Ok(())
}

/// A Loaf that publishes `int | str` (the standard library's feature values do) gives a program its carrier as an
/// alias of the Loaf's own. The alias lists only Clone, the one capability the driver admits on an alias, and `==`
/// still calls the owner's equality.
#[test]
fn a_published_union_alias_keeps_only_its_admitted_capabilities() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def same(left: int | str, right: int | str) -> bool:\n    return left == right\n";
    let mut module = super::borrowed_plans::body_ir_module(source)?;
    let union = module
        .bodies
        .iter()
        .flat_map(|body| body.locals.iter().map(|local| &local.ty))
        .find(|ty| ty.is_union())
        .cloned()
        .ok_or("missing union local")?;
    module
        .native_union_declarations
        .push(super::bir::NativeUnionDeclaration {
            ty: union,
            rust_item: "incan_std_primitives::features::_descriptors::FeatureValue".into(),
            members: vec![
                super::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int),
                super::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str),
            ],
            closure_members: Vec::new(),
            closure_items: Vec::new(),
        });
    let plan = super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module))?;
    let carrier = plan
        .enums
        .iter()
        .find(|declaration| declaration.source_type == "Union[int, str]")
        .ok_or("missing union carrier")?;
    assert!(!carrier.library_item.is_empty());
    assert_eq!(carrier.derives, vec![derives::as_str(DeriveId::Clone).to_owned()]);
    let same = plan
        .functions
        .iter()
        .find(|function| function.name == "same")
        .ok_or("missing planned function same")?;
    assert!(format!("{:?}", same.blocks).contains("core::cmp::PartialEq::eq"));
    Ok(())
}

/// A union whose members all hash and compare totally derives Hash, and is a set element and a dict key.
#[test]
fn a_union_of_hashable_members_is_a_set_element_and_a_dict_key() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def keys(first: int | str, second: int | str) -> int:\n    items: set[int | str] = {first, second}\n    mut table: dict[int | str, int] = {}\n    table[first] = 1\n    return len(items) + len(table)\n";
    let plan = lowered(source)?;
    let carrier = plan
        .enums
        .iter()
        .find(|declaration| declaration.source_type == "Union[int, str]")
        .ok_or("missing union carrier")?;
    for derive in [DeriveId::PartialEq, DeriveId::Eq, DeriveId::Hash] {
        assert!(
            carrier.derives.iter().any(|name| name == derives::as_str(derive)),
            "{:?}",
            carrier.derives
        );
    }
    Ok(())
}

/// A union with a member that does not hash is refused as a set element or a dict key, naming that member, as the
/// member alone is.
#[test]
fn a_union_with_an_unhashable_member_is_refused_as_a_key() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def keep(items: set[int | float]) -> int:\n    return len(items)\n",
        "def keep(table: dict[str | float, int]) -> int:\n    return len(table)\n",
    ] {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = super::TypeChecker::new();
        let errors = checker.check_test_program(&program).err().unwrap_or_default();
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("its 'Float' does not implement Eq and Hash")),
            "{source}: {errors:?}"
        );
    }
    Ok(())
}

/// A union a Loaf publishes keeps its owner's carrier as a set element and a dict key: the alias lists only Clone, and
/// the set and the map hash through the owner's Eq and Hash, which the owner derived from the same members by the same
/// rule as a local carrier. A published union whose members do not hash is refused by the checker before any plan,
/// naming the member and the capability it lacks, so rustc never sees it.
#[test]
fn a_published_union_is_a_key_exactly_when_its_members_hash() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def keys(first: int | str, second: int | str) -> int:\n    items: set[int | str] = {first, second}\n    mut table: dict[int | str, int] = {}\n    table[first] = 1\n    return len(items) + len(table)\n";
    let mut module = super::borrowed_plans::body_ir_module(source)?;
    let union = module
        .bodies
        .iter()
        .flat_map(|body| body.locals.iter().map(|local| &local.ty))
        .find(|ty| ty.is_union())
        .cloned()
        .ok_or("missing union local")?;
    module
        .native_union_declarations
        .push(super::bir::NativeUnionDeclaration {
            ty: union,
            rust_item: "incan_std_primitives::features::_descriptors::FeatureValue".into(),
            members: vec![
                super::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Int),
                super::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str),
            ],
            closure_members: Vec::new(),
            closure_items: Vec::new(),
        });
    let plan = super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module))?;
    let carrier = plan
        .enums
        .iter()
        .find(|declaration| declaration.source_type == "Union[int, str]")
        .ok_or("missing union carrier")?;
    assert!(!carrier.library_item.is_empty());
    assert_eq!(carrier.derives, vec![derives::as_str(DeriveId::Clone).to_owned()]);
    let keys = plan
        .functions
        .iter()
        .find(|function| function.name == "keys")
        .ok_or("missing planned function keys")?;
    let locals = format!("{:?}", keys.locals);
    assert!(
        locals.contains("Set(Enum(") && locals.contains("Dict(Enum("),
        "{locals}"
    );
    for refused in [
        "def keep(items: set[int | float]) -> int:\n    return len(items)\n",
        "def keep(table: dict[int | float, int]) -> int:\n    return len(table)\n",
    ] {
        let tokens = crate::lexer::lex(refused).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = super::TypeChecker::new();
        let errors = checker.check_test_program(&program).err().unwrap_or_default();
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("its 'Float' does not implement Eq and Hash")),
            "{refused}: {errors:?}"
        );
    }
    Ok(())
}
