//! Compare stored operations' checked declarations to the native calls requested by demand lowering.

use incan_mir_plan_native::{Callee, CalleeKind, Plan, TerminatorKind};

use super::{CheckedNativeCompilation, NativeBodySource};
use crate::native_declarations::{CallableDeclarations, DeclarationInputs};

#[path = "active_plan_checked_stored_source.rs"]
mod stored_source;

/// Checked operations required when compiling the Oven library from stored bodies.
const OVEN_OPERATIONS: &str = concat!(
    "\n\nconst OPTIONAL_REGISTRY: str = \"loaves.pub\"\n\n",
    "pub def rejects_registry(registry_id: Option[str]) -> bool:\n",
    "    return registry_id != None and registry_id != Some(OPTIONAL_REGISTRY)\n",
    "\n\npub model GroupMember:\n",
    "    pub group: str\n",
    "    pub member: str\n",
    "\n\npub def add_indexed_set(entry: GroupMember) -> None:\n",
    "    mut groups: Dict[str, set[str]] = {}\n",
    "    groups[entry.group] = set()\n",
    "    groups[entry.group].add(entry.member)\n",
    "\n\nmodel JoinFields:\n",
    "    values: list[str]\n",
    "\n\npub def join_retained_field(source: JoinFields) -> Option[str]:\n",
    "    return Some(\"; \".join(source.values))\n",
    "\n\npub def debug_retained_slice(values: list[int]) -> str:\n",
    "    return f\"{values:?}\"\n",
);

/// Compare the exact roster and requested effects of the stored protocol's normal library operations.
#[test]
fn stored_operations_declare_the_calls_they_lower() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let source = directory.join("src/lib.incn");
    std::fs::create_dir(directory.join("src"))?;
    std::fs::write(
        directory.join("loaf.toml"),
        concat!(
            "[project]\nname = \"stored_probe\"\nversion = \"0.1.0\"\n",
            "[dependencies]\ncallback_provider = { path = \"callback-provider\" }\n",
        ),
    )?;
    let provider = directory.join("callback-provider");
    std::fs::create_dir_all(provider.join("src"))?;
    std::fs::write(
        provider.join("loaf.toml"),
        "[project]\nname = \"callback_provider\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::write(provider.join("src/lib.incn"), stored_source::CALLBACK_PROVIDER)?;
    std::fs::write(&source, format!("{}{OVEN_OPERATIONS}", stored_source::SOURCE))?;
    std::fs::write(directory.join("src/path_probe.incn"), stored_source::PATH_PROBE)?;
    let description = crate::adapter::tests::describe_native_fixture(&source, "release")?;
    let bakery = match std::env::var_os("INCAN_BAKERY") {
        Some(configured) => std::path::PathBuf::from(configured),
        None => crate::adapter::tests::native_fixture_home()?.join("bakery"),
    };
    let (native, _staging) = crate::frontend::prepare_fixture_native(
        &source,
        &description,
        &directory.join("libstored_probe.rlib"),
        &bakery,
    )?;
    verify_body_externals(&native, "rejects_registry", &["incan_std_primitives::strings::str_eq"])?;
    verify_body_externals(&native, "join_retained_field", &["incan_native_runtime::join_text"])?;
    verify_body_externals(&native, "debug_retained_slice", &[])?;
    verify_body_externals(
        &native,
        "add_indexed_set",
        &[
            "incan_native_runtime::borrow_mut_dict_with_key_text",
            "incan_native_runtime::insert_set",
        ],
    )?;
    verify_stored_operations(&native)?;
    verify_body_externals(&native, "linked_inferred_shared_callback", &[])?;
    verify_body_externals(&native, "local_inferred_shared_callback", &[])?;
    verify_optional_callable(&native)?;
    verify_body_externals(
        &native,
        "has_entry",
        &["incan_std_primitives::collections::dict_get_with_key_text"],
    )?;
    for (name, method) in [
        ("nested_default", "incan_native_runtime::default_dict"),
        ("nested_optional", "incan_native_runtime::optional_dict"),
        ("nested_keys", "incan_native_runtime::keys_dict"),
        ("nested_values", "incan_native_runtime::values_dict"),
    ] {
        verify_body_externals(
            &native,
            name,
            &["incan_std_primitives::collections::dict_get_with_key_text", method],
        )?;
    }
    verify_body_externals(
        &native,
        "append_entries",
        &["incan_native_runtime::get_dict_with_key_text"],
    )?;
    verify_body_externals(
        &native,
        "read_frozen_name",
        &[
            "incan_native_runtime::frozen_dict_str_contains",
            "incan_native_runtime::frozen_dict_str_get",
        ],
    )?;
    verify_model_clone(&native, "list_indexed_fields")?;
    verify_model_clone(&native, "optional_path_argument")?;
    verify_body_externals(&native, "retain_workspace", &["core::clone::Clone::clone"])?;
    verify_body_externals(
        &native,
        "retained_json_objects",
        &["incan_std_primitives::collections::dict_get_with_key_text"],
    )?;
    verify_body_externals(
        &native,
        "measured_dictionary_entry",
        &["incan_native_runtime::length_list", "incan_native_runtime::get_list"],
    )?;
    verify_body_externals(
        &native,
        "nested_length",
        &["incan_native_runtime::get_list", "incan_native_runtime::length_list"],
    )?;
    verify_body_externals(
        &native,
        "checks_stage_membership",
        &[
            "core::convert::AsRef::as_ref",
            "incan_std_primitives::collections::list_contains",
        ],
    )?;
    verify_body_externals(&native, "remember_child", &["incan_native_runtime::append_list"])?;
    verify_body_externals(&native, "remembered_labels", &["incan_native_runtime::length_list"])?;
    verify_body_externals(&native, "remembered_slice", &["incan_native_runtime::slice_list_view"])?;
    verify_body_externals(&native, "default_label_queue", &[])?;
    verify_body_externals(&native, "combine_labels_from_cells", &[])?;
    verify_body_externals(&native, "display_carrier", &["incan_native_runtime::format_carrier"])?;
    verify_body_externals(&native, "display_path_text", &["incan_native_runtime::clone_text"])?;
    verify_body_externals(
        &native,
        "replace_frozen_text",
        &[
            "incan_native_runtime::format_frozen",
            "incan_native_runtime::replace_text",
        ],
    )?;
    verify_body_externals(&native, "square_root", &["std::primitive::f64::sqrt"])?;
    verify_body_externals(
        &native,
        "selected_function_default",
        &["incan_native_runtime::empty_dict"],
    )?;
    verify_body_externals(
        &native,
        "selected_method_default",
        &["incan_native_runtime::empty_list"],
    )
}

/// Demand one checked function and verify the exact native call paths it requested.
fn verify_body_externals(
    native: &CheckedNativeCompilation,
    name: &str,
    accessors: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let position = headers
        .iter()
        .position(|header| header.name.ends_with(name))
        .ok_or_else(|| format!("the native projection fixture has no declared function {name}"))?;
    let body = native.body_provider().claim(position, &declarations)?;
    for accessor in accessors {
        assert!(
            body.blocks.iter().any(|block| {
                matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                if matches!(&callee.kind, CalleeKind::External(path) | CalleeKind::Instantiated(path, ..)
                    if path == accessor))
            }),
            "{name} did not request {accessor}"
        );
    }
    Ok(())
}

/// Demand a checked body that needs to materialize an owned nominal from borrowed storage.
fn verify_model_clone(native: &CheckedNativeCompilation, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let position = headers
        .iter()
        .position(|header| header.name.ends_with(name))
        .ok_or_else(|| format!("the native copy fixture has no declared function {name}"))?;
    let body = native.body_provider().claim(position, &declarations)?;
    assert!(body.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::CloneModel(..)))
    }));
    Ok(())
}

/// Demand a constructor that moves a function pointer through an optional owning callable field.
fn verify_optional_callable(native: &CheckedNativeCompilation) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let position = headers
        .iter()
        .position(|header| header.name.ends_with("register_callback"))
        .ok_or("the optional callable fixture has no declared constructor caller")?;
    let body = native.body_provider().claim(position, &declarations)?;
    assert!(body.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::Planned(owner)
                if owner.starts_with("__incan_pointer_closure_") && declarations.function(owner).is_some()))
    }));
    Ok(())
}

/// Resolve each probe through its authored entry or its selected generic specialization.
fn verify_stored_operations(native: &CheckedNativeCompilation) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let mut selected_calls = Vec::new();
    let mut anchors = Vec::new();
    for (name, first_callback) in [
        ("walk_model", "begin_model"),
        ("restore_model", "begin_model"),
        ("walk_sequence", "begin_sequence"),
        ("restore_sequence", "begin_sequence"),
        ("walk_optional", "some"),
        ("restore_optional", "some"),
        ("walk_tuple", "begin_sequence"),
        ("restore_tuple", "begin_sequence"),
        ("walk_set", "begin_sequence"),
        ("restore_set", "begin_sequence"),
        ("walk_dictionary", "begin_dict"),
        ("restore_dictionary", "begin_dict"),
        ("walk_enum", "begin_variant"),
        ("restore_enum", "begin_variant"),
        ("walk_result", "begin_variant"),
        ("restore_result", "begin_variant"),
        ("walk_union", "member"),
        ("restore_union", "member"),
        ("walk_newtype", "integer"),
        ("restore_newtype", "integer"),
        ("walk_scalar", "bool"),
        ("restore_scalar", "bool"),
        ("walk_decimal", "decimal"),
        ("restore_decimal", "decimal"),
        ("walk_frozen", "begin_sequence"),
        ("walk_frozen_set", "begin_sequence"),
        ("walk_frozen_dict", "begin_dict"),
        ("walk_text", "str"),
        ("restore_text", "str"),
        ("walk_bytes", "bytes"),
        ("restore_bytes", "bytes"),
        ("walk_frozen_text", "str"),
        ("walk_frozen_bytes", "bytes"),
        ("report_shape", ""),
    ] {
        let root = headers
            .iter()
            .position(|header| header.name.ends_with(name))
            .ok_or_else(|| format!("{name} has no checked declaration"))?;
        let body = native.body_provider().claim(root, &declarations).map_err(|why| {
            let admitted = headers
                .iter()
                .filter(|header| authored_at(header.span.line, "field"))
                .map(|header| (&header.span, &header.return_type))
                .collect::<Vec<_>>();
            format!(
                "{name} ({} declared native effects, field callbacks {admitted:?}): {why}",
                headers[root].native_effects.len()
            )
        })?;
        let source = &headers[root].span.file;
        let specialization = body.blocks.iter().find_map(|block| {
            let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                return None;
            };
            let CalleeKind::Planned(owner) = &callee.kind else {
                return None;
            };
            headers.iter().position(|header| {
                &header.name == owner
                    && &header.span.file == source
                    && (authored_at(header.span.line, "visit_stored") || authored_at(header.span.line, "read_stored"))
            })
        });
        let (position, body) = if let Some(position) = specialization {
            (
                position,
                native
                    .body_provider()
                    .claim(position, &declarations)
                    .map_err(|why| format!("{name} specialization {}: {why}", headers[position].name))?,
            )
        } else {
            (root, body)
        };
        let mut selected = false;
        let mut targets = Vec::new();
        for block in &body.blocks {
            let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                continue;
            };
            match &callee.kind {
                CalleeKind::Planned(owner) => {
                    assert!(declarations.function(owner).is_some(), "{name} did not declare {owner}");
                    if let Some(header) = headers.iter().find(|header| &header.name == owner) {
                        targets.push((&header.name, &header.span));
                        if &header.span.file == source && authored_at(header.span.line, first_callback) {
                            selected = true;
                            anchors.push(callee.span.clone());
                        }
                    }
                }
                CalleeKind::ShapeMetadata(..) | CalleeKind::CloneModel(..) => {
                    assert!(
                        headers[position]
                            .native_effects
                            .iter()
                            .any(|declared| declared.kind == callee.kind),
                        "{name} did not declare the native effect requested at {:?}",
                        callee.span
                    );
                    selected |= first_callback.is_empty() && matches!(callee.kind, CalleeKind::ShapeMetadata(..));
                }
                CalleeKind::External(_) | CalleeKind::Instantiated(..) => selected_calls.push(callee.clone()),
                _ => {}
            }
        }
        assert!(selected, "{name} did not lower {first_callback:?} through {targets:?}");
    }
    verify_declared_externals(plan, &selected_calls, &anchors)
}

/// Resolve an emitted symbol by its checked declaration line rather than by a guessed mangling.
fn authored_at(line: i64, name: &str) -> bool {
    let Some(index) = line.checked_sub(1).and_then(|line| usize::try_from(line).ok()) else {
        return false;
    };
    stored_source::SOURCE.lines().nth(index).is_some_and(|line| {
        line.trim_start()
            .strip_prefix("def ")
            .and_then(|def| def.strip_prefix(name))
            .is_some_and(|rest| rest.starts_with(['(', '[']))
    })
}

/// A stored operation declares exactly the external equations requested by its emitted calls.
fn verify_declared_externals(
    plan: &Plan,
    calls: &[Callee],
    anchors: &[incan_mir_plan_native::SourceSpan],
) -> Result<(), Box<dyn std::error::Error>> {
    for declared in plan
        .externals
        .iter()
        .filter(|external| anchors.contains(&external.span))
    {
        let selected = calls.iter().any(|callee| {
            callee.span == declared.span
                && match &callee.kind {
                    CalleeKind::External(path) => &declared.path == path && declared.type_arguments.is_empty(),
                    CalleeKind::Instantiated(path, types) => {
                        &declared.path == path && &declared.type_arguments == types
                    }
                    _ => false,
                }
        });
        assert!(
            selected,
            "stored preparation declared an unused native call {declared:?}"
        );
    }
    Ok(())
}
