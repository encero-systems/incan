//! RFC 025: an adoption is the trait and its type arguments. A type that adopts `Tag[int]` and `Tag[str]` keeps two
//! implementation records, one per adoption, from the checker's pairing through the native plan (#3804).

use super::borrowed_plans::lowered;
use super::{IncanPrimitiveType, IncanType, bir, checked_seed};

/// A trait `Tag` and a model `Boxed` that adopts it for `int` and for `str` with two methods `label` of one signature,
/// an unrelated overload with the same name, and a generic function whose bound names the instantiation it calls.
const TAGGED: &str = r#"trait Tag[T]:
    def label(self) -> str: ...

model Boxed with (Tag[int], Tag[str]):
    def label(self, marker: bool) -> str:
        return "ordinary"

    def label(self) -> str:
        return "int"

    def label(self) -> str:
        return "str"

def show[F, T with Tag[F]](value: T) -> str:
    return value.label()

def both() -> str:
    return show[int, Boxed](Boxed()) + show[str, Boxed](Boxed())
"#;

/// A trait `Stamp` whose methods are defaults, a model `Stamped` that adopts it for `int` and for `str` and declares
/// none of them, and generic functions whose bounds name the instantiation they call. `stamp` declares a local of the
/// trait's parameter, `kind` declares the same locals in both adoptions, and `unused` is never called.
const STAMPED: &str = r#"trait Stamp[T]:
    def stamp(self, value: T) -> T:
        return value

    def kind(self) -> str:
        return "stamp"

    def unused(self) -> str:
        return "unused"

model Stamped with (Stamp[int], Stamp[str]):
    """A value with two stamps."""

def stamp_of[F, T with Stamp[F]](value: T, item: F) -> F:
    return value.stamp(item)

def kind_of[F, T with Stamp[F]](value: T) -> str:
    return value.kind()

def both() -> str:
    numbers = str(stamp_of[int, Stamped](Stamped(), 3)) + kind_of[int, Stamped](Stamped())
    return numbers + stamp_of[str, Stamped](Stamped(), "three") + kind_of[str, Stamped](Stamped())
"#;

/// The records of the slots named `slot`, in record order.
fn slot_records<'a>(module: &'a bir::BodyIrModule, slot: &str) -> Vec<&'a bir::TraitImplementation> {
    module
        .trait_implementations
        .iter()
        .filter(|implementation| implementation.method.declaration_name == slot)
        .collect()
}

/// The primitive type `primitive`.
fn primitive(primitive: IncanPrimitiveType) -> IncanType {
    IncanType::Primitive(primitive)
}

/// Each of two methods of one name and signature implements the instantiation the checker paired it with: the first
/// `label` fills `Tag[int]` and the second `Tag[str]`, so each adoption keeps its own record.
#[test]
fn two_methods_of_one_signature_keep_one_record_per_adoption() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, module) = checked_seed(TAGGED)?;
    let records = slot_records(&module, "label");
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[0].slot_arguments, [primitive(IncanPrimitiveType::Int)]);
    assert_eq!(records[1].slot_arguments, [primitive(IncanPrimitiveType::Str)]);
    assert_ne!(records[0].implementation, records[1].implementation);
    assert!(
        records[0].implementation.declaration_span.start < records[1].implementation.declaration_span.start,
        "{records:?}"
    );
    Ok(())
}

/// A default that fills a slot of both adoptions keeps a record for each, at that adoption's trait arguments, whether
/// or not the program calls it.
#[test]
fn a_default_in_two_adoptions_keeps_one_record_per_adoption() -> Result<(), Box<dyn std::error::Error>> {
    let (_, _, module) = checked_seed(STAMPED)?;
    for slot in ["stamp", "kind", "unused"] {
        let records = slot_records(&module, slot);
        assert_eq!(records.len(), 2, "{slot}: {records:?}");
        for (record, argument) in records.iter().zip([IncanPrimitiveType::Int, IncanPrimitiveType::Str]) {
            let argument = primitive(argument);
            assert_eq!(record.implementation, record.method, "{slot}: {record:?}");
            assert_eq!(record.slot_arguments, [argument.clone()], "{slot}: {record:?}");
            let arguments = record
                .type_arguments
                .iter()
                .map(|binding| (binding.parameter.as_str(), binding.argument.clone()))
                .collect::<Vec<_>>();
            assert_eq!(arguments, [("T", argument)], "{slot}: {record:?}");
        }
    }
    Ok(())
}

/// The names and rendered plans of the planned functions whose names contain `part`.
fn planned_named(plan: &incan_lowering::Plan, part: &str) -> Vec<(String, String)> {
    plan.functions
        .iter()
        .filter(|function| function.name.contains(part))
        .map(|function| (function.name.clone(), format!("{:?}", function.blocks)))
        .collect()
}

/// A generic bound that names the instantiation selects that adoption's method: the instances `show[int, Boxed]` and
/// `show[str, Boxed]` lower, and each calls a different `label`.
#[test]
fn a_generic_bound_selects_the_method_of_its_instantiation() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(TAGGED)?;
    let shows = planned_named(&plan, "show");
    assert_eq!(shows.len(), 2, "{shows:?}");
    assert_ne!(
        shows[0].1, shows[1].1,
        "both instances of show call one label: {shows:?}"
    );
    Ok(())
}

/// The spelling a frame name gives a source name: its length, then each byte's value.
fn name_component(name: &str) -> String {
    let bytes = name.bytes().map(|byte| byte.to_string()).collect::<Vec<_>>();
    format!("{}_{}", name.len(), bytes.join("_"))
}

/// A default in both adoptions lowers once per adoption: the bound calls at `int` and at `str` each reach the default
/// instantiated at their own adoption, two frames of two names, also for `kind`, whose two instances declare the same
/// locals, and the default no call reaches does not refuse the adopter.
#[test]
fn a_default_in_two_adoptions_lowers_once_per_adoption() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(STAMPED)?;
    for method in ["stamp", "kind"] {
        let frames = planned_named(&plan, &format!("_method_{}_", name_component(method)));
        assert_eq!(frames.len(), 2, "{method}: {frames:?}");
        assert_ne!(frames[0].0, frames[1].0, "{method}: {frames:?}");
    }
    let kinds = planned_named(&plan, "kind_of");
    assert_eq!(kinds.len(), 2, "{kinds:?}");
    assert_ne!(
        kinds[0].1, kinds[1].1,
        "both instances of kind_of call one kind: {kinds:?}"
    );
    Ok(())
}

/// A list uses one stored trait type and retains each reaching adopter's identity at the conversion.
#[test]
fn stored_trait_list_retains_checked_adopters() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"trait Entry:
    def read(self) -> str

model First with Entry:
    def read(self) -> str:
        return "first"

model Second with Entry:
    def read(self) -> str:
        return "second"

model Catalog:
    entries: list[Entry]

def catalog() -> Catalog:
    return Catalog(entries=[First(), Second()])
"#;
    let (_, _, module) = checked_seed(source)?;
    let catalog = module
        .nominal_declarations
        .iter()
        .find(|declaration| declaration.name == "Catalog")
        .ok_or("missing catalog declaration")?;
    let fields = catalog.field_types.first().ok_or("missing catalog field")?;
    let [IncanType::StoredTrait(value)] = fields
        .collection_arguments(incan_lang::lang::types::CollectionTypeId::List)
        .ok_or("catalog field is not a list")?
    else {
        return Err("catalog list has no checked trait storage".into());
    };
    assert_eq!(value.declaration.declaration_name, "Entry");
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "catalog")
        .ok_or("missing catalog body")?;
    let conversions = body
        .block
        .stmts
        .iter()
        .filter_map(|statement| match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::EraseTrait(conversion),
                ..
            } => Some(conversion),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(conversions.len(), 2);
    for (conversion, adopter) in conversions.into_iter().zip(["First", "Second"]) {
        assert_eq!(conversion.adopter.declaration_name, adopter);
        assert_eq!(&conversion.target, value.as_ref());
    }
    Ok(())
}
