//! Native thread storage uses the same capture transfers as checked source ownership.

use super::{RustItemKind, RustTraitBound, bir, callback_checker, callback_metadata, callback_module};

/// Check owned environments, explicit copies, moved-value controls and truly borrowed captures at native binders.
pub(super) fn owned_thread_captures() -> Result<(), Box<dyn std::error::Error>> {
    for marker in ["Send", "Sync"] {
        for bound in ["Fn", "FnMut", "FnOnce"] {
            for named in [false, true] {
                let mut metadata = callback_metadata(bound, false);
                let RustItemKind::Function(signature) = &mut metadata.kind else {
                    return Err("missing native signature".into());
                };
                signature.bounds.push(RustTraitBound {
                    self_type: "F".into(),
                    path: format!("core::marker::{marker}"),
                    type_arguments: Vec::new(),
                    associated_type_bindings: Vec::new(),
                });
                for (setup, tail, accepted) in [
                    (
                        "    text = original.clone()\n",
                        "    return result + len(original)\n",
                        true,
                    ),
                    ("    text = \"payload\"\n", "    return result\n", true),
                    ("    text: Owned[str] = \"payload\"\n", "    return result\n", true),
                    ("    text = \"payload\"\n", "    return result + len(text)\n", false),
                ] {
                    let closure = "() => len(text) + len(owned_identity.value)";
                    let binding = if named {
                        format!("    callback = {closure}\n")
                    } else {
                        String::new()
                    };
                    let callback = if named {
                        "callback".into()
                    } else {
                        format!("({closure})")
                    };
                    let source = format!(
                        "from rust::callbacks import invoke\n\nmodel Identity:\n    value: str\n\ndef call() -> int:\n    identity = Identity(value=\"owner\")\n    owned_identity = Identity(value=identity.value.clone())\n    original = \"payload\"\n{setup}{binding}    result = invoke({callback})\n    print(identity.value)\n{tail}"
                    );
                    let (program, checker) = callback_checker(&source, metadata.clone())?;
                    crate::typechecker::body_check::records::verify_input_fixture_with_loaves(
                        &source,
                        "call",
                        std::sync::Arc::clone(&checker.loaves),
                    )?;
                    if accepted {
                        if !checker.errors.is_empty() {
                            return Err(format!("{marker}/{bound}/{named}: {:?}", checker.errors).into());
                        }
                        let module = super::callback_body_ir(&program, checker);
                        super::super::borrowed_plans::lower_modules(&source, &[module])?;
                    } else if !checker.errors.iter().any(|error| {
                        error.stable_code() == Some("INCAN-T0126")
                            && error.message.contains("may already have been moved")
                            && source.get(error.span.start..error.span.end) == Some("text")
                            && error.hints().iter().any(|hint| hint.contains(".clone()"))
                    }) {
                        return Err(format!("missing moved capture refusal: {source}\n{:?}", checker.errors).into());
                    }
                }
                let borrowed = "from rust::callbacks import invoke\n\ndef call(text: Borrowed[str]) -> int:\n    return invoke(() => len(text))\n";
                let (_, checker) = callback_checker(borrowed, metadata)?;
                if !checker.errors.iter().any(|error| {
                    error.message.contains("text")
                        && error.message.contains("of type")
                        && error.message.contains("Borrowed[")
                        && error.message.contains(marker)
                        && error.hints().len() == 1
                        && error.hints()[0].contains(".clone()")
                        && error.hints()[0].contains("before")
                }) {
                    return Err(format!("missing borrowed capture type or clone remedy: {:?}", checker.errors).into());
                }
            }
        }
    }

    // ---- Nominal owners and receiver boundaries ----
    observed_thread_captures()?;

    // ---- Consuming captures and call-scoped loans ----
    // A native call-once contract accepts a capture consumed by a constructor, as in the lock-retirement test.
    let source = "from rust::callbacks import invoke\n\nmodel Claim:\n    value: str\n\ndef call() -> Claim:\n    path = \"claim\"\n    return invoke(() => Claim(value=path))\n";
    let module = callback_module(source, callback_metadata("FnOnce", false))?;
    super::super::borrowed_plans::lower_modules(source, &[module])?;
    // A native owner used only in the call's scope can still borrow a duckborrowed input without thread bounds.
    let source = "from rust::callbacks import invoke\n\ndef call(text: str) -> int:\n    held = invoke(() => len(text))\n    return held()\n";
    let mut metadata = callback_metadata("Fn", false);
    let RustItemKind::Function(signature) = &mut metadata.kind else {
        return Err("missing retained callback signature".into());
    };
    signature.return_type = "F".into();
    let module = callback_module(source, metadata)?;
    super::super::borrowed_plans::lower_modules(source, &[module])?;
    Ok(())
}

/// Compare fresh, cloned and propagated nominal owners before a callback's ordinary source call observes them.
fn observed_thread_captures() -> Result<(), Box<dyn std::error::Error>> {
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

    // ---- Fresh, propagated and cloned owners ----
    for kind in ["model", "class"] {
        for construction in ["Identity(value=\"owner\")", "identity()?", "identity()?.clone()"] {
            let source = format!(
                "from rust::callbacks import invoke\n\n{kind} Identity:\n    pub value: str\n\n    pub def clone(self) -> Identity:\n        return Identity(value=self.value.clone())\n\ndef identity() -> Result[Identity, str]:\n    return Ok(Identity(value=\"owner\"))\n\ndef read(value: Identity, notes: list[str]) -> int:\n    return len(value.value) + len(notes)\n\ndef call() -> Result[int, str]:\n    listener = {construction}\n    result = invoke(() => read(listener, [\"\", \"refused\"]))\n    return Ok(result)\n"
            );
            let module = callback_module(&source, metadata.clone())?;
            let moved_capture = module.bodies.iter().filter(|body| body.name == "call").any(|body| {
                body.block.stmts.iter().any(|statement| {
                    matches!(&statement.kind,
                        bir::StatementKind::Assign {
                            rvalue: bir::Rvalue::Closure { captured_operands, .. }, ..
                        } if captured_operands.len() == 1 && matches!(&captured_operands[0],
                            bir::Operand::Place(read) if read.fact == bir::OwnershipFact::Move))
                })
            });
            if !moved_capture {
                return Err(format!("{kind}/{construction}: capture did not move at construction").into());
            }
            super::super::borrowed_plans::lower_modules(&source, &[module])
                .map_err(|error| format!("{kind}/{construction}: {error}"))?;
        }
    }

    // ---- Shared and exclusive receiver loans ----
    for source in [
        "from rust::callbacks import invoke\n\nmodel Reader:\n    value: str\n\n    def call(self) -> int:\n        return invoke(() => len(self.value))\n",
        "from rust::callbacks import invoke\n\nmodel Reader:\n    value: str\n\n    def call(mut self) -> int:\n        return invoke(() => len(self.value))\n",
    ] {
        let (_, checker) = callback_checker(source, metadata.clone())?;
        let targeted = checker.errors.iter().any(|error| {
            error.notes().iter().any(|note| {
                note.contains("Callable capture '") && note.contains(".clone() before constructing the Callable")
            })
        });
        if !targeted {
            return Err(format!("missing borrowed receiver capture remedy: {:?}", checker.errors).into());
        }
    }
    Ok(())
}
