//! Existing runtime replay coverage also exercises every stored output position and typed helper recovery.

use std::path::Path;

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};
use incan_vocab::{DesugarTarget, VOCAB_SYNTAX_VERSION};
use serde_json::{Value, json};

use super::{decode, encode, path, read};
use crate::ast;
use crate::vocab_desugar_pass::runtime::{Pending, Provider, validate_reply};

/// The public expression record; omitted locations intentionally exercise inherited-span normalization.
fn expression(kind: Value) -> Value {
    json!({"kind": kind})
}

/// Retain the request identity in the same owner the production cache reader borrows.
fn pending(root: &Path, digest: &str, target: DesugarTarget) -> Pending {
    Pending {
        provider: Provider {
            name: "fixture".into(),
            identity: "unit".into(),
            syntax_version: VOCAB_SYNTAX_VERSION,
            path: root.join("unused"),
            target,
        },
        request: json!({}),
        span: ast::Span::new(1, 8),
        digest: digest.into(),
    }
}

/// Check every stored output position; host-admitted forms also cross the normal expansion validator.
pub(in crate::vocab_desugar_pass::runtime) fn check_contract(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let identity = CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "fixture".into(),
            module_path: vec!["helpers".into()],
        },
        declaration_name: "helper".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(13, 20),
    };
    let helper = expression(json!({"Helper": serde_json::to_vec(&identity)?}));
    let one = expression(json!({"Int": 1}));
    let path_value = expression(json!({"Path": ["values"]}));
    let list = expression(json!({"List": [
        expression(json!("NoneLiteral")), expression(json!({"Bool": true})),
        expression(json!({"Float": -0.5})), expression(json!({"Str": "prose"})),
        expression(json!({"Tuple": [one.clone()]})), expression(json!({"Dict": [[one.clone(), one.clone()]]})),
        expression(json!({"Call": [helper, one.clone()]})),
        expression(json!({"Attribute": [[path_value.clone()], "name"]})),
        expression(json!({"Index": [path_value.clone(), one.clone()]})),
        expression(json!({"Binary": ["+", [one.clone(), one.clone()]]})),
        expression(json!({"Unary": ["-", [one.clone()]]})),
    ]}));
    let ty = json!({"name": "int", "arguments": []});
    let statements = json!([
        {"kind": "Pass"}, {"kind": {"Expr": one.clone()}}, {"kind": {"Return": one.clone()}},
        {"kind": {"Return": null}},
        {"kind": {"Assign": ["value", one.clone()]}}, {"kind": {"Let": ["value", false, one.clone()]}},
        {"kind": {"If": [expression(json!({"Bool": true})), [], []]}},
        {"kind": {"While": [expression(json!({"Bool": false})), []]}},
        {"kind": {"For": ["value", path_value, []]}}, {"kind": {"Unsafe": []}},
    ]);
    let declarations = json!([
        {"name": "function", "is_public": true, "kind": {"Function": [
            [{"name": "value", "param_type": ty.clone(), "default_value": one.clone()}], ty.clone(), []
        ]}},
        {"name": "record", "is_public": true, "kind": {"Model": [
            {"name": "value", "field_type": ty, "default_value": one.clone()}
        ]}},
        {"name": "constant", "is_public": false, "kind": {"Const": [null, one]}},
    ]);
    for (index, target, output) in [
        (0, DesugarTarget::Expression, json!({"Expression": list})),
        (1, DesugarTarget::Statements, json!({"Statements": statements})),
        (2, DesugarTarget::Declarations, json!({"Declarations": declarations})),
    ] {
        let digest = format!("cache-shape-{index}");
        let anchor = ast::Span::new(1, 8);
        let request = pending(root, &digest, target);
        let reply = json!({"Ok": {"schema_version": VOCAB_SYNTAX_VERSION, "output": output}});
        let computed =
            validate_reply(&request.provider, &reply, anchor, &digest).map_err(|error| error.into_error())?;
        let bytes = encode(&digest, reply, anchor)?;
        assert!(bytes.starts_with(b"CRMB"), "only a concrete Crumb model is retained");
        assert!(
            decode(&pending(root, "another-request", target), bytes.clone()).is_err(),
            "the request binding is checked"
        );
        std::fs::write(path(root, &digest), bytes)?;
        let cached = read(root, &request)?;
        let restored =
            validate_reply(&request.provider, &cached, anchor, &digest).map_err(|error| error.into_error())?;
        assert_eq!(
            format!("{computed:#?}"),
            format!("{restored:#?}"),
            "cache reuse preserves syntax, positions and helpers"
        );
        assert!(!root.join(format!("{digest}.json")).exists());
    }
    check_typed_binding(root)?;
    let mut opaque = expression(json!({"Helper": serde_json::to_vec(&identity)?}));
    let mut restoration = super::Restoration {
        ordinal: 0,
        helpers: Vec::new().into_iter().peekable(),
    };
    assert!(
        restoration.walk(&mut opaque).is_err(),
        "only the admitted helper table can restore helper tokens"
    );
    let mut reversed = super::cache_identity::capture(identity)?;
    reversed.span_start = reversed.span_end + 1;
    assert!(
        super::cache_identity::restore(reversed).is_err(),
        "cached helper spans remain ordered"
    );
    let invalid = json!({"Ok": {"schema_version": VOCAB_SYNTAX_VERSION, "output": {"Expression": expression(json!({"Helper": [1, 2]}))}}});
    assert!(encode("invalid-helper", invalid, ast::Span::new(1, 8)).is_err());
    assert!(
        decode(&pending(root, "earlier", DesugarTarget::Expression), b"{}".to_vec()).is_err(),
        "a serialized JSON tree has no cache decoder"
    );
    Ok(())
}

/// Preserve complete annotated-binding syntax through its declared cache model independently of host admission.
fn check_typed_binding(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let span = json!({"start": 1, "end": 8});
    let reply = json!({"Ok": {
        "schema_version": VOCAB_SYNTAX_VERSION,
        "output": {"Statements": [{
            "span": span,
            "kind": {"TypedLet": ["value", false,
                {"span": span, "name": "int", "arguments": []},
                {"span": span, "kind": {"Int": 1}}
            ]}
        }]}
    }});
    let digest = "cache-typed-binding";
    let bytes = encode(digest, reply.clone(), ast::Span::new(1, 8))?;
    assert_eq!(decode(&pending(root, digest, DesugarTarget::Statements), bytes)?, reply);
    Ok(())
}
