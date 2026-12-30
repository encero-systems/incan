//! A named Callable that keeps its reusable view stays usable after native calls that own their callback.

use super::{RustItemKind, RustTraitBound, bir, callback_checker, callback_metadata, retained_callback_metadata};

/// Pass a Copy-capturing Callable and its alias to a thread-bound binder and to a binder its result keeps, in a body
/// whose written loan makes every access count. No pass takes the name, so later passes and calls stay valid.
pub(super) fn reusable_views_survive_native_passes() -> Result<(), Box<dyn std::error::Error>> {
    let mut threaded = callback_metadata("Fn", false);
    let RustItemKind::Function(signature) = &mut threaded.kind else {
        return Err("missing native signature".into());
    };
    signature.bounds.push(RustTraitBound {
        self_type: "F".into(),
        path: "core::marker::Send".into(),
        type_arguments: Vec::new(),
        associated_type_bindings: Vec::new(),
    });
    let mut kept = retained_callback_metadata()?;
    let RustItemKind::Function(signature) = &mut kept.kind else {
        return Err("missing kept native signature".into());
    };
    for bound in &mut signature.bounds {
        bound.path = "core::ops::Fn".into();
    }
    for (label, metadata) in [("thread-bound", threaded), ("kept", kept)] {
        for passes in [
            ["callback", "callback"],
            ["callback", "again"],
            ["again", "callback"],
            ["(callback)", "again"],
        ] {
            let [first, second] = passes;
            let source = format!(
                "from rust::callbacks import invoke\n\ndef call() -> int:\n    offset = 7\n    message = \"four\"\n    \
                 view: Borrowed[str] = message\n    before: Callable[() -> int] = () => offset + 1\n    \
                 callback: Callable[() -> int] = () => offset\n    after: Callable[() -> int] = () => offset + 2\n    \
                 again = callback\n    one = invoke({first})\n    two = invoke({second})\n    \
                 return len(view) + callback() + again() + before() + after()\n"
            );
            let (program, checker) = callback_checker(&source, metadata.clone())?;
            if !checker.errors.is_empty() {
                return Err(format!("{label}/{first}/{second}: {:?}", checker.errors).into());
            }
            crate::typechecker::body_check::records::verify_input_fixture_with_loaves(
                &source,
                "call",
                std::sync::Arc::clone(&checker.loaves),
            )?;
            let module = super::callback_body_ir(&program, checker);
            require_kept_names(&module).map_err(|error| format!("{label}/{first}/{second}: {error}"))?;
            super::super::borrowed_plans::lower_modules(&source, &[module])
                .map_err(|error| format!("{label}/{first}/{second}: {error}"))?;
        }
    }
    Ok(())
}

/// Require that neither native call moves the Callable that the body still calls.
fn require_kept_names(module: &bir::BodyIrModule) -> Result<(), Box<dyn std::error::Error>> {
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "call")
        .ok_or("missing caller")?;
    let mut passes = 0;
    for statement in &body.block.stmts {
        let bir::StatementKind::Call {
            callee: bir::Callee::Function(bir::CallableTarget::Named(target)),
            args,
            ..
        } = &statement.kind
        else {
            continue;
        };
        if target.name != "callbacks::invoke" {
            continue;
        }
        let Some(bir::ArgumentElement::One(bir::Operand::Place(read))) = args.first() else {
            return Err("missing callback argument".into());
        };
        if read.fact == bir::OwnershipFact::Move {
            return Err("a native pass took a Callable that the body still calls".into());
        }
        passes += 1;
    }
    if passes != 2 {
        return Err(format!("expected two native passes, found {passes}").into());
    }
    Ok(())
}
