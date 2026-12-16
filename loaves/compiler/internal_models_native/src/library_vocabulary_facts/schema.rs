//! The closed grammar and provider models stored by compiler-owned vocabulary records.

use super::{Cell, Model, ModelShape, Variant, VariantPayload, identity, model_fields};
use crate::crumb_rows::{ModelField, model_description};
use crate::plan_wire_rows::{enum_schema, variant_schema};
use internal_models_bindings::Description;

pub(super) const BODY: &[u8] = b"vocbd_\0";

macro_rules! record {
    ($id:ident, $key:literal, $name:literal, [$($fields:tt)*]) => {
        pub(super) static $id: Model = Model {
            key: $key,
            path: concat!("compiler.library.vocabulary.", $name, "/1"),
            shape: ModelShape::Record(&[$($fields)*]),
        };
    };
}

macro_rules! alternatives {
    ($id:ident, $key:literal, $name:literal, [$(($variant:literal, $payload:expr)),* $(,)?]) => {
        static $id: Model = Model {
            key: $key,
            path: concat!("compiler.library.vocabulary.", $name, "/1"),
            shape: ModelShape::Enum(&[$(Variant{name: $variant, payload: $payload}),*]),
        };
    };
}

record!(
    VOCABULARY,
    b"vocbd_\0",
    "Vocabulary",
    [
        ("metadata_version", Cell::Unsigned("u32")),
        ("provenance", Cell::Named(&PROVENANCE)),
        ("crate_path", Cell::Text),
        ("package_name", Cell::Text),
        ("keyword_registrations", Cell::List(&Cell::Named(&REGISTRATION))),
        ("dsl_surfaces", Cell::List(&Cell::Named(&DSL_SURFACE))),
        ("provider_manifest", Cell::Named(&PROVIDER)),
        ("desugarer_artifact", Cell::Option(&Cell::Named(&ARTIFACT))),
    ]
);
alternatives!(
    PROVENANCE,
    b"vocpr_\0",
    "Provenance",
    [
        ("Native", VariantPayload::Single(Cell::Text)),
        ("CheckedSource", VariantPayload::Single(Cell::Digest)),
    ]
);
record!(
    ARTIFACT,
    b"vocart\0",
    "DesugarerArtifact",
    [
        ("unit_identity", Cell::Text),
        ("artifact_kind", Cell::Named(&ARTIFACT_KIND)),
        ("abi_version", Cell::Unsigned("u32")),
        ("relative_path", Cell::Text),
        ("sha256", Cell::Digest),
    ]
);
alternatives!(
    ARTIFACT_KIND,
    b"vocark\0",
    "DesugarerArtifactKind",
    [
        ("NativeWorker", VariantPayload::Unit),
        ("WasmModule", VariantPayload::Unit),
    ]
);
record!(
    REGISTRATION,
    b"vockrg\0",
    "KeywordRegistration",
    [
        ("activation", Cell::Named(&ACTIVATION)),
        ("keywords", Cell::List(&Cell::Named(&KEYWORD))),
        ("valid_decorators", Cell::List(&Cell::Text)),
    ]
);
alternatives!(
    ACTIVATION,
    b"vocact\0",
    "KeywordActivation",
    [
        ("Always", VariantPayload::Unit),
        ("OnImport", VariantPayload::Named(&[("namespace", Cell::Text)])),
    ]
);
record!(
    KEYWORD,
    b"vockwd\0",
    "Keyword",
    [
        ("name", Cell::Text),
        ("surface_kind", Cell::Named(&KEYWORD_KIND)),
        ("compound_tokens", Cell::List(&Cell::Text)),
        ("placement", Cell::Named(&KEYWORD_PLACEMENT)),
    ]
);
alternatives!(
    KEYWORD_KIND,
    b"vockwk\0",
    "KeywordSurface",
    [
        ("FunctionDecl", VariantPayload::Unit),
        ("TypeDecl", VariantPayload::Unit),
        ("ConditionalChain", VariantPayload::Unit),
        ("ForLoop", VariantPayload::Unit),
        ("WhileLoop", VariantPayload::Unit),
        ("MatchBlock", VariantPayload::Unit),
        ("TryBlock", VariantPayload::Unit),
        ("ImportStatement", VariantPayload::Unit),
        ("ControlFlow", VariantPayload::Unit),
        ("BindingDecl", VariantPayload::Unit),
        ("BlockDeclaration", VariantPayload::Unit),
        ("BlockContextKeyword", VariantPayload::Unit),
        ("SubBlock", VariantPayload::Unit),
    ]
);
alternatives!(
    KEYWORD_PLACEMENT,
    b"vockwp\0",
    "KeywordPlacement",
    [
        ("TopLevel", VariantPayload::Unit),
        ("InBlock", VariantPayload::Single(Cell::List(&Cell::Text))),
    ]
);
record!(
    DSL_SURFACE,
    b"vocsrf\0",
    "DslSurface",
    [
        ("activation", Cell::Named(&ACTIVATION)),
        ("declarations", Cell::List(&Cell::Named(&DECLARATION))),
        ("scoped_surfaces", Cell::List(&Cell::Named(&SCOPED_SURFACE))),
        ("scoped_symbols", Cell::List(&Cell::Named(&SCOPED_SYMBOL))),
        ("embedded_fragments", Cell::List(&Cell::Named(&EMBEDDED_FRAGMENT))),
    ]
);
record!(
    DECLARATION,
    b"vocdec\0",
    "Declaration",
    [
        ("keyword", Cell::Text),
        ("compound_tokens", Cell::List(&Cell::Text)),
        ("placement", Cell::Named(&KEYWORD_PLACEMENT)),
        ("head_kind", Cell::Named(&DECLARATION_HEAD)),
        ("body_kind", Cell::Named(&DECLARATION_BODY)),
        ("desugars_to", Cell::Named(&DESUGAR_TARGET)),
        ("clauses", Cell::List(&Cell::Named(&CLAUSE))),
        ("declarations", Cell::List(&Cell::Named(&DECLARATION))),
    ]
);
alternatives!(
    DECLARATION_HEAD,
    b"vocdhd\0",
    "DeclarationHead",
    [
        ("None", VariantPayload::Unit),
        ("HeaderArguments", VariantPayload::Unit),
        ("Signature", VariantPayload::Unit),
        ("Mixed", VariantPayload::Unit),
    ]
);
alternatives!(
    DECLARATION_BODY,
    b"vocdbd\0",
    "DeclarationBody",
    [
        ("Clauses", VariantPayload::Unit),
        ("Statements", VariantPayload::Unit),
        ("Mixed", VariantPayload::Unit),
    ]
);
alternatives!(
    DESUGAR_TARGET,
    b"vocdst\0",
    "DesugarTarget",
    [
        ("Declarations", VariantPayload::Unit),
        ("Statements", VariantPayload::Unit),
        ("Expression", VariantPayload::Unit),
    ]
);
record!(
    CLAUSE,
    b"voccls\0",
    "Clause",
    [
        ("keyword", Cell::Text),
        ("compound_tokens", Cell::List(&Cell::Text)),
        ("body_kind", Cell::Named(&CLAUSE_BODY)),
        ("expression_item_modifiers", Cell::List(&Cell::Named(&ITEM_MODIFIER))),
        ("cardinality", Cell::Named(&CLAUSE_CARDINALITY)),
        ("placement", Cell::Named(&CLAUSE_PLACEMENT)),
    ]
);
alternatives!(
    CLAUSE_BODY,
    b"voccbd\0",
    "ClauseBody",
    [
        ("Expression", VariantPayload::Unit),
        ("ExpressionList", VariantPayload::Unit),
        ("Type", VariantPayload::Unit),
        ("FieldSet", VariantPayload::Unit),
        ("NestedItems", VariantPayload::Unit),
    ]
);
record!(
    ITEM_MODIFIER,
    b"vocmod\0",
    "ExpressionItemModifier",
    [("keyword", Cell::Text), ("kind", Cell::Named(&MODIFIER_KIND)),]
);
alternatives!(
    MODIFIER_KIND,
    b"vocmdk\0",
    "ExpressionItemModifierKind",
    [("Alias", VariantPayload::Unit), ("Expression", VariantPayload::Unit),]
);
alternatives!(
    CLAUSE_CARDINALITY,
    b"voccad\0",
    "ClauseCardinality",
    [
        ("Required", VariantPayload::Unit),
        ("Optional", VariantPayload::Unit),
        ("Repeating", VariantPayload::Unit),
    ]
);
alternatives!(
    CLAUSE_PLACEMENT,
    b"voccpl\0",
    "ClausePlacement",
    [
        ("Anywhere", VariantPayload::Unit),
        ("Before", VariantPayload::Single(Cell::Text)),
        ("After", VariantPayload::Single(Cell::Text)),
    ]
);
record!(
    SCOPED_SURFACE,
    b"vocssf\0",
    "ScopedSurface",
    [
        ("key", Cell::Text),
        ("family", Cell::Named(&SURFACE_FAMILY)),
        ("syntax", Cell::Named(&SURFACE_SYNTAX)),
        ("eligible_in", Cell::List(&Cell::Named(&SURFACE_ELIGIBILITY))),
        ("misuse_scope", Cell::Named(&SURFACE_MISUSE)),
        ("receiver", Cell::Option(&Cell::Named(&SURFACE_RECEIVER))),
        ("diagnostics", Cell::List(&Cell::Named(&SURFACE_DIAGNOSTIC))),
        ("format_hint", Cell::Named(&SURFACE_FORMAT)),
    ]
);
alternatives!(
    SURFACE_FAMILY,
    b"vocsfa\0",
    "ScopedSurfaceFamily",
    [
        ("OperatorLike", VariantPayload::Unit),
        ("BindingLike", VariantPayload::Unit),
        ("ExpressionForm", VariantPayload::Unit),
    ]
);
alternatives!(
    SURFACE_SYNTAX,
    b"vocsyn\0",
    "ScopedSurfaceSyntax",
    [
        ("Glyph", VariantPayload::Named(&[("spelling", Cell::Text)])),
        (
            "LeadingDotPath",
            VariantPayload::Named(&[
                ("min_segments", Cell::Unsigned("u16")),
                ("max_segments", Cell::Option(&Cell::Unsigned("u16")))
            ])
        ),
    ]
);
record!(
    SURFACE_ELIGIBILITY,
    b"vocsel\0",
    "ScopedSurfaceEligibility",
    [
        ("declaration", Cell::Text),
        ("clause", Cell::Option(&Cell::Text)),
        ("call", Cell::Option(&Cell::Text)),
        ("position", Cell::Named(&SURFACE_POSITION)),
    ]
);
alternatives!(
    SURFACE_POSITION,
    b"vocsps\0",
    "ScopedSurfacePosition",
    [
        ("DeclarationHead", VariantPayload::Unit),
        ("DeclarationBody", VariantPayload::Unit),
        ("ClauseBody", VariantPayload::Unit),
        ("CallArgument", VariantPayload::Unit),
    ]
);
alternatives!(
    SURFACE_MISUSE,
    b"vocsms\0",
    "ScopedSurfaceMisuse",
    [
        ("None", VariantPayload::Unit),
        ("ActivatingFile", VariantPayload::Unit),
        ("ActivatingModule", VariantPayload::Unit),
    ]
);
alternatives!(
    SURFACE_RECEIVER,
    b"vocsrv\0",
    "ScopedSurfaceReceiver",
    [
        ("OwningDeclaration", VariantPayload::Unit),
        ("Clause", VariantPayload::Named(&[("clause", Cell::Text)])),
        ("Custom", VariantPayload::Named(&[("key", Cell::Text)])),
    ]
);
record!(
    SURFACE_DIAGNOSTIC,
    b"vocsdi\0",
    "ScopedSurfaceDiagnostic",
    [
        ("code", Cell::Text),
        ("kind", Cell::Named(&SURFACE_DIAGNOSTIC_KIND)),
        ("message", Cell::Text),
        ("help", Cell::Option(&Cell::Text)),
    ]
);
alternatives!(
    SURFACE_DIAGNOSTIC_KIND,
    b"vocsdk\0",
    "ScopedSurfaceDiagnosticKind",
    [
        ("OutsideScope", VariantPayload::Unit),
        ("WrongOperands", VariantPayload::Unit),
        ("InvalidBindingTarget", VariantPayload::Unit),
        ("AmbiguousOwnership", VariantPayload::Unit),
        ("InvalidReceiver", VariantPayload::Unit),
    ]
);
record!(
    SURFACE_FORMAT,
    b"vocsfm\0",
    "ScopedSurfaceFormat",
    [("chain_mode", Cell::Named(&SURFACE_CHAIN)),]
);
alternatives!(
    SURFACE_CHAIN,
    b"vocsch\0",
    "ScopedSurfaceChain",
    [("None", VariantPayload::Unit), ("Pairwise", VariantPayload::Unit),]
);
record!(
    SCOPED_SYMBOL,
    b"vocssy\0",
    "ScopedSymbol",
    [
        ("key", Cell::Text),
        ("symbol", Cell::Text),
        ("family", Cell::Named(&SYMBOL_FAMILY)),
        ("role", Cell::Option(&Cell::Named(&SYMBOL_ROLE))),
        ("eligible_in", Cell::List(&Cell::Named(&SYMBOL_ELIGIBILITY))),
        ("misuse_scope", Cell::Named(&SYMBOL_MISUSE)),
        ("diagnostics", Cell::List(&Cell::Named(&SYMBOL_DIAGNOSTIC))),
    ]
);
alternatives!(
    SYMBOL_FAMILY,
    b"vocyfa\0",
    "ScopedSymbolFamily",
    [
        ("FunctionLike", VariantPayload::Unit),
        ("AggregateLike", VariantPayload::Unit),
        ("PredicateLike", VariantPayload::Unit),
        ("ProjectionLike", VariantPayload::Unit),
        ("GroupingLike", VariantPayload::Unit),
        ("OrderingLike", VariantPayload::Unit),
        ("WindowLike", VariantPayload::Unit),
    ]
);
record!(
    SYMBOL_ROLE,
    b"vocyro\0",
    "ScopedSymbolRole",
    [
        ("key", Cell::Text),
        ("label", Cell::Option(&Cell::Text)),
        ("description", Cell::Option(&Cell::Text)),
    ]
);
record!(
    SYMBOL_ELIGIBILITY,
    b"vocyei\0",
    "ScopedSymbolEligibility",
    [
        ("declaration", Cell::Text),
        ("clause", Cell::Option(&Cell::Text)),
        ("call", Cell::Option(&Cell::Text)),
        ("position", Cell::Named(&SYMBOL_POSITION)),
    ]
);
alternatives!(
    SYMBOL_POSITION,
    b"vocyps\0",
    "ScopedSymbolPosition",
    [
        ("DeclarationBody", VariantPayload::Unit),
        ("ClauseBody", VariantPayload::Unit),
        ("CallArgument", VariantPayload::Unit),
    ]
);
alternatives!(
    SYMBOL_MISUSE,
    b"vocyms\0",
    "ScopedSymbolMisuse",
    [("None", VariantPayload::Unit), ("ActiveDsl", VariantPayload::Unit),]
);
record!(
    SYMBOL_DIAGNOSTIC,
    b"vocydi\0",
    "ScopedSymbolDiagnostic",
    [
        ("code", Cell::Text),
        ("kind", Cell::Named(&SYMBOL_DIAGNOSTIC_KIND)),
        ("message", Cell::Text),
        ("help", Cell::Option(&Cell::Text)),
    ]
);
alternatives!(
    SYMBOL_DIAGNOSTIC_KIND,
    b"vocydk\0",
    "ScopedSymbolDiagnosticKind",
    [
        ("OutsideEligiblePosition", VariantPayload::Unit),
        ("AmbiguousResolution", VariantPayload::Unit),
        ("InvalidCallPayload", VariantPayload::Unit),
    ]
);
record!(
    EMBEDDED_FRAGMENT,
    b"vocemb\0",
    "EmbeddedFragment",
    [
        ("key", Cell::Text),
        ("submode", Cell::Named(&FRAGMENT_SUBMODE)),
        ("artifact_key", Cell::Text),
        ("eligible_in", Cell::List(&Cell::Named(&SURFACE_ELIGIBILITY))),
        ("misuse_scope", Cell::Named(&SURFACE_MISUSE)),
        ("diagnostics", Cell::List(&Cell::Named(&SURFACE_DIAGNOSTIC))),
        ("format_hint", Cell::Named(&FRAGMENT_FORMAT)),
    ]
);
alternatives!(
    FRAGMENT_SUBMODE,
    b"vocfrm\0",
    "EmbeddedFragmentSubmode",
    [
        ("Markup", VariantPayload::Unit),
        ("Style", VariantPayload::Unit),
        ("RawText", VariantPayload::Unit),
        ("RegexTemplate", VariantPayload::Unit),
        ("SelectorDeclarationValue", VariantPayload::Unit),
        ("TypePosition", VariantPayload::Unit),
    ]
);
record!(
    FRAGMENT_FORMAT,
    b"vocfrf\0",
    "EmbeddedFragmentFormat",
    [("layout_sensitive", Cell::Flag),]
);
record!(
    PROVIDER,
    b"vocpvd\0",
    "ProviderManifest",
    [
        ("format_version", Cell::Named(&MANIFEST_FORMAT)),
        ("modules", Cell::List(&Cell::Named(&PROVIDER_MODULE))),
    ]
);
alternatives!(
    MANIFEST_FORMAT,
    b"vocmft\0",
    "ManifestFormat",
    [("V1", VariantPayload::Unit),]
);
record!(
    PROVIDER_MODULE,
    b"vocpmd\0",
    "ProviderModule",
    [
        ("path", Cell::Text),
        ("functions", Cell::List(&Cell::Named(&PROVIDER_FUNCTION))),
        ("types", Cell::List(&Cell::Named(&PROVIDER_TYPE))),
    ]
);
record!(
    PROVIDER_FUNCTION,
    b"vocpfn\0",
    "ProviderFunction",
    [
        ("name", Cell::Text),
        (
            "params",
            Cell::List(&Cell::Tuple(&[Cell::Text, Cell::Named(&PROVIDER_TYPE_REF)]))
        ),
        ("return_type", Cell::Option(&Cell::Named(&PROVIDER_TYPE_REF))),
        ("is_async", Cell::Flag),
    ]
);
record!(
    PROVIDER_TYPE,
    b"vocpty\0",
    "ProviderType",
    [
        ("name", Cell::Text),
        ("kind", Cell::Named(&PROVIDER_TYPE_KIND)),
        ("type_params", Cell::List(&Cell::Text)),
        ("fields", Cell::List(&Cell::Named(&PROVIDER_FIELD))),
        ("methods", Cell::List(&Cell::Named(&PROVIDER_FUNCTION))),
    ]
);
alternatives!(
    PROVIDER_TYPE_KIND,
    b"vocptk\0",
    "ProviderTypeKind",
    [
        ("Model", VariantPayload::Unit),
        ("Class", VariantPayload::Unit),
        ("Enum", VariantPayload::Unit),
        ("Trait", VariantPayload::Unit),
        ("Newtype", VariantPayload::Unit),
    ]
);
record!(
    PROVIDER_FIELD,
    b"vocpfl\0",
    "ProviderField",
    [
        ("name", Cell::Text),
        ("field_type", Cell::Named(&PROVIDER_TYPE_REF)),
        ("has_default", Cell::Flag),
    ]
);
alternatives!(
    PROVIDER_TYPE_REF,
    b"vocptr\0",
    "ProviderTypeRef",
    [
        ("Named", VariantPayload::Single(Cell::Text)),
        (
            "Generic",
            VariantPayload::Tuple(&[Cell::Text, Cell::List(&Cell::Named(&PROVIDER_TYPE_REF))])
        ),
        ("Optional", VariantPayload::Single(Cell::Named(&PROVIDER_TYPE_REF))),
        (
            "Union",
            VariantPayload::Single(Cell::List(&Cell::Named(&PROVIDER_TYPE_REF)))
        ),
    ]
);

const MODELS: &[&Model] = &[
    &VOCABULARY,
    &PROVENANCE,
    &ARTIFACT,
    &ARTIFACT_KIND,
    &REGISTRATION,
    &ACTIVATION,
    &KEYWORD,
    &KEYWORD_KIND,
    &KEYWORD_PLACEMENT,
    &DSL_SURFACE,
    &DECLARATION,
    &DECLARATION_HEAD,
    &DECLARATION_BODY,
    &DESUGAR_TARGET,
    &CLAUSE,
    &CLAUSE_BODY,
    &ITEM_MODIFIER,
    &MODIFIER_KIND,
    &CLAUSE_CARDINALITY,
    &CLAUSE_PLACEMENT,
    &SCOPED_SURFACE,
    &SURFACE_FAMILY,
    &SURFACE_SYNTAX,
    &SURFACE_ELIGIBILITY,
    &SURFACE_POSITION,
    &SURFACE_MISUSE,
    &SURFACE_RECEIVER,
    &SURFACE_DIAGNOSTIC,
    &SURFACE_DIAGNOSTIC_KIND,
    &SURFACE_FORMAT,
    &SURFACE_CHAIN,
    &SCOPED_SYMBOL,
    &SYMBOL_FAMILY,
    &SYMBOL_ROLE,
    &SYMBOL_ELIGIBILITY,
    &SYMBOL_POSITION,
    &SYMBOL_MISUSE,
    &SYMBOL_DIAGNOSTIC,
    &SYMBOL_DIAGNOSTIC_KIND,
    &EMBEDDED_FRAGMENT,
    &FRAGMENT_SUBMODE,
    &FRAGMENT_FORMAT,
    &PROVIDER,
    &MANIFEST_FORMAT,
    &PROVIDER_MODULE,
    &PROVIDER_FUNCTION,
    &PROVIDER_TYPE,
    &PROVIDER_TYPE_KIND,
    &PROVIDER_FIELD,
    &PROVIDER_TYPE_REF,
];

/// Prepare the root and all nested records together, including recursive types and declarations.
pub(super) fn descriptions() -> Vec<Description> {
    MODELS
        .iter()
        .map(|model| match model.shape {
            ModelShape::Record(fields) => model_description(model.key, model.path, &model_fields(fields)),
            ModelShape::Enum(variants) => {
                let variants = variants
                    .iter()
                    .enumerate()
                    .map(|(index, variant)| {
                        let key = identity(index).to_be_bytes();
                        let fields = match &variant.payload {
                            VariantPayload::Unit => Vec::new(),
                            VariantPayload::Single(cell) => model_fields(&[("value", *cell)]),
                            VariantPayload::Named(fields) => model_fields(fields),
                            VariantPayload::Tuple(cells) => cells
                                .iter()
                                .enumerate()
                                .map(|(slot, cell)| {
                                    let key = identity(slot).to_be_bytes();
                                    ModelField::new(&key[2..], &format!("item_{slot}"), &cell.selector())
                                })
                                .collect(),
                        };
                        variant_schema(&key[2..], variant.name, &fields)
                    })
                    .collect();
                enum_schema(model.key, model.path, variants)
            }
        })
        .collect()
}
