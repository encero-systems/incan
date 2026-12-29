//! The archive case exercises every metadata-only native alternative through its real writer and reader.

use incan_lang::interop::metadata::{
    RustAutoTraitImpl, RustFunctionSig, RustImplTemplate, RustItemKind, RustItemMetadata, RustMacroForm, RustMacroInfo,
    RustModuleInfo, RustThreadSafety, RustTraitInfo, RustTypeInfo, RustVisibility,
};

/// One declaration-independent item of each kind, including inline implementations and name projection.
pub(crate) fn check_roundtrip() -> Result<(), String> {
    let implementation = RustImplTemplate {
        definition: None,
        path: "native::Marker".into(),
        mutable_reference: false,
        self_type: "native::Type<T>".into(),
        const_params: vec![],
        type_params: vec!["T".into()],
        type_arguments: vec![],
        bounds: vec![],
        predicate_evidence: None,
        associated_type_bindings: vec![],
    };
    let kinds = [
        RustItemKind::Module(RustModuleInfo { children: vec![] }),
        RustItemKind::Type(RustTypeInfo {
            type_params: vec!["T".into()],
            alias_target: Some("native::Target<T>".into()),
            implemented_traits: vec![implementation.clone().into()],
            ..RustTypeInfo::default()
        }),
        RustItemKind::Function(RustFunctionSig {
            params: vec![],
            return_type: "native::Type".into(),
            type_params: vec![],
            bounds: vec![],
            is_async: false,
            is_unsafe: true,
            receiver_contract: None,
        }),
        RustItemKind::Constant {
            type_display: "native::Type".into(),
        },
        RustItemKind::Trait(RustTraitInfo {
            is_in_prelude: true,
            is_auto_trait: Some(false),
            compiler_provided: false,
            implementation_templates_complete: true,
            type_params: vec![],
            bounds: vec![],
            items: vec![],
            implementations: vec![implementation.clone().into()],
            derive_macro: None,
        }),
        RustItemKind::Macro(RustMacroInfo {
            forms: vec![RustMacroForm::Derive],
            expanded_traits: vec![],
        }),
        RustItemKind::Unsupported {
            description: "unrepresented native declaration".into(),
        },
        RustItemKind::ThreadSafety(RustThreadSafety {
            type_params: vec!["T".into()],
            type_param_defaults: vec![Some("native::Type".into())],
            parts: Some(vec!["T".into()]),
            implementations: vec![RustAutoTraitImpl {
                template: implementation.into(),
                negative: true,
                complete: false,
            }],
        }),
    ];
    for kind in kinds {
        let item = RustItemMetadata {
            canonical_path: "native::item".into(),
            definition_path: Some("native::definition".into()),
            visibility: RustVisibility::Restricted,
            kind,
        };
        let encoded = super::encode(&item)?;
        assert_eq!(super::decode(&encoded, None)?, item);
        assert!(super::matches(&encoded)?);
        let project = |name: &str| (name == "native::definition").then(|| "public::definition".into());
        let projected = super::decode(&encoded, Some(&project))?;
        assert_eq!(projected.definition_path.as_deref(), Some("public::definition"));
        assert_eq!(projected.kind, item.kind);
        let mut unknown = encoded.clone();
        unknown[0] ^= 1;
        let refusal = super::decode(&unknown, None)
            .err()
            .ok_or("unknown native item form was admitted")?;
        assert!(refusal.contains("native item"));
        assert!(refusal.contains(&crate::hex_text::hexlify(&unknown[..32])));
        assert!(refusal.contains(&crate::hex_text::hexlify(&encoded[..32])));
    }
    Ok(())
}
