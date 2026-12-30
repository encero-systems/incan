//! Native and source enum members keep their exact type at ordinary value boundaries after narrowing.

use super::{BodyIrContext, ProviderOperationCatalog};
use incan_lang::interop::{
    RustFunctionSig, RustItemKind, RustItemMetadata, RustParam, RustTypeInfo, RustTypeShape, RustVariantInfo,
    RustVisibility,
};
use std::collections::BTreeMap;

/// One canonical Poll path supplies both its generic variant layout and its constructor signature.
fn poll_facts() -> BTreeMap<String, RustItemMetadata> {
    let mut facts = BTreeMap::from([(
        "std::task::Poll".into(),
        RustItemMetadata {
            canonical_path: "std::task::Poll".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Type(RustTypeInfo {
                type_params: vec!["T".into()],
                variants: vec![
                    RustVariantInfo {
                        name: "Ready".into(),
                        fields: vec![RustTypeShape::TypeParam("T".into())],
                        field_type_displays: vec!["T".into()],
                        field_names: Vec::new(),
                        field_carriers: Vec::new(),
                    },
                    RustVariantInfo {
                        name: "Pending".into(),
                        fields: Vec::new(),
                        field_type_displays: Vec::new(),
                        field_names: Vec::new(),
                        field_carriers: Vec::new(),
                    },
                ],
                ..Default::default()
            }),
        },
    )]);
    facts.insert(
        "std::task::Poll::Ready".into(),
        RustItemMetadata {
            canonical_path: "std::task::Poll::Ready".into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Function(RustFunctionSig {
                receiver_contract: None,
                type_params: vec!["T".into()],
                bounds: Vec::new(),
                params: vec![RustParam {
                    name: None,
                    type_display: "T".into(),
                }],
                return_type: "std::task::Poll<T>".into(),
                is_async: false,
                is_unsafe: false,
            }),
        },
    );
    facts
}

/// Each enum/payload pair crosses an argument, a returned value and an annotated assignment independently.
pub(super) fn assert_enum_member_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    let mut failures = Vec::new();
    for owner in ["Poll", "Selection"] {
        for (payload, value, read) in [
            ("list[int]", "[1]", "items[0]"),
            ("dict[str, int]", "{\"key\": 1}", "items[\"key\"]"),
            ("Payload", "Payload(value=1)", "items.value"),
            ("str", "\"x\"", "len(items)"),
        ] {
            for boundary in ["argument", "return", "assignment"] {
                let source = member_source(owner, payload, value, read, boundary);
                assert_unproven_enum_boundary(&source, owner, payload, boundary)?;
                if let Err(why) = check_member_boundary(&source, boundary) {
                    failures.push(format!("{owner}[{payload}] {boundary}: {why}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Render independent concrete destinations so one refused position cannot conceal another matrix row.
fn member_source(owner: &str, payload: &str, value: &str, read: &str, boundary: &str) -> String {
    let member = format!("{owner}[{payload}]");
    let declarations = format!(
        "from rust::std::task import Poll\nmodel Payload:\n    value: int\nenum Selection[T]:\n    Ready(T)\n    Pending\ndef ready() -> {member} | int:\n    return {owner}.Ready({value})\ndef count(value: {member}) -> int:\n    match value:\n        {owner}.Ready(items) => return {read}\n        {owner}.Pending => return -1\n"
    );
    let consumer = match boundary {
        "return" => format!(
            "def selected(choice: {member} | int) -> {member}:\n    if isinstance(choice, int):\n        return {owner}.Ready({value})\n    else:\n        return choice\n"
        ),
        "assignment" => format!(
            "def selected() -> int:\n    choice = ready()\n    if isinstance(choice, int):\n        return -1\n    else:\n        assigned: {member} = choice\n        return count(assigned)\n"
        ),
        _ => "def selected() -> int:\n    choice = ready()\n    if isinstance(choice, int):\n        return -1\n    else:\n        return count(choice) + count(choice)\n".into(),
    };
    format!("{declarations}{consumer}")
}

/// Check and plan the member through the driver's native owner and source provenance boundaries; an observing argument
/// adds no clone.
fn check_member_boundary(source: &str, boundary: &str) -> Result<(), Box<dyn std::error::Error>> {
    // ---- Checker facts and shared-read settlement ----
    let (program, facts, _) = super::seed::checked_callable_seed_with_rust(source, poll_facts())?;
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: Default::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    let mut module = super::build_body_ir_module(&program, &[], &facts, &context);

    // ---- Native declarations belong to their native owner, as in rust_value_modules ----
    let mut native = Vec::new();
    for declaration in std::mem::take(&mut module.enum_declarations) {
        if matches!(
            declaration.canonical.origin,
            incan_semantics_core::SymbolOrigin::RustCrate(_)
        ) {
            let owner = super::bir::native_nominal_module(&declaration.canonical)
                .ok_or("native enum lost its declaration owner")?;
            let mut retained = super::bir::BodyIrModule::declarations_only(owner);
            retained.enum_declarations.push(declaration);
            native.push(retained);
        } else {
            module.enum_declarations.push(declaration);
        }
    }
    let mut modules = vec![module];
    modules.extend(native);

    // ---- Only the authored module has source provenance; native modules declare metadata ----
    let inputs = incan_lowering::SourceInputs {
        sources: std::iter::once(source.to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        files: std::iter::once("app.incn".to_owned())
            .chain(std::iter::repeat_n(String::new(), modules.len() - 1))
            .collect(),
        ..Default::default()
    };
    let plan = match incan_lowering::unit_plan(
        &modules,
        &inputs,
        0,
        "library",
        &mut Vec::new(),
        &mut incan_lowering::PlanAdmissions::default(),
    )? {
        incan_lowering::UnitPlanning::Complete(Some(plan)) => plan,
        incan_lowering::UnitPlanning::Complete(None) => return Err("missing member boundary plan".into()),
        incan_lowering::UnitPlanning::NeedsRuntime(_, requirements) => {
            return Err(format!("member boundary needs runtime {requirements:?}").into());
        }
    };
    if boundary == "argument" {
        assert_eq!(super::static_reads::copies(&plan, "selected")?, 0, "{source}");
    }
    Ok(())
}

/// Every possible union alternative must fit an enum destination before lowering, including an inspected native owner.
fn assert_unproven_enum_boundary(
    declarations: &str,
    owner: &str,
    payload: &str,
    boundary: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let member = format!("{owner}[{payload}]");
    let destinations = if boundary == "return" {
        vec![member.clone(), format!("{member} | bool"), format!("Option[{member}]")]
    } else {
        vec![member.clone()]
    };
    for destination in destinations {
        let consumer = match boundary {
            "return" => format!("def unproven(value: {member} | str) -> {destination}:\n    return value\n"),
            "assignment" => format!(
                "def unproven(value: {member} | str) -> int:\n    assigned: {member} = value\n    return count(assigned)\n"
            ),
            _ => format!("def unproven(value: {member} | str) -> int:\n    return count(value)\n"),
        };
        let source = format!("{declarations}{consumer}");
        let refusal = super::seed::checked_callable_seed_with_rust(&source, poll_facts())
            .err()
            .ok_or_else(|| format!("an unnarrowed {member} union {boundary} to {destination} was accepted"))?;
        assert!(
            refusal.to_string().to_lowercase().contains("type mismatch"),
            "{refusal}"
        );
        if owner == "Poll" {
            let rendered = refusal.to_string();
            assert!(!rendered.contains("Vec<") && !rendered.contains("i64"), "{rendered}");
            assert!(rendered.contains(&format!("Poll[{payload}]")), "{rendered}");
            if boundary == "return" {
                assert!(rendered.contains("match or isinstance"), "{rendered}");
            }
        }
    }
    Ok(())
}
