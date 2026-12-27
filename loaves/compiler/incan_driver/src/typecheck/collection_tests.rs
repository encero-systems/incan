//! How often a unit's check collects a module from its source instead of reading its interface.

use std::fs;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use crate::modules::collect_modules_detailed_with_session;
use crate::modules::source_surface_tests::unit;
use crate::session::{CompilationSession, RustFactsSetup};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The number of modules that each collection from source reads, in order.
struct Collections(Arc<Mutex<Vec<u64>>>);

/// The `dependencies` field of a span.
struct Dependencies(u64);

impl Visit for Dependencies {
    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "dependencies" {
            self.0 = value;
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

impl<S: tracing::Subscriber> Layer<S> for Collections {
    fn on_new_span(&self, attributes: &Attributes<'_>, _: &Id, _: Context<'_, S>) {
        if attributes.metadata().name() == "incan_frontend::import_dependency_interfaces" {
            let mut dependencies = Dependencies(0);
            attributes.record(&mut dependencies);
            if let Ok(mut collections) = self.0.lock() {
                collections.push(dependencies.0);
            }
        }
    }
}

/// Check the program whose modules are `sources`, with `main.incn` as its entry. Return the messages of its errors and
/// how many modules each collection from source read.
fn check(sources: &[(&str, &str)]) -> Result<(Vec<String>, Vec<u64>), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("src");
    fs::create_dir_all(&directory)?;
    for (name, source) in sources {
        fs::write(directory.join(name), source)?;
    }
    let unit = unit(root.path())?;
    let rust = RustFactsSetup {
        caches: Vec::new(),
        local_headers: None,
    };
    let session = CompilationSession::for_checked_metadata(&unit, &rust).map_err(|error| error.message)?;
    let modules =
        collect_modules_detailed_with_session(unit.source.clone(), &session).map_err(|error| error.render_human())?;
    let collections = Arc::new(Mutex::new(Vec::new()));
    let observer = tracing_subscriber::registry().with(Collections(Arc::clone(&collections)));
    let checked = tracing::subscriber::with_default(observer, || session.analyze_unit(&modules, None, &mut |_, _| {}));
    let errors = match checked {
        Ok(_) => Vec::new(),
        Err(failure) => failure
            .diagnostics
            .iter()
            .map(|error| error.error.message.clone())
            .collect(),
    };
    let collections = collections.lock().map_err(|error| error.to_string())?.clone();
    Ok((errors, collections))
}

/// The members of an import cycle are collected once, together. The check of each one reads the interfaces of the
/// others and of the modules outside the cycle.
#[test]
fn an_import_cycle_is_collected_once() -> TestResult {
    let (errors, collections) = check(&[
        (
            "main.incn",
            "from left import Left\n\ndef main() -> int:\n    return Left(value=1).value\n",
        ),
        (
            "left.incn",
            "from right import Right\nfrom base import Base\n\npub model Left:\n    pub value: int\n\npub def pair(right: Right, base: Base) -> int:\n    return right.value + base.value\n",
        ),
        (
            "right.incn",
            "from left import Left\nfrom base import Base\n\npub model Right:\n    pub value: int\n\npub def back(left: Left, base: Base) -> int:\n    return left.value + base.value\n",
        ),
        (
            "base.incn",
            "from deep import Deep\n\npub model Base:\n    pub value: int\n    pub deep: Deep\n",
        ),
        ("deep.incn", "pub model Deep:\n    pub value: int\n"),
    ])?;
    assert_eq!(errors, Vec::<String>::new());
    assert_eq!(collections, [2], "only the two members of the cycle");
    Ok(())
}

/// Only selected program entries are subject to the native entry ABI; imported `main` functions remain ordinary.
#[test]
fn selected_entry_signatures_match_the_native_abi() -> TestResult {
    for (signature, body) in [
        ("def main() -> str", "return \"text\""),
        ("def main() -> bool", "return True"),
        ("def main() -> Result[str, str]", "return Ok(\"text\")"),
        ("async def main() -> bool", "return True"),
        ("def main(value: int) -> None", "pass"),
        ("def main[T]() -> None", "pass"),
    ] {
        let source = format!("{signature}:\n    {body}\n");
        let (errors, _) = check(&[("main.incn", &source)])?;
        assert_eq!(errors.len(), 1, "{signature}: {errors:?}");
        assert!(
            errors[0].contains("return None, int, Result[None, E] or Result[int, E]"),
            "{errors:?}"
        );
    }
    for (signature, body) in [
        ("def main() -> int", "return 3"),
        ("def main() -> Result[int, str]", "return Ok(3)"),
        ("async def main() -> int", "return 3"),
        ("async def main() -> Result[int, str]", "return Ok(3)"),
    ] {
        let source = format!("{signature}:\n    {body}\n");
        let (errors, _) = check(&[("main.incn", &source)])?;
        assert!(errors.is_empty(), "{signature}: {errors:?}");
    }
    for (signature, body) in [
        ("def main() -> int", "return 4294967296"),
        ("async def main() -> Result[int, str]", "return Ok(-2147483649)"),
    ] {
        let source = format!("{signature}:\n    {body}\n");
        let (errors, _) = check(&[("main.incn", &source)])?;
        assert!(errors.iter().any(|error| error.contains("32-bit")), "{errors:?}");
    }
    let (errors, _) = check(&[
        (
            "main.incn",
            "from helper import main as text\n\ndef main() -> None:\n    println(text())\n",
        ),
        (
            "helper.incn",
            "pub def main() -> str:\n    return \"ordinary function\"\n",
        ),
    ])?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

/// A module with an error is collected once for all its readers, and only its own error is reported.
#[test]
fn a_module_with_an_error_is_collected_once() -> TestResult {
    let (errors, collections) = check(&[
        (
            "main.incn",
            "from first import one\nfrom second import two\n\ndef main() -> int:\n    return one().value + two().value\n",
        ),
        (
            "first.incn",
            "from base import Base\n\npub def one() -> Base:\n    return Base(value=1)\n",
        ),
        (
            "second.incn",
            "from base import Base\n\npub def two() -> Base:\n    return Base(value=2)\n",
        ),
        (
            "base.incn",
            "pub model Base:\n    pub value: int\n\npub def broken() -> int:\n    return \"text\"\n",
        ),
    ])?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(collections, [1], "only the module with the error");
    Ok(())
}
