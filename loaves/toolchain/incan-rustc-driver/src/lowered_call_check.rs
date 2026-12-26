//! Hold hand-written Rust to the one call form of Incan-lowered functions, in a crate that asks for it.
//!
//! The compiler chooses how a lowered function takes each parameter, so a Rust caller that spells the lowered
//! signature breaks when the choice changes, and a release builds the same caller against two compiler generations.
//! `incan_semantics_core::lowered_calls` gives the call form that fits every choice. A crate that declares its marker
//! (`check_lowered_calls!()`) gets this check after type checking: every call, method call or value reference that
//! reaches an Incan-lowered function other than through `incan_call!` is refused, all of a crate's sites in one error
//! that names each caller's line and callee, so one build lists every site to convert. Each argument the call form
//! copies for an owned parameter is noted, so a lowering change that turns lent arguments into copies is seen where it
//! happens.
//!
//! A function is Incan-lowered when its crate publishes it under a stable Incan export name at its root, as every
//! library the compiler lowers publishes its bodies and types; a method is when its inherent impl's type is published
//! so; and an Incan definition of the mixed unit being compiled is. The check reads each dependency's root once, walks
//! each body of the crate once with its existing type tables, and names no Loaf.

use std::collections::{HashMap, HashSet};

use incan_semantics_core::INCAN_SYMBOL_RUST_PREFIX;
use incan_semantics_core::lowered_calls::{CALL_MACRO, CHECK_MARKER};
use rustc_errors::Diag;
use rustc_hir as hir;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{CRATE_DEF_ID, CrateNum, DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::Span;
use rustc_span::hygiene::{ExpnKind, MacroKind};

/// Check the local crate's calls into Incan-lowered functions when its root declares the check marker.
pub(crate) fn verify(tcx: TyCtxt<'_>) {
    if let Some(findings) = findings(tcx) {
        findings.emit(tcx);
    }
}

/// The direct references and copied arguments of a crate that asks for the check; `None` when it does not ask.
pub(crate) fn findings(tcx: TyCtxt<'_>) -> Option<Findings> {
    if !requested(tcx) {
        return None;
    }
    let mut lowered = LoweredCrates::default();
    let mut findings = Findings::default();
    for owner in tcx.hir_body_owners() {
        if crate::adapter::mixed_incan_definition(tcx, owner) {
            continue;
        }
        let mut calls = Calls {
            tcx,
            owner,
            typeck: tcx.typeck(owner),
            lowered: &mut lowered,
            findings: &mut findings,
        };
        calls.visit_body(tcx.hir_body_owned_by(owner));
    }
    Some(findings)
}

/// Whether the crate root declares the marker constant `check_lowered_calls!()` expands to. Read from the root's names
/// as resolution recorded them, so a crate that does not ask costs no item or body query.
fn requested(tcx: TyCtxt<'_>) -> bool {
    tcx.module_children_local(CRATE_DEF_ID).iter().any(|child| {
        child.ident.name.as_str() == CHECK_MARKER && matches!(child.res, Res::Def(DefKind::Const { .. }, _))
    })
}

/// The functions and types each dependency crate lowered from Incan source, read once per crate from the stable Incan
/// export names at its root. A mixed Loaf's crate also holds hand-written Rust, which those names leave out.
#[derive(Default)]
struct LoweredCrates {
    crates: HashMap<CrateNum, HashSet<DefId>>,
}

impl LoweredCrates {
    /// Whether `def` is a function, or an inherent method of a type, whose signature the Incan lowering chose.
    fn lowers(&mut self, tcx: TyCtxt<'_>, def: DefId) -> bool {
        if let Some(local) = def.as_local() {
            return matches!(tcx.def_kind(def), DefKind::Fn | DefKind::AssocFn)
                && crate::adapter::mixed_incan_definition(tcx, local);
        }
        match tcx.def_kind(def) {
            DefKind::Fn => self.exported(tcx, def),
            DefKind::AssocFn => {
                let owner = tcx.parent(def);
                if !matches!(tcx.def_kind(owner), DefKind::Impl { of_trait: false }) {
                    return false;
                }
                match tcx.type_of(owner).instantiate_identity().skip_normalization().kind() {
                    ty::Adt(nominal, _) => self.exported(tcx, nominal.did()),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether `def` is one of the items its crate publishes under a stable Incan export name.
    fn exported(&mut self, tcx: TyCtxt<'_>, def: DefId) -> bool {
        self.crates
            .entry(def.krate)
            .or_insert_with(|| {
                tcx.module_children(def.krate.as_def_id())
                    .iter()
                    .filter(|child| child.ident.name.as_str().starts_with(INCAN_SYMBOL_RUST_PREFIX))
                    .filter_map(|child| child.res.opt_def_id())
                    .collect()
            })
            .contains(&def)
    }
}

/// How a refused reference reaches the lowered function.
#[derive(Clone, Copy)]
enum Reach {
    Call,
    Method,
    Value,
}

/// A reference to a lowered function made outside the call form.
pub(crate) struct Refusal {
    pub(crate) span: Span,
    callee: DefId,
    reach: Reach,
}

impl Refusal {
    /// The refusal, naming the callee; the diagnostic's location names the caller.
    pub(crate) fn message(&self, tcx: TyCtxt<'_>) -> String {
        format!(
            "`{}` is lowered from Incan source, and this crate calls it outside `{CALL_MACRO}!`: its parameters take \
             whatever passing form the compiler chooses",
            tcx.def_path_str(self.callee)
        )
    }

    /// How to write the reference instead.
    fn help(&self, tcx: TyCtxt<'_>) -> String {
        let callee = tcx.def_path_str(self.callee);
        match self.reach {
            Reach::Call => format!("write `{CALL_MACRO}!({callee}(…))`"),
            Reach::Method => format!("write the call in path form: `{CALL_MACRO}!({callee}(receiver, …))`"),
            Reach::Value => format!("pass a closure that calls `{CALL_MACRO}!({callee}(…))`"),
        }
    }

    /// The refusal's label: how the code reached the Incan-lowered function.
    fn label(&self) -> &'static str {
        match self.reach {
            Reach::Call => "direct call of an Incan-lowered function",
            Reach::Method => "method call of an Incan-lowered function",
            Reach::Value => "Incan-lowered function used as a value",
        }
    }
}

/// A lent argument the call form copies into an owned parameter.
pub(crate) struct Copied {
    pub(crate) span: Span,
    callee: DefId,
}

impl Copied {
    /// The note, naming the callee that takes the argument owned.
    pub(crate) fn message(&self, tcx: TyCtxt<'_>) -> String {
        format!(
            "`{CALL_MACRO}!` copies this lent argument: the Incan-lowered `{}` takes it owned",
            tcx.def_path_str(self.callee)
        )
    }
}

/// The refusals and copies of one crate, reported after every body was read.
#[derive(Default)]
pub(crate) struct Findings {
    pub(crate) refused: Vec<Refusal>,
    pub(crate) copied: Vec<Copied>,
}

impl Findings {
    /// Note each copied argument, then refuse every direct reference of the crate in one error and stop the
    /// compilation, so one build lists every site to convert.
    fn emit(self, tcx: TyCtxt<'_>) {
        for copied in &self.copied {
            tcx.dcx().span_note(copied.span, copied.message(tcx));
        }
        if let Some(refusal) = self.refusal(tcx) {
            refusal.emit();
            tcx.dcx().abort_if_errors();
        }
    }

    /// The one error that refuses every direct reference: each site is a labeled span and a note with its caller's
    /// line, the callee and how to write the call.
    pub(crate) fn refusal<'tcx>(&self, tcx: TyCtxt<'tcx>) -> Option<Diag<'tcx>> {
        if self.refused.is_empty() {
            return None;
        }
        let spans: Vec<Span> = self.refused.iter().map(|refusal| refusal.span).collect();
        let mut error = tcx.dcx().struct_span_err(
            spans,
            format!(
                "this crate reaches Incan-lowered functions outside `{CALL_MACRO}!` at {} sites: their parameters \
                 take whatever passing form the compiler chooses",
                self.refused.len()
            ),
        );
        let source_map = tcx.sess.source_map();
        for refusal in &self.refused {
            let callee = tcx.def_path_str(refusal.callee);
            error = error.with_span_label(refusal.span, format!("{}: `{callee}`", refusal.label()));
            let place = source_map.lookup_char_pos(refusal.span.lo());
            error = error.with_note(format!(
                "{}:{}:{}: {}; {}",
                source_map.filename_for_diagnostics(&place.file.name),
                place.line,
                // A person reads the column: characters, not rustc's display width.
                place.col.0 + 1,
                refusal.message(tcx),
                refusal.help(tcx)
            ));
        }
        Some(error)
    }
}

/// One body's expressions, read with the type tables rustc already computed for it.
struct Calls<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    owner: LocalDefId,
    typeck: &'tcx TypeckResults<'tcx>,
    lowered: &'a mut LoweredCrates,
    findings: &'a mut Findings,
}

impl<'tcx> Calls<'_, 'tcx> {
    /// Record a refused reach of the lowered `callee` at `span`.
    fn refuse(&mut self, span: Span, callee: DefId, reach: Reach) {
        self.findings.refused.push(Refusal { span, callee, reach });
    }

    /// The lowered function an expression path resolves to.
    fn lowered_path(&mut self, expression: &'tcx hir::Expr<'tcx>) -> Option<DefId> {
        let hir::ExprKind::Path(qpath) = &expression.kind else {
            return None;
        };
        let def = self.typeck.qpath_res(qpath, expression.hir_id).opt_def_id()?;
        self.lowered.lowers(self.tcx, def).then_some(def)
    }

    /// Note each argument the call form copies: a lent `&T` or `&mut T` that fills an owned parameter of a non-`Copy`
    /// `T`.
    fn record_copies(&mut self, callee: DefId, arguments: &'tcx [hir::Expr<'tcx>]) {
        let typing = ty::TypingEnv::post_analysis(self.tcx, self.owner);
        for argument in arguments {
            let hir::ExprKind::MethodCall(_, held, [], _) = &argument.kind else {
                continue;
            };
            let hir::ExprKind::Call(_, [given]) = &held.kind else {
                continue;
            };
            let parameter = self.typeck.expr_ty(argument);
            if let ty::Ref(_, lent, _) = self.typeck.expr_ty(given).kind()
                && *lent == parameter
                && !self.tcx.type_is_copy_modulo_regions(typing, parameter)
            {
                self.findings.copied.push(Copied {
                    span: given.span,
                    callee,
                });
            }
        }
    }
}

/// Whether `span` was produced by an expansion of the call macro.
fn through_call_macro(span: Span) -> bool {
    span.macro_backtrace().any(
        |expansion| matches!(expansion.kind, ExpnKind::Macro(MacroKind::Bang, name) if name.as_str() == CALL_MACRO),
    )
}

impl<'tcx> Visitor<'tcx> for Calls<'_, 'tcx> {
    /// Judge each reference to a lowered function once: a call made by the macro passes, anything else is refused.
    fn visit_expr(&mut self, expression: &'tcx hir::Expr<'tcx>) {
        match &expression.kind {
            hir::ExprKind::Call(callee, arguments) => {
                if let Some(def) = self.lowered_path(callee) {
                    if through_call_macro(expression.span) {
                        self.record_copies(def, arguments);
                    } else {
                        self.refuse(expression.span, def, Reach::Call);
                    }
                    for argument in *arguments {
                        self.visit_expr(argument);
                    }
                    return;
                }
            }
            hir::ExprKind::MethodCall(..) => {
                if let Some(def) = self.typeck.type_dependent_def_id(expression.hir_id)
                    && self.lowered.lowers(self.tcx, def)
                {
                    self.refuse(expression.span, def, Reach::Method);
                }
            }
            hir::ExprKind::Path(_) => {
                if let Some(def) = self.lowered_path(expression) {
                    self.refuse(expression.span, def, Reach::Value);
                }
            }
            _ => {}
        }
        intravisit::walk_expr(self, expression);
    }
}

#[cfg(test)]
#[path = "lowered_call_check_tests.rs"]
mod tests;
