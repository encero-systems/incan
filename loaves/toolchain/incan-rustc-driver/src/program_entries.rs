//! Native process selection for explicitly described, canonically lowered program entries.
//!
//! Selection changes neither argv nor the entry's return contract. Rustc's standard Termination implementation
//! reports the selected result, just as it reports a standalone main. Executors and integer-main handling belong to
//! Incan lowering for an entry the program compiles, and to the runtime's linked-entry finish for one it links.

use crate::ast_build::{
    RUST_RESULT_OK_SYMBOL, binding, block, expression, expression_statement, global_path, local, path_ty,
};
use rustc_ast as ast;
use rustc_span::{Span, Symbol, respan};
use thin_vec::{ThinVec, thin_vec};

/// Declare a fresh process main that reports one selected entry through Termination. Its signature and generics
/// are independent of every planned function, including native signature loans. A program that links its one entry
/// from its project library calls that compiled item directly, with no case selector.
pub(crate) fn dispatcher(programs: &[String], span: Span) -> Result<Box<ast::Item>, crate::error::PlanError> {
    if let [entry] = programs
        && let Some(path) = linked_entry_path(entry)
    {
        let entry = expression(
            ast::ExprKind::Call(
                expression(ast::ExprKind::Path(None, global_path(&path, span)), span),
                ThinVec::new(),
            ),
            span,
        );
        // The compiled item returns what its frame returns, an async entry's future included; the runtime finishes
        // it as the planned wrapper of a compiled entry of that kind would.
        let finished = call(&LINKED_ENTRY_FINISH, thin_vec![entry], span);
        return Ok(process_main(
            call(&["std", "process", "Termination", "report"], thin_vec![finished], span),
            span,
        ));
    }
    let mut arms = ThinVec::new();
    for (index, name) in programs.iter().enumerate() {
        let pattern = ast::Pat {
            id: ast::DUMMY_NODE_ID,
            kind: ast::PatKind::TupleStruct(
                None,
                global_path(&["std", "result", "Result", RUST_RESULT_OK_SYMBOL], span),
                thin_vec![*binding("selected", span)],
            ),
            span,
            tokens: None,
        };
        let guard = expression(
            ast::ExprKind::Binary(
                respan(span, ast::BinOpKind::Eq),
                local("selected", span),
                text(&index.to_string(), span),
            ),
            span,
        );
        let entry = expression(ast::ExprKind::Call(local(name, span), ThinVec::new()), span);
        arms.push(arm(
            Box::new(pattern),
            Some(guard),
            call(&["std", "process", "Termination", "report"], thin_vec![entry], span),
            span,
        ));
    }
    arms.push(arm(
        Box::new(ast::Pat {
            id: ast::DUMMY_NODE_ID,
            kind: ast::PatKind::Wild,
            span,
            tokens: None,
        }),
        None,
        expression(
            ast::ExprKind::Path(None, global_path(&["std", "process", "ExitCode", "FAILURE"], span)),
            span,
        ),
        span,
    ));
    let selector = call(
        &["std", "env", "var"],
        thin_vec![text("INCAN_CONTRACT_CASE", span)],
        span,
    );
    let value = expression(ast::ExprKind::Match(selector, arms, ast::MatchKind::Prefix), span);
    Ok(process_main(value, span))
}

/// The runtime item a dispatcher finishes a linked entry's value with.
const LINKED_ENTRY_FINISH: [&str; 2] = ["incan_native_runtime", "finish_linked_entry"];

/// The crates the dispatcher of `programs` calls into beyond the standard library: for an entry linked from the
/// project library, the Loaf crate of that compiled item and the runtime crate that finishes its value. They are native
/// roots of the program as the crates its bodies call are, so a governed compile is granted their libraries. Returns
/// nothing for planned entries, whose dispatcher names only the standard library.
pub(crate) fn dispatcher_roots(programs: &[String]) -> Vec<&str> {
    match programs {
        [entry] => match linked_entry_path(entry) {
            Some(path) => vec![path[0], LINKED_ENTRY_FINISH[0]],
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The segments of a selected entry that is a linked Loaf item rather than a planned function: a planned function is
/// one name, and a linked item is the Loaf crate's path to it.
pub(crate) fn linked_entry_path(entry: &str) -> Option<Vec<&str>> {
    let segments = entry.split("::").collect::<Vec<_>>();
    (segments.len() > 1 && segments.iter().all(|segment| !segment.is_empty())).then_some(segments)
}

/// The process `fn main() -> ExitCode` whose body reports `value`.
fn process_main(value: Box<ast::Expr>, span: Span) -> Box<ast::Item> {
    crate::declarations::item(
        ast::ItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: crate::ast_build::ident("main", span),
            generics: ast::Generics::default(),
            sig: ast::FnSig {
                header: ast::FnHeader::default(),
                decl: Box::new(ast::FnDecl {
                    inputs: ThinVec::new(),
                    output: ast::FnRetTy::Ty(path_ty(global_path(&["std", "process", "ExitCode"], span), span)),
                }),
                span,
            },
            contract: None,
            define_opaque: None,
            body: Some(block(thin_vec![expression_statement(value, span)], span)),
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}

/// Call a standard-library item using an absolute path immune to source declarations.
fn call(path: &[&str], arguments: ThinVec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Call(
            expression(ast::ExprKind::Path(None, global_path(path, span)), span),
            arguments,
        ),
        span,
    )
}

/// Construct a selector literal without parsing generated source.
fn text(value: &str, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Str,
            Symbol::intern(value),
            None,
        )),
        span,
    )
}

/// Keep selection guards explicit; a missing or unknown selector never executes a case.
fn arm(pattern: Box<ast::Pat>, guard: Option<Box<ast::Expr>>, body: Box<ast::Expr>, span: Span) -> ast::Arm {
    ast::Arm {
        attrs: ThinVec::new(),
        pat: pattern,
        guard: guard.map(|cond| {
            Box::new(ast::Guard {
                cond: *cond,
                span_with_leading_if: span,
            })
        }),
        body: Some(body),
        span,
        id: ast::DUMMY_NODE_ID,
        is_placeholder: false,
    }
}

#[cfg(test)]
mod tests {
    use super::{dispatcher, dispatcher_roots, linked_entry_path};
    use rustc_ast as ast;
    use rustc_ast::visit::{self, Visitor};
    use std::collections::BTreeSet;

    /// The crate each absolute path of a generated item starts at, other than the standard library.
    #[derive(Default)]
    struct NamedCrates(BTreeSet<String>);

    impl<'ast> Visitor<'ast> for NamedCrates {
        /// Keep the first segment of an absolute path that does not start at the standard library.
        fn visit_path(&mut self, path: &'ast ast::Path) {
            if let [root, first, ..] = path.segments.as_slice()
                && root.ident.name == rustc_span::kw::PathRoot
                && first.ident.name.as_str() != "std"
            {
                self.0.insert(first.ident.name.to_string());
            }
            visit::walk_path(self, path);
        }
    }

    /// The crates of a dispatcher, as its generated item spells them.
    fn named_crates(programs: &[String]) -> BTreeSet<String> {
        let item = dispatcher(programs, rustc_span::DUMMY_SP).expect("dispatcher");
        let mut named = NamedCrates::default();
        named.visit_item(&item);
        named.0
    }

    /// Every crate a dispatcher calls into is one of its roots, so the native reach of a governed program compile
    /// covers the library whose compiled entry it links. Planned entries name only the standard library.
    #[test]
    fn a_dispatcher_roots_every_crate_it_calls_into() {
        rustc_span::create_default_session_globals_then(|| {
            for programs in [
                vec!["incan_loaf_app::entry_symbol".to_string()],
                vec!["main".to_string()],
                vec!["case_one".to_string(), "case_two".to_string()],
            ] {
                let roots = dispatcher_roots(&programs)
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>();
                assert_eq!(roots, named_crates(&programs), "{programs:?}");
            }
            assert_eq!(
                dispatcher_roots(&["incan_loaf_app::entry_symbol".to_string()]),
                ["incan_loaf_app", "incan_native_runtime"]
            );
        });
    }

    /// A planned entry is one name; a linked entry is its Loaf crate's path to the compiled item.
    #[test]
    fn only_a_crate_path_is_a_linked_entry() {
        assert_eq!(linked_entry_path("main"), None);
        assert_eq!(linked_entry_path("case_one"), None);
        assert_eq!(linked_entry_path("::main"), None);
        assert_eq!(
            linked_entry_path("incan_loaf_app::entry_symbol"),
            Some(vec!["incan_loaf_app", "entry_symbol"])
        );
    }
}
