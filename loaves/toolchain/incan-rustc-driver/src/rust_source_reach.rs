//! Check the authored arguments of rustc-selected source includes before publishing dependency evidence.

use rustc_ast::ast::{Inline, Item, ItemKind, LitKind, MetaItemLit, ModKind};
use rustc_ast::tokenstream::TokenTree;
use rustc_ast::visit::{Visitor, walk_item};
use rustc_lexer::{FrontmatterAllowed, LiteralKind, TokenKind};
use rustc_middle::ty::TyCtxt;
use rustc_span::hygiene::{AstPass, ExpnData, ExpnKind, LocalExpnId, MacroKind};
use rustc_span::source_map::SourceMap;
use rustc_span::{DUMMY_SP, FileName, Span, Symbol, sym};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::rust_source_scope::SourceScope;

/// Verify each resolved builtin include, including invocations that contributed no expanded AST nodes.
/// Crate roots and external modules already have literal reach through rustc's file selection.
pub(crate) fn verify(tcx: TyCtxt<'_>, scope: &SourceScope) {
    let reads = scope
        .read_counts()
        .unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
    if reads.values().copied().sum::<usize>() <= 1 {
        return;
    }
    drop(reads);
    let source_map = tcx.sess.source_map();
    // Rust can declare builtins locally under rustc_attrs. Looking up one of their attributes can lower the AST,
    // so retain its module paths first in that mode. External builtin lookup keeps the AST unlowered.
    let modules = tcx.features().rustc_attrs().then(|| module_paths(tcx));
    let mut builtins = HashMap::new();
    let mut includes = Vec::new();
    let mut refusals = Vec::new();
    for expansion in expansions(tcx) {
        let ExpnKind::Macro(MacroKind::Bang, _) = expansion.kind else {
            continue;
        };
        let Some(def) = expansion
            .macro_def_id
            .filter(|def| modules.is_some() || !def.is_local())
        else {
            continue;
        };
        let builtin = builtins.entry(def).or_insert_with(|| {
            rustc_hir::find_attr!(tcx, def, RustcBuiltinMacro { builtin_name, .. } =>
                builtin_name.unwrap_or_else(|| tcx.item_name(def)))
            .filter(|name| matches!(*name, sym::include | sym::include_str | sym::include_bytes))
        });
        let Some(name) = *builtin else { continue };
        let span = expansion.call_site;
        if read_literal(source_map, span, |_| ()).is_some() {
            includes.push(span);
        } else {
            refusals.push((span, name));
        }
    }
    if !refusals.is_empty() {
        refuse(
            tcx,
            scope,
            includes,
            refusals,
            modules.unwrap_or_else(|| module_paths(tcx)),
        );
    }
}

/// Bound the local hygiene table without relying on surviving AST spans or parsing debug output. A marker
/// allocated after expansion cannot be referenced by any authored node. Empty slots have the root hash.
fn expansions(tcx: TyCtxt<'_>) -> impl Iterator<Item = ExpnData> {
    let end = tcx.with_stable_hashing_context(|context| {
        LocalExpnId::fresh(
            ExpnData::default(
                ExpnKind::AstPass(AstPass::StdImports),
                DUMMY_SP,
                tcx.sess.edition(),
                None,
                None,
            ),
            context,
        )
    });
    (1..end.as_u32())
        .map(LocalExpnId::from_u32)
        .filter(|id| !id.to_expn_id().expn_hash().is_root())
        .map(LocalExpnId::expn_data)
}

/// Recover a single authored path token from a local call site. The borrowed snippet is the original source,
/// so eager expansion of `concat!` or `env!` cannot turn its argument into a literal witness.
fn read_literal<T>(source_map: &SourceMap, span: Span, read: impl Fn(&str) -> T) -> Option<T> {
    if span.is_dummy() {
        return None;
    }
    let file = source_map.lookup_source_file(span.lo());
    if file.is_imported() || !file.is_real_file() {
        return None;
    }
    source_map
        .span_to_source(span, |source, start, end| {
            Ok(source.get(start..end).and_then(literal_argument).map(&read))
        })
        .ok()?
}

/// Use rustc's lexer to admit only one string token, with the delimiter and optional comma rustc accepts.
fn literal_argument(call: &str) -> Option<&str> {
    let mut rest = call;
    let mut tokens = rustc_lexer::tokenize(call, FrontmatterAllowed::No).filter_map(|token| {
        let (text, remaining) = rest.split_at(token.len as usize);
        rest = remaining;
        match token.kind {
            TokenKind::Whitespace
            | TokenKind::LineComment { doc_style: None }
            | TokenKind::BlockComment { doc_style: None, .. } => None,
            kind => Some((kind, text)),
        }
    });
    tokens.find(|(kind, _)| *kind == TokenKind::Bang)?;
    let close = match tokens.next()?.0 {
        TokenKind::OpenParen => TokenKind::CloseParen,
        TokenKind::OpenBracket => TokenKind::CloseBracket,
        TokenKind::OpenBrace => TokenKind::CloseBrace,
        _ => return None,
    };
    let (TokenKind::Literal { kind, suffix_start }, literal) = tokens.next()? else {
        return None;
    };
    if suffix_start as usize != literal.len() {
        return None;
    }
    let end = match tokens.next()?.0 {
        TokenKind::Comma => tokens.next()?.0,
        token => token,
    };
    if end != close || tokens.next().is_some() {
        return None;
    }
    matches!(
        kind,
        LiteralKind::Str { terminated: true } | LiteralKind::RawStr { n_hashes: Some(_) }
    )
    .then_some(literal)
}

/// Decode a proven literal on the refusal path using rustc's own string and raw string semantics.
fn decode_string(tcx: TyCtxt<'_>, span: Span, literal: String) -> Option<Symbol> {
    let tokens = match rustc_parse::source_str_to_stream(
        &tcx.sess.psess,
        FileName::Custom(format!("Rust include path at {}", span.lo().0)),
        literal,
        Some(span),
    ) {
        Ok(tokens) => tokens,
        Err(errors) => {
            for error in errors {
                error.cancel();
            }
            return None;
        }
    };
    let TokenTree::Token(token, _) = tokens.iter().next()? else {
        return None;
    };
    let LitKind::Str(path, _) = MetaItemLit::from_token(token)?.kind else {
        return None;
    };
    Some(path)
}

/// Identify the loaded files remaining after known root, module and literal-include selections. When rustc
/// discarded the file-to-expansion association for several reads, report all unmatched files and all call sites.
fn refuse(
    tcx: TyCtxt<'_>,
    scope: &SourceScope,
    literals: Vec<Span>,
    refusals: Vec<(Span, Symbol)>,
    modules: Vec<PathBuf>,
) {
    let mut reads = std::mem::take(
        &mut *scope
            .read_counts()
            .unwrap_or_else(|error| tcx.dcx().fatal(error.to_string())),
    );
    if let rustc_session::config::Input::File(root) = &tcx.sess.io.input {
        subtract(&mut reads, root);
    }
    for path in modules {
        subtract(&mut reads, &path);
    }
    for span in literals {
        let Some(literal) = read_literal(tcx.sess.source_map(), span, str::to_owned) else {
            continue;
        };
        let Some(path) = decode_string(tcx, span, literal) else {
            continue;
        };
        match rustc_expand::base::resolve_path(tcx.sess, path.as_str(), span) {
            Ok(path) => subtract(&mut reads, &path),
            Err(error) => error.cancel(),
        }
    }
    let files = reads
        .iter()
        .filter(|(_, count)| **count != 0)
        .map(|(path, _)| format!("`{}`", path.display()))
        .collect::<Vec<_>>();
    let mut diagnostic = tcx.dcx().struct_span_err(
        refusals[0].0,
        "Rust source reach is incomplete: an include must name its file with a string-literal path",
    );
    for (span, name) in refusals {
        diagnostic.span_label(span, format!("{name}! has no literal path"));
    }
    if !files.is_empty() {
        diagnostic.note(format!(
            "selected source reads without a literal path: {}",
            files.join(", ")
        ));
    }
    diagnostic.emit();
    tcx.dcx().abort_if_errors();
}

/// Subtract one proven read. The loader keys its inventory by physical path, including symlink targets.
fn subtract(reads: &mut BTreeMap<PathBuf, usize>, path: &Path) {
    if let Ok(physical) = path.canonicalize()
        && let Some(count) = reads.get_mut(&physical)
    {
        *count = count.saturating_sub(1);
    }
}

/// Read the paths of file-backed modules that survived expansion for the refusal's read inventory.
fn module_paths(tcx: TyCtxt<'_>) -> Vec<PathBuf> {
    let (_, krate) = tcx.resolver_for_lowering();
    let mut modules = ModuleReads {
        source_map: tcx.sess.source_map(),
        paths: Vec::new(),
    };
    modules.visit_crate(&krate.borrow());
    modules.paths
}

/// An external module already identifies the file rustc selected, including an explicit `#[path]`.
struct ModuleReads<'a> {
    source_map: &'a SourceMap,
    paths: Vec<PathBuf>,
}

impl Visitor<'_> for ModuleReads<'_> {
    /// Account for file-backed modules, including nested modules and modules defined in a block.
    fn visit_item(&mut self, item: &Item) {
        if let ItemKind::Mod(_, _, ModKind::Loaded(_, Inline::No { .. }, spans)) = &item.kind
            && let Some(path) = self.source_map.span_to_filename(spans.inner_span).into_local_path()
        {
            self.paths.push(path);
        }
        walk_item(self, item);
    }
}
