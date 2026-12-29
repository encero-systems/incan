//! Inventory of bodies declared only so rustc can check a native signature or capture layout.

use super::{Body, LocalDefId, PlanError, Steal, TyCtxt};
use crate::declarations::PARTITION_MODULE_PREFIX;
use rustc_ast as ast;
use rustc_ast::visit::{Visitor, walk_expr};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::DefId;
use rustc_span::Symbol;
use std::cell::RefCell;
use std::collections::HashMap;

/// Why the declaration has no Rust executable body.
#[derive(Clone, Copy)]
enum Kind {
    Function,
    Coroutine,
    ClosureConstructor,
    GeneratorConstructor,
    GeneratorCallback,
}

impl Kind {
    /// Describe the declaration in a native plan refusal.
    fn description(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Coroutine => "async function",
            Self::ClosureConstructor => "closure constructor callback",
            Self::GeneratorConstructor => "generator constructor",
            Self::GeneratorCallback => "generator callback",
        }
    }
}

/// The driver declares free callables at the crate root or in a particular codegen partition.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Scope {
    Root,
    Partition(usize),
}

/// The root function and its synthesized child have separate MIR owners.
#[derive(Default)]
struct Declaration {
    root: Option<Kind>,
    child: Option<Kind>,
}

thread_local! {
    // Declarations and queries run on the same fresh, serial compiler thread.
    // The registry belongs to that session, independently of any refinement of the PlanReader.
    static DECLARATIONS: RefCell<HashMap<(Scope, Symbol), Declaration>> = RefCell::new(HashMap::new());
}

/// Record the actual injected body before expansion assigns definition IDs. Only the driver's generated
/// callable declarations enter this inventory. Their empty loops are signature and capture scaffolding.
pub(in crate::adapter) fn record_ast(item: &ast::Item, partition: Option<usize>) {
    let ast::ItemKind::Fn(function) = &item.kind else {
        return;
    };
    let Some(body) = &function.body else { return };
    let mut loops = PlaceholderLoops::default();
    loops.visit_block(body);
    // Native attribute macros receive the same declaration with an empty loop in the token body.
    let macro_body = item.tokens.is_some();
    let entry = if function.sig.header.coroutine_kind.is_some() {
        Declaration {
            root: None,
            child: (loops.body || macro_body).then_some(Kind::Coroutine),
        }
    } else {
        Declaration {
            root: (loops.body || macro_body).then_some(if loops.body && loops.child {
                Kind::GeneratorConstructor
            } else {
                Kind::Function
            }),
            child: loops.child.then_some(if loops.body {
                Kind::GeneratorCallback
            } else {
                Kind::ClosureConstructor
            }),
        }
    };
    if entry.root.is_some() || entry.child.is_some() {
        let scope = partition.map_or(Scope::Root, Scope::Partition);
        DECLARATIONS.with_borrow_mut(|declarations| declarations.insert((scope, function.ident.name), entry));
    }
}

/// A declaration has at most one injected closure. Its loop belongs to that closure's own MIR query.
#[derive(Default)]
struct PlaceholderLoops {
    body: bool,
    child: bool,
}

impl Visitor<'_> for PlaceholderLoops {
    /// Find scaffold loops in the generated body while retaining the closure's distinct ownership.
    fn visit_expr(&mut self, expr: &ast::Expr) {
        match &expr.kind {
            ast::ExprKind::Loop(block, _, _) if block.stmts.is_empty() => self.body = true,
            ast::ExprKind::Closure(closure) => {
                let mut nested = Self::default();
                nested.visit_expr(&closure.body);
                self.child |= nested.body;
            }
            _ => walk_expr(self, expr),
        }
    }
}

/// Resolve the placeholder declaration by its injected function or that function's first closure owner.
fn declared_kind(tcx: TyCtxt<'_>, def: LocalDefId) -> Option<Kind> {
    let (parent, child) = match tcx.def_kind(def) {
        DefKind::Fn => (def, false),
        DefKind::Closure if tcx.def_key(def.to_def_id()).disambiguated_data.disambiguator == 0 => {
            (tcx.opt_local_parent(def)?, true)
        }
        _ => return None,
    };
    if tcx.def_kind(parent) != DefKind::Fn {
        return None;
    }
    let id = parent.to_def_id();
    let name = tcx.opt_item_name(id)?;
    let scope = declared_scope(tcx, id)?;
    DECLARATIONS.with_borrow(|declarations| {
        let declaration = declarations.get(&(scope, name))?;
        if child { declaration.child } else { declaration.root }
    })
}

/// The scope the driver declared a unit's own function `def` in: the crate root, or a partition module directly below
/// it. A function anywhere else belongs to a layout, a method owner or Rust.
fn declared_scope(tcx: TyCtxt<'_>, def: DefId) -> Option<Scope> {
    let module = tcx.parent(def);
    if module.is_crate_root() {
        return Some(Scope::Root);
    }
    if tcx.def_kind(module) != DefKind::Mod || !tcx.parent(module).is_crate_root() {
        return None;
    }
    let partition = tcx
        .opt_item_name(module)?
        .as_str()
        .strip_prefix(PARTITION_MODULE_PREFIX)?
        .parse()
        .ok()?;
    Some(Scope::Partition(partition))
}

/// Whether `def` lies where the driver declares a unit's own functions, see [`declared_scope`].
pub(in crate::adapter) fn unit_scope(tcx: TyCtxt<'_>, def: DefId) -> bool {
    declared_scope(tcx, def).is_some()
}

/// Stock MIR is available only for Rust-owned bodies. Refuse an injected placeholder without a planned reader.
pub(super) fn stock_mir<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId) -> &'tcx Steal<Body<'tcx>> {
    if let Some(kind) = declared_kind(tcx, def) {
        super::refuse(
            tcx,
            PlanError::Invalid {
                function: tcx.def_path_str(def.to_def_id()),
                reason: format!("missing planned MIR for {} placeholder", kind.description()),
            },
        );
    }
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def)
}
