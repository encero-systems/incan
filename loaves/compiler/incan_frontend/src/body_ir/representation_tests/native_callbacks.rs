//! Check every source callable form against retained native callback predicates before planning its call.

use super::{BodyIrContext, ProviderOperationCatalog, TypeChecker, bir};
use incan_lang::interop::{
    RustAssociatedTypeBinding, RustFunctionSig, RustItemKind, RustItemMetadata, RustMethodSig, RustParam,
    RustTraitBound, RustTypeInfo, RustVisibility,
};
use std::collections::BTreeMap;
use std::sync::Arc;

mod reusable_views;
mod thread_captures;

/// The exact native declaration of a generic callback, including Rust's anonymous `impl Trait` binder spelling.
fn callback_metadata(bound: &str, anonymous: bool) -> RustItemMetadata {
    let binder = if anonymous {
        format!("impl {bound}() -> R")
    } else {
        "F".into()
    };
    RustItemMetadata {
        canonical_path: "callbacks::invoke".into(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Function(RustFunctionSig {
            receiver_contract: None,
            type_params: vec!["R".into(), binder.clone()],
            bounds: vec![RustTraitBound {
                self_type: binder.clone(),
                path: format!("core::ops::{bound}"),
                type_arguments: vec!["()".into()],
                associated_type_bindings: vec![RustAssociatedTypeBinding {
                    name: "Output".into(),
                    value_path: "R".into(),
                }],
            }],
            params: vec![RustParam {
                name: Some("callback".into()),
                type_display: binder,
            }],
            return_type: "R".into(),
            is_async: false,
            is_unsafe: false,
        }),
    }
}

/// Source for a named function, bound method, empty or capturing closure, or a stored Callable of one result shape.
fn callback_source(form: &str, result: &str, value: &str) -> String {
    let (setup, callback) = match form {
        "function" => (String::new(), "step"),
        "method" => ("    reader = Reader(value=1)\n".into(), "reader.step"),
        "empty" => (String::new(), "(() => step())"),
        "capture" => (format!("    value: {result} = {value}\n"), "(() => value)"),
        "parameter" => (String::new(), "callback"),
        "field" => ("    holder = Holder(callback=step)\n".into(), "holder.callback"),
        "stored_capture" => (
            format!("    value: {result} = {value}\n    callback: Callable[() -> {result}] = () => value\n"),
            "callback",
        ),
        _ => (format!("    callback: Callable[() -> {result}] = step\n"), "callback"),
    };
    let parameter = if form == "parameter" {
        format!("callback: Callable[() -> {result}]")
    } else {
        String::new()
    };
    format!(
        "from rust::callbacks import invoke\n\ndef step() -> {result}:\n    return {value}\n\n\
         model Reader:\n    value: int\n\n    def step(self) -> {result}:\n        return {value}\n\n\
         model Holder:\n    callback: Callable[() -> {result}]\n\n\
         def call({parameter}) -> {result}:\n{setup}    return invoke({callback})\n"
    )
}

/// Retain checked facts and structured diagnostics for a source callback under one selected native predicate.
fn callback_checker(
    source: &str,
    metadata: RustItemMetadata,
) -> Result<(crate::ast::Program, TypeChecker), Box<dyn std::error::Error>> {
    callback_checker_with_facts(source, BTreeMap::from([("callbacks::invoke".into(), metadata)]))
}

/// Check a callback with the complete native surface its source actually reads.
fn callback_checker_with_facts(
    source: &str,
    native: BTreeMap<String, RustItemMetadata>,
) -> Result<(crate::ast::Program, TypeChecker), Box<dyn std::error::Error>> {
    // ---- Native declaration and standard Callable surface ----
    let directory = tempfile::tempdir()?;
    let prelude = crate::typechecker::diagnostic_test_support::callable_prelude(directory.path())?;
    let mut loaves = Arc::try_unwrap(prelude).map_err(|_| "shared callable prelude")?;
    loaves.add_rust_facts(&Default::default(), native);

    // ---- Source checking ----
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(loaves));
    if let Err(errors) = checker.check_test_program(&program) {
        checker.errors = errors;
    }
    Ok((program, checker))
}

/// Check a complete source module and retain its native callback storage for lowering.
fn callback_module(source: &str, metadata: RustItemMetadata) -> Result<bir::BodyIrModule, Box<dyn std::error::Error>> {
    let (program, checker) = callback_checker(source, metadata)?;
    if !checker.errors.is_empty() {
        return Err(format!("{:?}", checker.errors).into());
    }
    Ok(callback_body_ir(&program, checker))
}

/// Build native callback storage from the facts already checked by the fixture.
fn callback_body_ir(program: &crate::ast::Program, checker: TypeChecker) -> bir::BodyIrModule {
    // ---- Checked native storage ----
    let facts = checker.into_type_info();
    let providers = ProviderOperationCatalog::new();
    let context = BodyIrContext {
        modules: crate::body_ir::ContextModules::default(),
        provider_operations: &providers,
        registry_package: None,
        library_package: None,
        include_inline_tests: false,
        stored_callable_contracts: None,
    };
    crate::body_ir::build_body_ir_module(program, &[], &facts, &context)
}

/// The native generic argument must be the carrier actually passed, including a borrowed stored Callable.
fn native_callback_frame(plan: &incan_lowering::Plan) -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::{CalleeKind, OperandKind, Projection, TerminatorKind};
    let caller = plan
        .functions
        .iter()
        .find(|function| function.name == "call")
        .ok_or("missing caller")?;
    for block in &caller.blocks {
        let TerminatorKind::Call(callee, arguments, ..) = &block.terminator.kind else {
            continue;
        };
        let CalleeKind::Instantiated(path, types) = &callee.kind else {
            continue;
        };
        if path != "callbacks::invoke" {
            continue;
        }
        let [argument] = arguments.as_slice() else {
            return Err("missing native callback operand".into());
        };
        let (OperandKind::Copy(place) | OperandKind::Move(place)) = &argument.kind else {
            return Err("callback has no materialized storage".into());
        };
        if place.projection != Projection::Whole {
            return Err("callback carrier is not a whole local".into());
        }
        let local = usize::try_from(place.local)?;
        let actual = &caller.locals.get(local).ok_or("missing callback local")?.ty;
        if types.get(1) != Some(actual) {
            return Err(format!(
                "native callback is instantiated at {:?}, but passes {actual:?}",
                types.get(1)
            )
            .into());
        }
        return Ok(());
    }
    Err("missing instantiated native callback".into())
}

/// Every checked form retains a native declaration and lowers with Result, plain and unit results for all three
/// Rust invocation guarantees. Named and anonymous binders take the same path.
#[test]
fn rust_generic_callbacks_keep_every_checked_form() -> Result<(), Box<dyn std::error::Error>> {
    let mut failures = Vec::new();

    // ---- Repeatable source forms and result carriers ----
    for anonymous in [false, true] {
        for bound in ["FnOnce", "FnMut", "Fn"] {
            for (result, value) in [("Result[int, int]", "Ok(7)"), ("int", "7"), ("None", "None")] {
                for form in [
                    "function",
                    "method",
                    "empty",
                    "capture",
                    "stored",
                    "parameter",
                    "field",
                    "stored_capture",
                ] {
                    let source = callback_source(form, result, value);
                    let checked = callback_module(&source, callback_metadata(bound, anonymous));
                    let label = format!("{anonymous}/{bound}/{result}/{form}");
                    let module = match checked {
                        Ok(module) => module,
                        Err(error) => {
                            failures.push(format!("{label}: CHECK {error}"));
                            continue;
                        }
                    };
                    if !module
                        .loaf_callables
                        .iter()
                        .any(|call| call.item == "callbacks::invoke")
                    {
                        failures.push(format!("{label}: accepted without a retained native callee"));
                        continue;
                    }
                    match super::borrowed_plans::lower_modules(&source, &[module]) {
                        Err(error) => failures.push(format!("{label}: LOWER {error}")),
                        Ok(plan) => {
                            if let Err(error) = native_callback_frame(&plan) {
                                failures.push(format!("{label}: ABI {error}"));
                            }
                        }
                    }
                }
            }
        }
    }
    // ---- Mutable and consuming invocation guarantees ----
    for anonymous in [false, true] {
        for bound in ["FnOnce", "FnMut", "Fn"] {
            for (result, value) in [("Result[int, int]", "Ok(7)"), ("int", "7"), ("None", "None")] {
                for (form, setup, callback, consuming) in [
                    (
                        "consuming",
                        "    text = \"payload\"\n    callback = () => consume(text)\n",
                        "callback",
                        true,
                    ),
                    (
                        "consuming_inline",
                        "    text = \"payload\"\n",
                        "(() => consume(text))",
                        true,
                    ),
                    (
                        "mutable_method",
                        "    mut reader = Reader(value=1)\n",
                        "reader.step",
                        false,
                    ),
                ] {
                    let source = format!(
                        "from rust::callbacks import invoke\n\ndef consume(value: Owned[str]) -> {result}:\n    return {value}\n\n\
                         model Reader:\n    value: int\n    def step(mut self) -> {result}:\n        self.value += 1\n        return {value}\n\n\
                         def call() -> {result}:\n{setup}    return invoke({callback})\n"
                    );
                    let checked = callback_module(&source, callback_metadata(bound, anonymous));
                    let label = format!("{anonymous}/{bound}/{result}/{form}");
                    let accepted = bound == "FnOnce" || !consuming && bound == "FnMut";
                    match (accepted, checked) {
                        (false, Err(error))
                            if error.to_string().contains("repeatable Callable")
                                && error
                                    .to_string()
                                    .contains(if consuming { ".clone()" } else { "only reads" }) => {}
                        (false, _) => failures.push(format!("{label}: missing bound refusal and usable form")),
                        (true, Err(error)) => failures.push(format!("{label}: CHECK {error}")),
                        (true, Ok(module)) => {
                            if let Err(error) = super::borrowed_plans::lower_modules(&source, &[module]) {
                                failures.push(format!("{label}: LOWER {error}"));
                            }
                        }
                    }
                }
            }
        }
    }
    thread_captures::owned_thread_captures()?;
    consuming_callback_source_proofs()?;
    consuming_callback_transfers(&mut failures);
    if let Err(error) = consuming_capture_reinitialized_before_pass() {
        failures.push(format!("reinitialized capture: {error}"));
    }
    if let Err(error) = consuming_incan_callable_stays_refused() {
        failures.push(format!("Incan owned Callable: {error}"));
    }
    if let Err(error) = consuming_callback_dependencies() {
        failures.push(format!("consuming callback dependencies: {error}"));
    }
    if let Err(error) = retained_native_callback_keeps_checked_ownership() {
        failures.push(format!("retained callback ownership: {error}"));
    }
    if let Err(error) = reusable_views::reusable_views_survive_native_passes() {
        failures.push(format!("reusable callback views: {error}"));
    }
    if let Err(error) = consuming_native_callback_storage() {
        failures.push(format!("consuming native storage: {error}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// A retained native callback receives the owned view selected by checking, with no invented clone of a loan.
fn retained_native_callback_keeps_checked_ownership() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::callbacks import invoke\n\ndef call() -> int:\n    value = 7\n    callback = () => value\n    result = invoke(callback)\n    return result + callback()\n";
    let mut metadata = callback_metadata("Fn", false);
    let RustItemKind::Function(signature) = &mut metadata.kind else {
        return Err("missing signature".into());
    };
    signature.bounds.push(RustTraitBound {
        self_type: "F".into(),
        path: "core::marker::Send".into(),
        type_arguments: Vec::new(),
        associated_type_bindings: Vec::new(),
    });
    let module = callback_module(source, metadata)?;
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "call")
        .ok_or("missing caller")?;
    let mut fact = None;
    for statement in &body.block.stmts {
        let bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
            args,
            ..
        } = &statement.kind
        else {
            continue;
        };
        if target.name == "callbacks::invoke" {
            let Some(bir::ArgumentElement::One(bir::Operand::Place(read))) = args.first() else {
                return Err("missing callback argument".into());
            };
            fact = Some(read.fact);
        }
    }
    let plan = super::borrowed_plans::lower_modules(source, &[module])?;
    native_callback_frame(&plan)?;
    let fact = fact.ok_or("missing native callback ownership")?;
    assert!(
        matches!(
            fact,
            bir::OwnershipFact::Move | bir::OwnershipFact::Clone | bir::OwnershipFact::Copy
        ),
        "owned native callback received a borrowed view; lowering must not invent a copy"
    );
    Ok(())
}

/// A consuming callback takes its owned environment exactly once at the native input boundary.
fn consuming_callback_transfers(failures: &mut Vec<String>) {
    for (setup, callback) in [
        ("    callback = () => consume(text)\n", "callback"),
        ("", "(() => consume(text))"),
    ] {
        let source = format!(
            "from rust::callbacks import invoke\n\ndef consume(value: Owned[str]) -> int:\n    return len(value)\n\n\
             def call() -> int:\n    text = \"payload\"\n{setup}    result = invoke({callback})\n    print(text)\n    return result\n"
        );
        if let Err(error) = require_callback_transfer_diagnostic(
            &source,
            "text",
            if setup.is_empty() {
                "() => consume(text)"
            } else {
                callback
            },
        ) {
            failures.push(format!("capture after pass/{callback}: {error}"));
        }
    }
    let source = "from rust::callbacks import invoke\n\ndef consume(value: Owned[str]) -> int:\n    return len(value)\n\ndef call() -> int:\n    text = \"payload\"\n    callback = () => consume(text)\n    result = invoke(callback)\n    return callback() + result\n";
    if let Err(error) = require_callback_transfer_diagnostic(source, "callback", "callback") {
        failures.push(format!("environment after pass: {error}"));
    }
}

/// The ordinary use-after-transfer diagnostic names the captured place and the input that passed it on.
fn require_callback_transfer_diagnostic(
    source: &str,
    name: &str,
    passed: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (_, checker) = callback_checker(source, callback_metadata("FnOnce", false))?;
    let used = if name == "callback" { "callback()" } else { name };
    if checker.errors.iter().any(|error| {
        error.stable_code() == Some("INCAN-T0126")
            && error.message.contains("may already have been moved")
            && error.hints().iter().any(|hint| hint.contains(".clone()"))
            && source.get(error.span.start..error.span.end) == Some(used)
            && error.related_spans().iter().any(|related| {
                related.label.contains("ownership transferred here")
                    && source.get(related.span.start..related.span.end) == Some(passed)
            })
            && error.related_spans().iter().any(|related| related.label.contains(name))
    }) {
        crate::typechecker::body_check::records::verify_input_fixture_with_loaves(
            source,
            "call",
            Arc::clone(&checker.loaves),
        )?;
        return Ok(());
    }
    Err(format!("missing transfer diagnostic for {name}: {:?}", checker.errors).into())
}

/// Owned callback inputs retain reader loans through later arguments and through their declared returned holder.
fn consuming_callback_dependencies() -> Result<(), Box<dyn std::error::Error>> {
    let mut failures = Vec::new();
    for inline in [false, true] {
        for (retained, accepted, tail) in [
            (
                false,
                true,
                "    result = invoke(CALLBACK, 0)\n    replace(reader)\n    return result\n",
            ),
            (false, false, "    return invoke(CALLBACK, replace(reader))\n"),
            (
                true,
                false,
                "    held = invoke(CALLBACK)\n    replace(reader)\n    return held()\n",
            ),
            (
                true,
                true,
                "    held = invoke(CALLBACK)\n    result = held()\n    replace(reader)\n    return result\n",
            ),
        ] {
            if let Err(error) = consuming_callback_dependency_row(retained, accepted, tail, inline) {
                failures.push(format!("{retained}/{inline}/{tail}: {error}"));
            }
        }
    }
    // An environment with no loans remains independent when the native signature returns that same binder.
    let source = "from rust::callbacks import invoke\n\ndef call() -> int:\n    callback = () => 7\n    held = invoke(callback)\n    return held()\n";
    let module = callback_module(source, retained_callback_metadata()?)?;
    super::borrowed_plans::lower_modules(source, &[module])?;
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n").into())
    }
}

/// Keep the exact native binder in the result rather than inferring a loan from substituted function types.
fn retained_callback_metadata() -> Result<RustItemMetadata, Box<dyn std::error::Error>> {
    let mut metadata = callback_metadata("FnOnce", false);
    let RustItemKind::Function(signature) = &mut metadata.kind else {
        return Err("missing callback signature".into());
    };
    signature.return_type = "F".into();
    Ok(metadata)
}

/// Check one environment lifetime and authenticate the same conflicts after restoring its stored ownership rows.
fn consuming_callback_dependency_row(
    retained: bool,
    accepted: bool,
    tail: &str,
    inline: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let prefix = "from rust::callbacks import invoke\n\nclass Reader:\n    pub value: str\n\ndef consume(value: Owned[str]) -> int:\n    return len(value)\n\ndef replace(mut reader: BorrowedMut[Reader]) -> int:\n    reader.value = \"changed\"\n    return 0\n\n";
    let closure = "() => consume(text) + len(view)";
    let setup = if inline {
        String::new()
    } else {
        format!("    callback = {closure}\n")
    };
    let callback = if inline {
        format!("({closure})")
    } else {
        "callback".into()
    };
    let tail = tail.replace("CALLBACK", &callback);
    let source = format!(
        "{prefix}def call(mut reader: Reader) -> int:\n    text = \"payload\"\n    let view: Borrowed[str] = reader.value\n{setup}{tail}"
    );
    let mut metadata = if retained {
        retained_callback_metadata()?
    } else {
        callback_metadata("FnOnce", false)
    };
    let RustItemKind::Function(signature) = &mut metadata.kind else {
        return Err("missing callback signature".into());
    };
    if !retained {
        signature.params.push(RustParam {
            name: Some("later".into()),
            type_display: "i64".into(),
        });
    }
    let (program, checker) = callback_checker(&source, metadata)?;
    crate::typechecker::body_check::records::verify_input_fixture_with_loaves(
        &source,
        "call",
        Arc::clone(&checker.loaves),
    )?;
    if !accepted {
        return if checker.errors.iter().any(|error| {
            error.stable_code() == Some("INCAN-T0126") && error.message.contains("conflicts with a live borrow")
        }) {
            Ok(())
        } else {
            Err(format!("missing retained-reader conflict: {:?}", checker.errors).into())
        };
    }
    if !checker.errors.is_empty() {
        return Err(format!("{:?}", checker.errors).into());
    }
    let owner = checker
        .type_info
        .declarations
        .function_bindings_by_span
        .values()
        .filter_map(|binding| binding.identity.as_ref())
        .find(|owner| owner.declaration_name == "call")
        .ok_or("missing caller flow")?;
    if checker.type_info.checked_input_body(owner)?.is_none() {
        return Err("owned callback has no executable source proof".into());
    }
    let module = callback_body_ir(&program, checker);
    super::borrowed_plans::lower_modules(&source, &[module])?;
    Ok(())
}

/// Owning a Callable does not grant a consuming invocation guarantee to an Incan parameter.
fn consuming_incan_callable_stays_refused() -> Result<(), Box<dyn std::error::Error>> {
    for callback in ["callback", "(() => consume(text))"] {
        let source = format!(
            "def consume(value: Owned[str]) -> int:\n    return len(value)\n\ndef invoke(callback: Owned[Callable[() -> int]]) -> int:\n    return callback()\n\ndef call() -> int:\n    text = \"payload\"\n    callback = () => consume(text)\n    return invoke({callback})\n"
        );
        let (_, checker) = callback_checker(&source, callback_metadata("FnOnce", false))?;
        if !checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123"))
        {
            return Err(format!("missing consuming Callable refusal: {:?}", checker.errors).into());
        }
    }
    Ok(())
}

/// Passing the environment cannot transfer a fresh replacement of the outer capture's former storage.
fn consuming_capture_reinitialized_before_pass() -> Result<(), Box<dyn std::error::Error>> {
    let source = "from rust::callbacks import invoke\n\ndef consume(value: Owned[str]) -> int:\n    return len(value)\n\ndef call() -> int:\n    mut text = \"payload\"\n    callback = () => consume(text)\n    text = \"replacement\"\n    result = invoke(callback)\n    print(text)\n    return result\n";
    let module = callback_module(source, callback_metadata("FnOnce", false))?;
    super::borrowed_plans::lower_modules(source, &[module])?;
    Ok(())
}

/// A consuming native callback retains an exact source proof before and after ownership-record replay.
fn consuming_callback_source_proofs() -> Result<(), Box<dyn std::error::Error>> {
    for (setup, callback) in [
        ("    callback = () => consume(text)\n", "callback"),
        ("", "(() => consume(text))"),
    ] {
        let source = format!(
            r#"from rust::callbacks import invoke, Token

def consume(value: Owned[str]) -> int:
    return len(value)

def call() -> int:
    text = "payload"
{setup}    empty = () => 3
    empty_result = invoke(empty)
    number = 7
    scalar = () => number
    scalar_result = invoke(scalar)
    assert number == 7
    token = Token.new()
    result = invoke({callback})
    return token.finish() + result + empty_result + scalar_result
"#
        );
        let mut metadata = callback_metadata("FnOnce", false);
        let RustItemKind::Function(signature) = &mut metadata.kind else {
            return Err("missing native signature".into());
        };
        signature.bounds.push(RustTraitBound {
            self_type: "F".into(),
            path: "core::marker::Send".into(),
            type_arguments: Vec::new(),
            associated_type_bindings: Vec::new(),
        });
        let (program, checker) = callback_checker_with_facts(
            &source,
            BTreeMap::from([
                ("callbacks::invoke".into(), metadata),
                ("callbacks::Token".into(), owned_receiver_metadata()),
            ]),
        )?;
        assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
        for declaration in &program.declarations {
            let crate::ast::Declaration::Function(function) = &declaration.node else {
                continue;
            };
            let owner = checker
                .type_info
                .declarations
                .function_bindings_by_span
                .get(&declaration.span)
                .and_then(|binding| binding.identity.as_ref())
                .ok_or("missing source owner")?;
            checker.type_info.executable_function_input(owner, function)?;
        }
        crate::typechecker::body_check::records::verify_input_fixture_with_loaves(
            &source,
            "call",
            Arc::clone(&checker.loaves),
        )?;
    }
    Ok(())
}

/// A native owner constructed locally and consumed by its method, as a thread handle is by `join`.
fn owned_receiver_metadata() -> RustItemMetadata {
    let method = |name: &str, receiver: bool, result: &str| RustMethodSig {
        name: name.into(),
        impl_type_params: Vec::new(),
        impl_self_type: Some("callbacks::Token".into()),
        signature: RustFunctionSig {
            receiver_contract: None,
            type_params: Vec::new(),
            bounds: Vec::new(),
            params: if receiver {
                vec![RustParam {
                    name: Some("self".into()),
                    type_display: "Self".into(),
                }]
            } else {
                Vec::new()
            },
            return_type: result.into(),
            is_async: false,
            is_unsafe: false,
        },
    };
    RustItemMetadata {
        canonical_path: "callbacks::Token".into(),
        definition_path: None,
        visibility: RustVisibility::Public,
        kind: RustItemKind::Type(RustTypeInfo {
            methods: vec![method("new", false, "callbacks::Token"), method("finish", true, "i64")],
            ..RustTypeInfo::default()
        }),
    }
}

/// Consuming environments retain their native auto traits through construction and generic projection.
fn consuming_native_callback_storage() -> Result<(), Box<dyn std::error::Error>> {
    for anonymous in [false, true] {
        for (send, sync) in [(false, false), (true, false), (false, true), (true, true)] {
            for (setup, callback) in [
                ("    callback = () => consume(text)\n", "callback"),
                ("", "(() => consume(text))"),
            ] {
                let source = format!(
                    "from rust::callbacks import invoke\n\ndef consume(value: Owned[str]) -> int:\n    return len(value)\n\n\
                     def call() -> int:\n    text = \"payload\"\n{setup}    return invoke({callback})\n"
                );
                let mut metadata = callback_metadata("FnOnce", anonymous);
                let RustItemKind::Function(signature) = &mut metadata.kind else {
                    return Err("missing callback signature".into());
                };
                for (required, path) in [(send, "Send"), (sync, "Sync")] {
                    if required {
                        signature.bounds.push(RustTraitBound {
                            self_type: signature.type_params[1].clone(),
                            path: format!("core::marker::{path}"),
                            type_arguments: Vec::new(),
                            associated_type_bindings: Vec::new(),
                        });
                    }
                }
                let module = callback_module(&source, metadata)?;
                let plan = super::borrowed_plans::lower_modules(&source, &[module])?;
                native_callback_frame(&plan)?;
                if send || sync {
                    let native = plan
                        .externals
                        .iter()
                        .find(|item| item.path == "callbacks::invoke")
                        .ok_or("missing consuming native declaration")?;
                    let expected = incan_mir_plan_native::PlanType::NativeClosureOnce(
                        vec![incan_mir_plan_native::PlanType::Int],
                        send,
                        sync,
                    );
                    assert_eq!(native.type_arguments.get(1), Some(&expected));
                    assert_eq!(native.parameters.first(), Some(&expected));
                    assert!(plan.functions.iter().any(|frame| frame.return_type == expected));
                }
            }
        }
    }
    Ok(())
}
