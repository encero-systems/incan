//! Share checked spelling programs and defer their Incan-authored renderer behind native program-lifetime cells.

use std::collections::BTreeMap;

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::shape_metadata::{SHAPE_TEXT_RENDERER, ShapeText, ShapeTextNode};
use incan_mir_plan_native::{Plan, PlanType, ShapeDeclaration, SharedShape, StoredShape};
use rustc_ast as ast;
use rustc_span::Span;
use thin_vec::{ThinVec, thin_vec};

use crate::ast_build::{RUST_OPTION_SOME_SYMBOL, expression, global_path, ident, local, path_ty};
use crate::error::PlanError;
use crate::field_metadata::{accessor_item, call, frozen_list, frozen_text, integer, optional_text};

const TEXTS: &str = "__incan_shape_text_literals";
const NODES: &str = "__incan_shape_text_nodes";

/// A normalized instruction borrows its text and names children by stable identity, not a local graph ordinal.
#[derive(PartialEq)]
enum Normalized<'a> {
    Text(&'a str),
    Sequence(&'a str, &'a str, &'a str, Vec<&'a str>),
    Nominal(&'a str),
    Union(Vec<&'a str>),
    Unavailable,
}

/// One verified instruction and the local graph that owns its child references.
struct Registered<'a> {
    owner: &'a [ShapeTextNode],
    node: &'a ShapeTextNode,
    normalized: Normalized<'a>,
}

/// A unit's spelling program, interned once across all selected shape closures without copying text payloads.
#[derive(Default)]
pub(super) struct TextItems<'a> {
    identities: BTreeMap<&'a str, usize>,
    nodes: Vec<Registered<'a>>,
    literals: BTreeMap<&'a str, i64>,
    texts: Vec<&'a str>,
    roots: BTreeMap<usize, &'a str>,
}

impl<'a> TextItems<'a> {
    /// Validate every local graph and share repeated instructions only when their normalized definitions agree.
    pub(super) fn collect(uses: &'a [(String, i64, SharedShape)]) -> Result<Self, PlanError> {
        let mut result = Self::default();
        for (name, _, shape) in uses {
            shape
                .validate_spelling_graph()
                .map_err(|error| super::refused(name, &error))?;
            let owner = shape.spelling_graph.as_slice();
            for node in owner {
                let normalized = normalize(owner, &node.value)?;
                if let Some(&previous) = result.identities.get(node.key.as_str()) {
                    if result.nodes[previous].normalized != normalized {
                        return Err(super::refused(
                            &node.key,
                            "conflicting checked spelling node definitions",
                        ));
                    }
                    continue;
                }
                result.identities.insert(&node.key, result.nodes.len());
                match &node.value {
                    ShapeText::Text(text) => result.retain_text(text)?,
                    ShapeText::Sequence(prefix, separator, suffix, _) => {
                        result.retain_text(prefix)?;
                        result.retain_text(separator)?;
                        result.retain_text(suffix)?;
                    }
                    _ => {}
                }
                result.nodes.push(Registered {
                    owner,
                    node,
                    normalized,
                });
            }
        }
        for (_, _, shape) in uses {
            for declaration in std::iter::once(&shape.root).chain(&shape.declarations) {
                if let Some(root) = declaration.spelling {
                    result
                        .roots
                        .entry(result.root(shape, root)?)
                        .or_insert(&declaration.name);
                }
            }
        }
        Ok(result)
    }

    /// Retain each distinct short literal once; equal pool entries borrow the first checked owner.
    fn retain_text(&mut self, text: &'a str) -> Result<(), PlanError> {
        if self.literals.contains_key(text) {
            return Ok(());
        }
        let index = i64::try_from(self.texts.len()).map_err(|_| super::refused(text, "spelling literal limit"))?;
        self.literals.insert(text, index);
        self.texts.push(text);
        Ok(())
    }

    /// Resolve a checked local ordinal through its stable key into this unit's shared node table.
    fn root(&self, shape: &StoredShape, root: i64) -> Result<usize, PlanError> {
        let key = child_key(&shape.spelling_graph, root)?;
        self.identities
            .get(key)
            .copied()
            .ok_or_else(|| super::refused(key, "missing shared spelling node"))
    }

    /// Compare structural roots by their verified global identities when equal declarations use different local
    /// ordinals.
    pub(super) fn same_spelling(
        &self,
        left: &StoredShape,
        left_root: Option<i64>,
        right: &StoredShape,
        right_root: Option<i64>,
    ) -> Result<bool, PlanError> {
        Ok(left_root.map(|root| self.root(left, root)).transpose()?
            == right_root.map(|root| self.root(right, root)).transpose()?)
    }

    /// Name metadata sharing by its persistent selector, or by the closed structural graph identity when available.
    pub(super) fn declaration_key(
        &self,
        shape: &'a StoredShape,
        declaration: &'a ShapeDeclaration,
    ) -> Result<Option<(&'a str, bool)>, PlanError> {
        if let Some(selector) = &declaration.selector {
            return Ok(Some((selector, true)));
        }
        declaration
            .spelling
            .map(|root| child_key(&shape.spelling_graph, root).map(|key| (key, false)))
            .transpose()
    }

    /// Refer to a deferred root without evaluating it; absent target-dependent spellings stay absent.
    pub(super) fn spelling(
        &self,
        shape: &StoredShape,
        root: Option<i64>,
        span: Span,
    ) -> Result<Box<ast::Expr>, PlanError> {
        let Some(root) = root else {
            return Ok(optional_text(&None, span));
        };
        let root = self.root(shape, root)?;
        let reference = expression(
            ast::ExprKind::AddrOf(
                ast::BorrowKind::Ref,
                ast::Mutability::Not,
                local(&lazy_name(root), span),
            ),
            span,
        );
        Ok(call(
            &["core", "option", "Option", RUST_OPTION_SOME_SYMBOL],
            thin_vec![call(
                &["incan_std_primitives", "frozen", "FrozenStr", "deferred"],
                thin_vec![reference],
                span,
            )],
            span,
        ))
    }

    /// Emit one shared graph and one lazy cell per observed root after checking the retained planned renderer ABI.
    pub(super) fn emit(&self, plan: &Plan, span: Span, items: &mut Vec<Box<ast::Item>>) -> Result<(), PlanError> {
        if self.roots.is_empty() {
            return Ok(());
        }
        renderer(plan)?;
        let texts = frozen_list(self.texts.iter().map(|text| frozen_text(text, span)).collect(), span);
        items.push(super::static_shape(TEXTS, &list(PlanType::FrozenStr), texts, span));
        let rows = self
            .nodes
            .iter()
            .map(|node| self.row(node, span))
            .collect::<Result<ThinVec<_>, _>>()?;
        items.push(super::static_shape(
            NODES,
            &list(list(PlanType::Int)),
            frozen_list(rows, span),
            span,
        ));
        for (&root, &type_name) in &self.roots {
            let name = lazy_name(root);
            let thunk = format!("{name}_initialize");
            let index = i64::try_from(root).map_err(|_| super::refused(&name, "spelling node limit"))?;
            let value = expression(
                ast::ExprKind::Call(
                    local(SHAPE_TEXT_RENDERER, span),
                    thin_vec![
                        local(TEXTS, span),
                        local(NODES, span),
                        integer(index, span),
                        frozen_text(type_name, span),
                    ],
                ),
                span,
            );
            items.push(accessor_item(&thunk, &PlanType::String, value, span));
            items.push(lazy_static(&name, &thunk, &PlanType::String, span));
        }
        Ok(())
    }

    /// Encode checked instructions with global child ordinals; no expanded spelling enters emitted literals.
    fn row(&self, registered: &Registered<'_>, span: Span) -> Result<Box<ast::Expr>, PlanError> {
        let mut row = Vec::new();
        match &registered.node.value {
            ShapeText::Text(text) => row.extend([0, self.literal(text)?]),
            ShapeText::Sequence(prefix, separator, suffix, children) => {
                row.extend([
                    1,
                    self.literal(prefix)?,
                    self.literal(separator)?,
                    self.literal(suffix)?,
                ]);
                self.children(registered.owner, children, &mut row)?;
            }
            ShapeText::Nominal(child) => {
                row.push(2);
                self.children(registered.owner, &[*child], &mut row)?;
            }
            ShapeText::Union(children) => {
                row.push(3);
                self.children(registered.owner, children, &mut row)?;
            }
            ShapeText::Unavailable => row.push(4),
        }
        Ok(frozen_list(
            row.into_iter().map(|value| integer(value, span)).collect(),
            span,
        ))
    }

    /// Translate a short literal reference after the single collection pass has authenticated its presence.
    fn literal(&self, text: &str) -> Result<i64, PlanError> {
        self.literals
            .get(text)
            .copied()
            .ok_or_else(|| super::refused(text, "missing shared spelling literal"))
    }

    /// Translate each local child once while retaining the compiler's sequence and union member order.
    fn children(&self, owner: &[ShapeTextNode], children: &[i64], row: &mut Vec<i64>) -> Result<(), PlanError> {
        for &child in children {
            let key = child_key(owner, child)?;
            let index = self
                .identities
                .get(key)
                .ok_or_else(|| super::refused(key, "missing spelling child"))?;
            row.push(i64::try_from(*index).map_err(|_| super::refused(key, "spelling child limit"))?);
        }
        Ok(())
    }
}

/// Normalize child references before comparing repeated graph identities from different local tables.
fn normalize<'a>(owner: &'a [ShapeTextNode], value: &'a ShapeText) -> Result<Normalized<'a>, PlanError> {
    let children = |indices: &[i64]| -> Result<Vec<&'a str>, PlanError> {
        indices.iter().map(|&index| child_key(owner, index)).collect()
    };
    Ok(match value {
        ShapeText::Text(text) => Normalized::Text(text),
        ShapeText::Sequence(prefix, separator, suffix, indices) => {
            Normalized::Sequence(prefix, separator, suffix, children(indices)?)
        }
        ShapeText::Nominal(index) => Normalized::Nominal(child_key(owner, *index)?),
        ShapeText::Union(indices) => Normalized::Union(children(indices)?),
        ShapeText::Unavailable => Normalized::Unavailable,
    })
}

/// Refuse negative or out-of-range references instead of interpreting them as a different instruction.
fn child_key(owner: &[ShapeTextNode], index: i64) -> Result<&str, PlanError> {
    usize::try_from(index)
        .ok()
        .and_then(|index| owner.get(index))
        .map(|node| node.key.as_str())
        .ok_or_else(|| super::refused("stored spelling", "invalid checked spelling child index"))
}

/// Check the exact local forwarder whose normal call body retains and redirects the Incan renderer.
fn renderer(plan: &Plan) -> Result<(), PlanError> {
    let parameters = [
        list(PlanType::FrozenStr),
        list(list(PlanType::Int)),
        PlanType::Int,
        PlanType::FrozenStr,
    ];
    let mut selected = plan
        .functions
        .iter()
        .filter(|function| function.name == SHAPE_TEXT_RENDERER);
    let function = selected
        .next()
        .ok_or_else(|| super::refused(SHAPE_TEXT_RENDERER, "missing spelling renderer"))?;
    if selected.next().is_some()
        || function.return_type != PlanType::String
        || !function
            .parameters
            .iter()
            .map(|parameter| &parameter.ty)
            .eq(parameters.iter())
    {
        return Err(super::refused(
            SHAPE_TEXT_RENDERER,
            "invalid spelling renderer signature",
        ));
    }
    Ok(())
}

/// Use the ordinary frozen-list carrier for both the shared literal table and its integer instruction rows.
pub(super) fn list(element: PlanType) -> PlanType {
    PlanType::FrozenCollection(collections::as_str(CollectionTypeId::FrozenList).into(), vec![element])
}

/// Name a cell independently of which accessor first selected the root.
fn lazy_name(root: usize) -> String {
    format!("__incan_shape_text_{root}")
}

/// Declare the native const lifetime boundary over a standard lazy cell initialized by a named zero-input thunk.
pub(super) fn lazy_static(name: &str, thunk: &str, ty: &PlanType, span: Span) -> Box<ast::Item> {
    let mut path = global_path(&["std", "sync", "LazyLock"], span);
    if let Some(segment) = path.segments.last_mut() {
        segment.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: thin_vec![ast::AngleBracketedArg::Arg(ast::GenericArg::Type(
                crate::declarations::ty(ty, span)
            ))],
        })));
    }
    crate::declarations::item(
        ast::ItemKind::Static(Box::new(ast::StaticItem {
            ident: ident(name, span),
            ty: path_ty(path, span),
            safety: ast::Safety::Default,
            mutability: ast::Mutability::Not,
            expr: Some(call(
                &["std", "sync", "LazyLock", "new"],
                thin_vec![local(thunk, span)],
                span,
            )),
            define_opaque: None,
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}
