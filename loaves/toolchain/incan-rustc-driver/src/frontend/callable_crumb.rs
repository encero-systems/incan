//! Incan owns the callable product schema and checker rows. The Rust frontend owns checked declarations and Body IR.

use super::namespace_crumb::{to_atom, to_cell};
use incan_frontend::declaration_interface::{CallableBodyProducts, CallableCheckerRows, CallableRowFamily};
use incan_semantics_core::CompilerNodeId;
use internal_models::CheckedFamily;

/// A producer must fit the same bounded inventory that a stored-input reader can admit.
pub(super) const MAX_INVENTORY_BYTES: usize = 64 * 1024 * 1024;

struct CheckerRows;

impl CallableCheckerRows for CheckerRows {
    /// Encode a producer's accepted checker fields through the schema-owned family.
    fn write(&self, family: CallableRowFamily, fields: &internal_models::CheckerFields) -> Result<Vec<u8>, String> {
        internal_models::from_checker_fields(fields, checked_family(family))
            .and_then(|record| internal_models::encode_record(&record))
            .map_err(|error| format!("callable checker row: {error:?}"))
    }
    /// Admit the exact owner/profile/family before exposing checker fields from an incoming record.
    fn read(
        &self,
        family: CallableRowFamily,
        value: &[u8],
        owner: &str,
    ) -> Result<internal_models::CheckerFields, String> {
        let record = internal_models::decode_owned_record(
            &value.to_vec(),
            &incan_frontend::checker_records::GRAPH_BODY_RECORD_PROFILE.to_owned(),
            &owner.to_owned(),
        )
        .map_err(|error| format!("invalid callable checker row: {error:?}"))?;
        if record.family != checked_family(family) {
            return Err("callable checker row has a different family".into());
        }
        internal_models::callable_checker_fields(&record)
            .map_err(|error| format!("invalid callable checker fields: {error:?}"))
    }
}

#[cfg(test)]
thread_local! {
    static DECODE_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count private inventory reads on this test thread, including a writer that unnecessarily reads its own output.
#[cfg(test)]
fn decode_attempts() -> usize {
    DECODE_ATTEMPTS.with(std::cell::Cell::get)
}

/// Name the schema-owned family of one callable checker row family.
fn checked_family(family: CallableRowFamily) -> CheckedFamily {
    match family {
        CallableRowFamily::Declaration => CheckedFamily::Declaration,
        CallableRowFamily::Local => CheckedFamily::Local,
        CallableRowFamily::Final => CheckedFamily::Final,
    }
}

/// Encode the callable products of `module` from `source` as the inventory `decode` admits, with their checker rows
/// written through Incan's record schema.
pub(super) fn encode(
    products: &CallableBodyProducts,
    module: &CompilerNodeId,
    source: &str,
) -> Result<Vec<u8>, String> {
    let bytes =
        internal_models::encode_callable_inventory(&to_atom(products.crumb_fields(module, source, &CheckerRows)?))?;
    check_inventory_size(bytes.len())?;
    Ok(bytes)
}

/// Enforce one size contract before either publishing a producer inventory or admitting stored bytes.
fn check_inventory_size(length: usize) -> Result<(), String> {
    if length > MAX_INVENTORY_BYTES {
        return Err("callable inventory exceeds its byte limit".into());
    }
    Ok(())
}

/// Admit a bounded callable inventory against the selected module and source.
pub(super) fn decode(bytes: &[u8], module: &CompilerNodeId, source: &str) -> Result<CallableBodyProducts, String> {
    check_inventory_size(bytes.len())?;
    #[cfg(test)]
    DECODE_ATTEMPTS.with(|count| count.set(count.get() + 1));
    let root = to_cell(internal_models::decode_callable_inventory(&bytes.to_vec())?)?;
    Ok(CallableBodyProducts::from_crumb_fields(
        root,
        module,
        source,
        &CheckerRows,
    )?)
}

#[cfg(test)]
mod tests {
    use super::{CallableBodyProducts, CompilerNodeId, decode, encode};
    use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
    use incan_frontend::{lexer, parser, typechecker::TypeChecker};

    /// Preserve exact producer bytes without a second body admission, while untrusted reads keep their controls.
    #[test]
    fn checked_callable_crumb_keeps_independent_owners_across_an_edit() -> Result<(), Box<dyn std::error::Error>> {
        assert!(super::check_inventory_size(super::MAX_INVENTORY_BYTES).is_ok());
        assert!(super::check_inventory_size(super::MAX_INVENTORY_BYTES + 1).is_err());
        let source = "def first(x: int) -> int:\n    return x * 2\n\ndef second(x: int) -> int:\n    return x + 3\n\n";
        let parse = |text: &str| {
            let tokens = lexer::lex(text).map_err(|errors| format!("{errors:?}"))?;
            parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
        };
        let package = "fixture";
        let modules = ["lib".to_owned()];
        let path = "src/lib.incn";
        let program = parse(source)?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(modules.to_vec()));
        checker.set_current_package_identity(Some(package.to_owned()));
        checker
            .check_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let providers = ProviderOperationCatalog::new();
        let body = build_body_ir_module(
            &program,
            &modules,
            checker.type_info(),
            &BodyIrContext {
                modules: ContextModules::default(),
                provider_operations: &providers,
                registry_package: None,
                library_package: Some(package),
                include_inline_tests: false,
                stored_callable_contracts: None,
            },
        );
        let products = CallableBodyProducts::from_checked(&program, source, &checker, &body)?;
        let encoded = encode(&products, &body.module_id, path)?;
        assert!(encoded.starts_with(b"CRMB"));
        let restored = decode(&encoded, &body.module_id, path)?;
        assert_eq!(restored.native_inputs()?, products.native_inputs()?);
        assert_eq!(encode(&restored, &body.module_id, path)?, encoded);
        let directory = tempfile::tempdir()?;
        let output = directory.path().join("producer.incnitems");
        let before = super::decode_attempts();
        super::super::callable_products::verify_producer_publication(&output, products.clone(), &body.module_id, path)?;
        assert_eq!(
            super::decode_attempts(),
            before,
            "fresh publication must not readmit its two body fingerprints"
        );
        assert_eq!(
            std::fs::read(output)?,
            encoded,
            "publication must preserve the exact existing wire bytes"
        );
        assert_eq!(restored.select(&program, source, package, &modules)?.len(), 2);
        let edited = source.replace("x * 2", "x * 7");
        assert_eq!(restored.select(&parse(&edited)?, &edited, package, &modules)?.len(), 1);
        assert!(decode(&encoded, &body.module_id, "src/other.incn").is_err());
        assert!(decode(&encoded, &CompilerNodeId::module("foreign"), path).is_err());
        assert!(decode(b"obsolete callable payload", &body.module_id, path).is_err());
        let mut damaged = encoded;
        if let Some(last) = damaged.last_mut() {
            *last ^= 1;
        }
        assert!(decode(&damaged, &body.module_id, path).is_err());
        Ok(())
    }
}
