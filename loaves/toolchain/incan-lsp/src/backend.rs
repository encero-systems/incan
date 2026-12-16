//! LSP (Language Server Protocol) backend implementation for Incan
//!
//! Call-site explicit generics (`callee[T](...)`, `recv.m[U](...)`) get type-oriented completions and hover (see
//! `call_site_type_args.rs`, RFC 054).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

use serde::Deserialize;
use serde_json::json;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem, CallHierarchyOutgoingCall,
    CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams, CallHierarchyServerCapability, CodeAction,
    CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionProviderCapability, CodeActionResponse, Command,
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse, Diagnostic,
    DiagnosticSeverity, DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse, ExecuteCommandOptions,
    ExecuteCommandParams, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents, HoverParams,
    HoverProviderCapability, InitializeParams, InitializeResult, InitializedParams, Location, MarkupContent,
    MarkupKind, MessageActionItem, MessageType, NumberOrString, OneOf, ParameterInformation, ParameterLabel, Position,
    Range, ReferenceParams, SemanticTokens, SemanticTokensFullOptions, SemanticTokensOptions, SemanticTokensParams,
    SemanticTokensResult, SemanticTokensServerCapabilities, ServerCapabilities, ServerInfo, SignatureHelp,
    SignatureHelpOptions, SignatureHelpParams, SignatureInformation, SymbolKind, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions, TextEdit, Url, WorkspaceEdit,
};
use tower_lsp::{Client, LanguageServer};

use crate::call_site_type_args;
use crate::diagnostics::{position_to_offset, span_to_range};
use crate::semantic_tokens;
use incan_lang::interop::{RustItemKind, RustModuleChildKind, RustTraitAssoc};
use incan_lang::lang::decorators;
use incan_lang::lang::keywords;
use incan_lang::lang::stdlib;
use incan_lang::lang::surface::collection_helpers::{self, BuiltinCollectionHelperId};
use incan_lang::lang::surface::constructors;
use incan_lang::lang::types::collections;
use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};
use incan_syntax::ast::{
    CallArg, Condition, Declaration, DictEntry, EmbeddedOwnership, Expr, ListEntry, MatchBody, MethodDecl, Param,
    ParamKind, Program, RaceForBody, Span, Spanned, Statement, SurfaceExprPayload, Type, TypeParam,
};
use incan_syntax::{ast_walk, lexer, parser};

mod analysis;
mod completions;
mod contract_model_command;
#[cfg(test)]
mod document_tests;
mod engine_overlay;
mod enum_details;
mod graph_actions;
mod graph_navigation;
mod hover_context;
mod hovers_and_symbols;
mod language_server;
mod loaves;
mod rust_hover;
mod scoped_symbol_contexts;
mod scoped_symbols;
mod signature_help;
mod source_security_actions;
mod trust_command;

use completions::{
    builtin_list_repeat_hover, find_decorator_at_position, line_text_before_cursor, push_builtin_completions,
    push_completion, push_contextual_completions, push_document_completions, push_rust_binding_completions,
    specific_completion_items,
};
use contract_model_command::{
    emit_contract_model_command_payload, parse_emit_contract_model_command_args, path_from_lsp_uri_or_path,
};
use enum_details::{enum_completion_detail, enum_variant_completion_detail, enum_variant_completion_label};
use hover_context::{
    checked_identity_at_offset, checked_identity_hover, classmethod_cls_detail, classmethod_context_at_offset,
    collect_import_aliases, definition_location_for_identity, identifier_at_offset, resolve_decorator_path,
    unchecked_lookup_hover,
};
use hovers_and_symbols::{
    ResolvedValueHover, declaration_active_for_lsp, inactive_declaration_note_at_offset,
    lsp_document_symbol_name_and_detail, lsp_symbol_kind_for_decl, resolved_value_hover, rust_item_kind_label,
    source_markdown_hover, source_surface_hover,
};
use incan_syntax::editor_document::{
    CallableSurface, EditorDocument, Occurrence, ParseContext, Preview, PreviewKind, RustBinding, RustCall, RustSymbol,
    TypeDirectedCallable,
};
use incan_syntax::editor_loaves::{EditorLoaves, MemberKind};
use scoped_symbol_contexts::{active_scoped_symbol_completions, scoped_symbol_context_at_offset};
use scoped_symbols::{
    embedded_dsl_ownership_at_offset, embedded_dsl_ownership_hover_markdown, find_pub_library_import_span,
    scoped_symbol_at_offset, scoped_symbol_completion_detail, scoped_symbol_hover_markdown,
};
use signature_help::{
    find_property_symbol_info, format_function_signature, format_partial_decl_signature, format_property_signature,
    format_type, local_signature_help_at_offset,
};
use source_security_actions::source_security_code_actions;
use trust_command::{TrustEntry, diagnostic_is_not_trusted, trust_code_action, trust_entries_from_stop};

const EMIT_CONTRACT_MODEL_COMMAND: &str = "incan.metadata.model.emit";
const ADD_TRUST_COMMAND: &str = "incan.trust.add";

/// The most precise preview of one kind whose span contains `offset`.
fn preview_at(previews: &[Preview], kind: PreviewKind, offset: usize) -> Option<&Preview> {
    previews
        .iter()
        .filter(|preview| preview.kind == kind && preview.span.start <= offset && offset < preview.span.end)
        .min_by_key(|preview| preview.span.end.saturating_sub(preview.span.start))
}

/// Document state stored by the LSP
#[derive(Debug, Clone)]
pub struct DocumentState {
    pub source: String,
    pub ast: Option<Program>,
    pub version: i32,
    /// The analysis ticket under which these checked identities were published.
    analysis_ticket: Arc<()>,
    /// Canonical source identities from the engine's document of the same check as the published diagnostics.
    ///
    /// Navigation consumers fail closed when a reference has no recorded identity; they never recover a target from
    /// the identifier spelling.
    checked_identities: CheckedIdentitySnapshot,
    /// Resolved const types from the typechecker (post “const-freezing”).
    ///
    /// This is used to make hover text reflect the actual type of a const binding, even if the user annotated
    /// `str`/`List[T]` and the compiler froze it to `FrozenStr`/`FrozenList[T]`.
    pub const_types: HashMap<String, String>,
    /// Resolved local value/static types with declaration spans for context-sensitive hover affordances.
    value_types: Vec<ValueTypeFact>,
    /// Local symbols that originate from `rust::...` imports with canonical Rust path provenance.
    rust_origin_symbols: Vec<RustSymbol>,
    /// For `rusttype` newtypes: maps the Incan type name to the canonical Rust path of the underlying type (e.g.
    /// `"Name"` -> `"std::string::String"`).
    rusttype_info: HashMap<String, String>,
    /// The checked API, registry and C binding previews of a module that checked cleanly; none after an error.
    previews: Vec<Preview>,
    /// What the parser activates for the document, from its last engine document.
    parse_context: ParseContext,
    /// Imported DSL surfaces from loaded `pub::` library manifests, used for scoped symbol LSP affordances.
    library_imported_dsl_surfaces: parser::ImportedLibraryDslSurfaces,
    /// The Loaves the document's compilation reaches, whose public modules drive module and member completion.
    loaves: Option<Arc<EditorLoaves>>,
    /// Active root-package features used to keep completion aligned with the compiler's declaration projection.
    active_features: BTreeSet<String>,
}

/// Source-aware canonical identity facts from one engine document.
#[derive(Debug, Clone, Default)]
struct CheckedIdentitySnapshot {
    /// Every token the checker bound, in span order.
    occurrences: Vec<Occurrence>,
    /// Every checked Rust call, in span order.
    rust_calls: Vec<RustCall>,
    /// Checked callable displays for this document's source and invocation ranges.
    callable_surfaces: Vec<CallableSurface>,
    /// Checked overload sets and the spelled binding names available to this document.
    type_directed_callables: Vec<TypeDirectedCallable>,
    /// The file each identity origin names, read only when a definition is asked for.
    declaration_sources: BTreeMap<SymbolOrigin, PathBuf>,
    /// The document's logical module path, which its own declarations name as their origin.
    module_path: Vec<String>,
}

#[derive(Debug, Clone)]
struct ClassmethodContext {
    owner_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ValueTypeFact {
    name: String,
    span: Span,
    kind: ValueTypeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueTypeKind {
    OrdinalMap,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalCallSignature {
    label: String,
    parameters: Vec<String>,
    active_parameter: Option<u32>,
}

/// Incan Language Server
pub struct IncanLanguageServer {
    client: Client,
    /// Artifact profile selected once when the server starts and applied to every Oven unit description.
    profile: Arc<str>,
    documents: Arc<RwLock<HashMap<Url, DocumentState>>>,
    caller_documents: RwLock<HashMap<Url, String>>,
    /// Only the most recently requested analysis may publish, including after a close and reopen.
    analysis_tickets: RwLock<HashMap<Url, Arc<()>>>,
    /// Latest text, including edits awaiting the debounce interval or a checking pass.
    pending_sources: RwLock<HashMap<Url, String>>,
    /// The Loaf index of each Loaf closure a document named, by digest; asked of Oven once per digest.
    loaf_indexes: Arc<std::sync::Mutex<HashMap<String, Arc<EditorLoaves>>>>,
    /// The document versions the editor was already told have a stale code graph.
    stale_warnings: std::sync::Mutex<HashSet<(Url, i32)>>,
}

impl IncanLanguageServer {
    /// Initialize one client connection whose unit descriptions all use `profile`.
    pub fn new(client: Client, profile: Arc<str>) -> Self {
        Self {
            client,
            profile,
            documents: Arc::new(RwLock::new(HashMap::new())),
            caller_documents: RwLock::new(HashMap::new()),
            analysis_tickets: RwLock::new(HashMap::new()),
            pending_sources: RwLock::new(HashMap::new()),
            loaf_indexes: Arc::new(std::sync::Mutex::new(HashMap::new())),
            stale_warnings: std::sync::Mutex::new(HashSet::new()),
        }
    }

    /// Find the symbol at a position in the AST
    fn find_symbol_at_position(&self, ast: &Program, source: &str, position: Position) -> Option<SymbolInfo> {
        let offset = position_to_offset(source, position)?;

        for decl in &ast.declarations {
            if let Some(info) = self.find_in_declaration(&decl.node, decl.span, offset, source) {
                return Some(info);
            }
        }

        None
    }

    /// Return hover-oriented symbol information when the cursor falls inside one top-level declaration span.
    fn find_in_declaration(&self, decl: &Declaration, span: Span, offset: usize, source: &str) -> Option<SymbolInfo> {
        match decl {
            Declaration::Const(konst) if span.start <= offset && offset < span.end => {
                return Some(SymbolInfo {
                    name: konst.name.clone(),
                    kind: "const".to_string(),
                    detail: if let Some(ty) = &konst.ty {
                        format!("const {}: {}", konst.name, format_type(&ty.node))
                    } else {
                        format!("const {}", konst.name)
                    },
                    span,
                });
            }
            Declaration::Static(static_decl) if span.start <= offset && offset < span.end => {
                return Some(SymbolInfo {
                    name: static_decl.name.clone(),
                    kind: "static".to_string(),
                    detail: format!("static {}: {}", static_decl.name, format_type(&static_decl.ty.node)),
                    span,
                });
            }
            Declaration::Function(func) if span.start <= offset && offset < span.end => {
                return Some(SymbolInfo {
                    name: func.name.clone(),
                    kind: "function".to_string(),
                    detail: format_function_signature(func, source),
                    span,
                });
            }
            Declaration::Partial(partial) if span.start <= offset && offset < span.end => {
                return Some(SymbolInfo {
                    name: partial.name.clone(),
                    kind: "partial".to_string(),
                    detail: format_partial_decl_signature(partial, source),
                    span,
                });
            }
            Declaration::Model(model) if span.start <= offset && offset < span.end => {
                if let Some(info) = find_property_symbol_info(&model.name, &model.properties, offset) {
                    return Some(info);
                }
                return Some(SymbolInfo {
                    name: model.name.clone(),
                    kind: "model".to_string(),
                    detail: format!("model {}", model.name),
                    span,
                });
            }
            Declaration::Class(class) if span.start <= offset && offset < span.end => {
                if let Some(info) = find_property_symbol_info(&class.name, &class.properties, offset) {
                    return Some(info);
                }
                return Some(SymbolInfo {
                    name: class.name.clone(),
                    kind: "class".to_string(),
                    detail: format!("class {}", class.name),
                    span,
                });
            }
            Declaration::Trait(tr) if span.start <= offset && offset < span.end => {
                if let Some(info) = find_property_symbol_info(&tr.name, &tr.properties, offset) {
                    return Some(info);
                }
                return Some(SymbolInfo {
                    name: tr.name.clone(),
                    kind: "trait".to_string(),
                    detail: format!("trait {}", tr.name),
                    span,
                });
            }
            Declaration::Enum(en) if span.start <= offset && offset < span.end => {
                return Some(SymbolInfo {
                    name: en.name.clone(),
                    kind: "enum".to_string(),
                    detail: enum_completion_detail(en),
                    span,
                });
            }
            Declaration::TypeAlias(alias) if span.start <= offset && offset < span.end => {
                return Some(SymbolInfo {
                    name: alias.name.clone(),
                    kind: "type".to_string(),
                    detail: format!("type {} = {}", alias.name, format_type(&alias.target.node)),
                    span,
                });
            }
            Declaration::Newtype(nt) if span.start <= offset && offset < span.end => {
                let kind = if nt.is_rusttype { "rusttype" } else { "newtype" };
                return Some(SymbolInfo {
                    name: nt.name.clone(),
                    kind: kind.to_string(),
                    detail: format!("{} {} = {}", kind, nt.name, format_type(&nt.underlying.node)),
                    span,
                });
            }
            _ => {}
        }

        None
    }
}

/// Symbol information for hover/goto
#[derive(Debug, Clone)]
pub struct SymbolInfo {
    pub name: String,
    pub kind: String,
    pub detail: String,
    pub span: Span,
}

/// Return the logical metadata module path used for LSP previews of one open document.
/// Build a document-level LSP diagnostic for errors that do not have a source span in the open file.
fn lsp_root_error_diagnostic(message: String) -> Diagnostic {
    Diagnostic {
        range: Range {
            start: Position::new(0, 0),
            end: Position::new(0, 0),
        },
        severity: Some(DiagnosticSeverity::ERROR),
        code: None,
        code_description: None,
        source: Some("incan".to_string()),
        message,
        related_information: None,
        tags: None,
        data: None,
    }
}

/// One compiler-proven identity occurrence under an LSP cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedIdentityOccurrence {
    identity: CanonicalSymbolId,
    span: Span,
    /// Whether the token names a private top-level function of the document's own module.
    private_function: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScopedSymbolLspContext {
    vocab_stack: Vec<String>,
    call_target: Option<String>,
    /// Patterns whose branch bodies contain this offset, from the outermost branch inward.
    branch_patterns: Vec<Span>,
}

#[derive(Debug, Clone)]
struct ScopedSymbolLspDescriptor<'a> {
    dependency_key: &'a str,
    descriptor: &'a incan_vocab::ScopedSymbolDescriptor,
    depth: usize,
}

#[derive(Debug, Clone)]
struct ScopedSymbolOccurrence<'a> {
    dependency_key: &'a str,
    descriptor: &'a incan_vocab::ScopedSymbolDescriptor,
    symbol_span: Span,
}

// ============================================================================
// Embedded-fragment ownership (RFC 081, #1022)
// ============================================================================

/// Ownership facts for a source offset that landed on an embedded fragment's DSL-owned syntax.
///
/// Only produced for the DSL-owned side of the boundary. An offset inside an expression hole is ordinary Incan and
/// deliberately produces nothing here, so every ordinary resolution path keeps working there unchanged.
#[derive(Debug, Clone)]
struct EmbeddedDslOwnership {
    /// The fixed submode grammar the claiming descriptor named.
    submode: incan_vocab::EmbeddedFragmentSubmode,
    /// Dependency the claiming descriptor came from, empty when the fragment was parsed without one.
    dependency_key: String,
    /// Stable descriptor key that claimed this fragment.
    descriptor_key: String,
    /// Source extent of the whole fragment, used to show the reader where DSL ownership starts and stops.
    span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContractModelCommandFormat {
    Incan,
    Json,
}

impl ContractModelCommandFormat {
    /// Parse a client-provided format string, defaulting omitted values to Incan source output.
    fn parse(value: Option<&str>) -> std::result::Result<Self, String> {
        match value.unwrap_or("incan") {
            "incan" => Ok(Self::Incan),
            "json" => Ok(Self::Json),
            other => Err(format!("unsupported format `{other}`; expected `incan` or `json`")),
        }
    }

    /// Return the wire spelling used in command responses.
    fn as_str(self) -> &'static str {
        match self {
            Self::Incan => "incan",
            Self::Json => "json",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmitContractModelCommandArgs {
    /// Source URI, bundle JSON path, project directory path, or `.incnlib` artifact path.
    uri: Option<String>,
    /// Alternative path field for clients that do not have a document URI.
    path: Option<String>,
    /// Logical model name or stable model id.
    model: String,
    /// Output format: `incan` or `json`.
    format: Option<String>,
}
