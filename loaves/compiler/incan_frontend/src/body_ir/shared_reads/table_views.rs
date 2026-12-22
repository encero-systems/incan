//! Lists of a dictionary's keys or values that their frame only asks about.
//!
//! `table.keys()` and `table.values()` make a list that owns a copy of every key or value. A frame that only measures
//! that list, searches it or loops over it gets the same answers from the dictionary, as long as the dictionary stays
//! unchanged until the last question. So the dictionary answers them, and nothing makes the list (RFC 164).
//!
//! Any other use of the list, such as an index, a sort or a call that takes it, needs the list itself and keeps it.

use std::sync::Arc;

use incan_lang::lang::builtins::BuiltinFnId;
use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::{AbiV0RuntimeRequirement, HirSourceSpan};

use super::ended_loans::nested_lists;
use super::lookup_reads::{Frame, mentions, operand_mentions, visit_lists};
use super::loop_reads::ItemPoll;
use super::match_reads::lendable_value;
use super::{
    HashMap, HashSet, IncanPrimitiveType, IncanType, bir, place_type, readonly, walk, walk_frames, walk_neighbors,
};

/// Which part of each entry a list holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Keys,
    Values,
}

/// The dictionary behind a list, its type, and the part of its entries that the list holds.
#[derive(Clone)]
struct View {
    table: bir::Place,
    ty: IncanType,
    part: Part,
}

/// What a statement does with a list that a dictionary can answer for.
enum Question {
    /// Give the list its source name.
    Name(bir::LocalId),
    /// `len(names)` or `bool(names)`.
    Measure,
    /// `name in names` or `name not in names`.
    Find,
    /// Start a loop over the list, with this iterator.
    Walk(bir::LocalId),
}

/// The lists of one body that their dictionaries answer for.
#[derive(Default)]
struct Views {
    /// Each such list, by the call's temporary and by its source name.
    lists: HashMap<bir::LocalId, View>,
    /// The iterator of each loop over one of them.
    walks: HashMap<bir::LocalId, View>,
}

/// Ask the dictionary what a body asks of its `keys()` and `values()` lists, where the body only asks.
pub(super) fn read_tables(frame: &Frame<'_>) -> Option<bir::Body> {
    let mut views = Views::default();
    walk_frames(&frame.body.block.stmts, &mut |statements| {
        visit_lists(statements, &mut |list| {
            for index in 0..list.len() {
                if let Some(found) = frame.view(list, index) {
                    views.lists.extend(found.lists);
                    views.walks.extend(found.walks);
                }
            }
        });
    });
    if views.lists.is_empty() {
        return None;
    }
    let mut body = frame.body.clone();
    for (iterator, view) in &views.walks {
        if let Some(local) = body.locals.get_mut(iterator.index()) {
            local.ty = view.ty.clone();
        }
    }
    let mut block = std::mem::take(&mut Arc::make_mut(&mut body.block).stmts);
    Rewrite {
        views: &views,
        body: &mut body,
    }
    .statements(&mut block);
    Arc::make_mut(&mut body.block).stmts = block;
    Some(body)
}

impl Frame<'_> {
    /// The list that the statement at `index` makes of a dictionary's keys or values, when the dictionary can answer
    /// everything that the body asks of it.
    ///
    /// 1. Follow the list through the later statements, with those nested in them. Any other use refuses.
    /// 2. Require that no other statement of the body reaches the list.
    /// 3. Require that the dictionary is only read until the last question.
    fn view(&self, list: &[bir::Statement], index: usize) -> Option<Views> {
        let (view, made) = self.table_list(list.get(index)?)?;
        let rest = list.get(index + 1..)?;
        // 1. Follow the list.
        let mut names = HashSet::from([made]);
        let mut walks = Vec::new();
        let (mut asked, mut questions, mut answered) = (1, 0, true);
        walk_neighbors(rest, &mut |statement, next| match question(statement, next, &names) {
            Some(Question::Name(name)) => {
                answered &= self.ty(name) == self.ty(made) && self.writes(name) == 1 && names.insert(name);
                asked += 2;
            }
            Some(question) => {
                answered &= self.answers(&question, &view);
                asked += 1;
                questions += 1;
                walks.extend(match question {
                    Question::Walk(iterator) => Some(iterator),
                    _ => None,
                });
            }
            None => {}
        });
        if !answered || questions == 0 {
            return None;
        }
        // 2. Nothing else reaches the list, or an iterator over it.
        let reached = |known: &dyn Fn(bir::LocalId) -> bool| {
            let mut count = 0;
            walk_frames(&self.body.block.stmts, &mut |statements| {
                count += statements
                    .iter()
                    .map(|statement| mentions(statement, known))
                    .sum::<usize>();
            });
            count
        };
        if reached(&|local| names.contains(&local)) != asked
            || walks.iter().any(|iterator| reached(&|local| local == *iterator) != 2)
        {
            return None;
        }
        // 3. The dictionary stays.
        let used = rest
            .iter()
            .rposition(|statement| mentions(statement, &|local| names.contains(&local)) > 0)?;
        let stays = view
            .table
            .projection
            .iter()
            .all(|step| matches!(step, bir::PlaceElem::Field { .. }));
        let last = match question(rest.get(used)?, rest.get(used + 1), &names) {
            Some(Question::Walk(_)) => used + 1,
            _ => used,
        };
        let kept = match view.table.local_id() {
            // A dictionary that an index selects is read again only by the statement that follows.
            Some(root) => (stays || (used == 0 && questions == 1)) && self.only_reads(root, rest.get(..=last)?),
            None => used == 0 && questions == 1 && walks.is_empty() && view.part == Part::Keys,
        };
        kept.then(|| Views {
            lists: names.into_iter().map(|name| (name, view.clone())).collect(),
            walks: walks.into_iter().map(|iterator| (iterator, view.clone())).collect(),
        })
    }

    /// The dictionary and the list temporary of a statement that collects a dictionary's keys or values.
    fn table_list(&self, statement: &bir::Statement) -> Option<(View, bir::LocalId)> {
        let bir::StatementKind::Call {
            destination: Some(destination),
            callee: bir::Callee::Method(target),
            args,
            ..
        } = &statement.kind
        else {
            return None;
        };
        let [receiver] = args.as_slice() else { return None };
        let bir::Operand::Place(table) = receiver.as_one()? else {
            return None;
        };
        let part = match target.builtin_dict()? {
            DictMethodId::Keys => Part::Keys,
            DictMethodId::Values => Part::Values,
            _ => return None,
        };
        if table.fact != bir::OwnershipFact::Borrow {
            return None;
        }
        let ty = match place_type(&table.place, &self.body.locals, self.field_types)? {
            IncanType::Ref(owner) | IncanType::RefMut(owner) => *owner,
            ty => ty,
        };
        let made = destination.local_id().filter(|_| destination.projection.is_empty())?;
        ty.collection_arguments(CollectionTypeId::Dict)?;
        Some((
            View {
                table: table.place.clone(),
                ty,
                part,
            },
            made,
        ))
    }

    /// Whether the dictionary answers a question about its list without a copy. A loop over the values reads each one
    /// by its key, so the key needs a shared form.
    fn answers(&self, question: &Question, view: &View) -> bool {
        let Some([key, _]) = view.ty.collection_arguments(CollectionTypeId::Dict) else {
            return false;
        };
        match question {
            Question::Name(_) | Question::Measure => true,
            Question::Find | Question::Walk(_) => {
                view.part == Part::Keys || copies_freely(key) || lendable_value(key, &self.body.named_type_identities)
            }
        }
    }

    /// Whether these statements only read the storage that `root` owns, and leave it alive.
    fn only_reads(&self, root: bir::LocalId, statements: &[bir::Statement]) -> bool {
        let mut dropped = false;
        walk(statements, &mut |statement| {
            dropped |= matches!(statement.kind, bir::StatementKind::Drop { local } if local == root);
        });
        !dropped && readonly(statements, &self.context(root))
    }
}

/// Whether a read of this type takes an independent value.
fn copies_freely(ty: &IncanType) -> bool {
    ty.abi_v0_facts().ownership.is_trivially_copy()
}

/// Classify a statement's one use of a list in `names`.
fn question(
    statement: &bir::Statement,
    next: Option<&bir::Statement>,
    names: &HashSet<bir::LocalId>,
) -> Option<Question> {
    match &statement.kind {
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(source),
        } if whole_list(source, names) => {
            let local = place.local_id().filter(|_| place.projection.is_empty())?;
            if let Some(bir::StatementKind::Loop { body }) = next.map(|next| &next.kind)
                && ItemPoll::of(body).is_some_and(|poll| poll.iterator == local && !poll.reads_values())
            {
                return Some(Question::Walk(local));
            }
            matches!(source, bir::Operand::Place(read) if read.fact == bir::OwnershipFact::Move)
                .then_some(Question::Name(local))
        }
        bir::StatementKind::Call { callee, args, .. } => match (callee, args.as_slice()) {
            (bir::Callee::Function(bir::CallableTarget::Named(target)), [list]) => {
                let measures = matches!(target.builtin, Some(BuiltinFnId::Len | BuiltinFnId::Bool));
                (measures && whole_list(list.as_one()?, names)).then_some(Question::Measure)
            }
            (bir::Callee::Helper(bir::HelperOp::ListContains | bir::HelperOp::ListNotContains), [list, needle]) => {
                let needle = needle.as_one()?;
                let settled = operand_mentions(needle, &|local| names.contains(&local)) == 0
                    && !matches!(needle, bir::Operand::Place(read) if read.place.projection.iter().any(|step| {
                        !matches!(step, bir::PlaceElem::Field { .. })
                    }));
                (settled && whole_list(list.as_one()?, names)).then_some(Question::Find)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether an operand reads one of these lists whole.
fn whole_list(operand: &bir::Operand, names: &HashSet<bir::LocalId>) -> bool {
    matches!(operand, bir::Operand::Place(read)
        if read.place.projection.is_empty() && read.place.local_id().is_some_and(|local| names.contains(&local)))
}

/// Puts the dictionary in the place of each list that it answers for.
struct Rewrite<'a> {
    views: &'a Views,
    body: &'a mut bir::Body,
}

impl Rewrite<'_> {
    /// Rewrite a statement list and each list nested in it, those of a closure's own frame included.
    fn statements(&mut self, statements: &mut Vec<bir::Statement>) {
        for mut statement in std::mem::take(statements) {
            for (nested, _deferred) in nested_lists(&mut statement.kind) {
                self.statements(nested);
            }
            self.statement(statement, statements);
        }
    }

    /// Add what replaces one statement to `out`.
    fn statement(&mut self, mut statement: bir::Statement, out: &mut Vec<bir::Statement>) {
        let span = statement.span;
        match &mut statement.kind {
            bir::StatementKind::Drop { local } if self.views.lists.contains_key(local) => return,
            bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(source),
            } => {
                let list = self.list(source).cloned();
                match place.local_id() {
                    Some(iterator) if self.views.walks.contains_key(&iterator) => {
                        if let Some(view) = list {
                            *source = borrowed(view.table);
                        }
                    }
                    // The list has no storage, so its source name has none either.
                    Some(name) if list.is_some() && self.views.lists.contains_key(&name) => return,
                    _ => {}
                }
            }
            bir::StatementKind::Loop { body } => self.read_values(body, span),
            bir::StatementKind::Call {
                destination,
                callee,
                args,
                ..
            } => {
                let made = destination.as_ref().and_then(bir::Place::local_id);
                if matches!(callee, bir::Callee::Method(_)) && made.is_some_and(|it| self.views.lists.contains_key(&it))
                {
                    return;
                }
                let Some(view) = args.first().and_then(|list| self.list(list.as_one()?)).cloned() else {
                    out.push(statement);
                    return;
                };
                if let bir::Callee::Helper(operation) = callee {
                    let absent = *operation == bir::HelperOp::ListNotContains;
                    if view.part == Part::Values {
                        if let (Some(found), Some(needle)) = (destination.clone(), args.pop()) {
                            self.search(view, absent, found, needle, span, out);
                        }
                        return;
                    }
                    *operation = if absent {
                        bir::HelperOp::DictNotContainsKey
                    } else {
                        bir::HelperOp::DictContainsKey
                    };
                    let requirement = *operation;
                    self.require(requirement);
                }
                if let Some(list) = args.first_mut() {
                    *list = bir::ArgumentElement::One(borrowed(view.table));
                }
            }
            _ => {}
        }
        out.push(statement);
    }

    /// The view that an operand reads whole.
    fn list(&self, operand: &bir::Operand) -> Option<&View> {
        let bir::Operand::Place(read) = operand else {
            return None;
        };
        self.views
            .lists
            .get(&read.place.local_id()?)
            .filter(|_| read.place.projection.is_empty())
    }

    /// Let a loop over a dictionary's values poll its keys and read each value by its key.
    fn read_values(&mut self, block: &mut bir::Block, span: HirSourceSpan) {
        let Some(poll) = ItemPoll::of(block) else { return };
        let (iterator, item) = (poll.iterator, poll.polled);
        let Some(view) = self.views.walks.get(&iterator).filter(|view| view.part == Part::Values) else {
            return;
        };
        let Some([key, _]) = view.ty.collection_arguments(CollectionTypeId::Dict) else {
            return;
        };
        let key = self.temporary(key.clone(), block.scope, span);
        if let Some(bir::StatementKind::IterNext { destination, .. }) =
            block.stmts.first_mut().map(|statement| &mut statement.kind)
        {
            *destination = bir::Place::from_local(key);
        }
        block.stmts.insert(1, entry_read(item, iterator, key, span));
    }

    /// Search a dictionary's values for `needle` in a loop that ends at the first match.
    fn search(
        &mut self,
        view: View,
        absent: bool,
        found: bir::Place,
        needle: bir::ArgumentElement,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) {
        let (Some([key, value]), Some(needle)) = (
            view.ty.collection_arguments(CollectionTypeId::Dict),
            needle.as_one().cloned(),
        ) else {
            return;
        };
        let outer = found
            .local_id()
            .and_then(|local| self.body.locals.get(local.index()))
            .map_or(self.body.block.scope, |local| local.scope);
        let scope = self.scope(outer, span);
        let iterator = self.temporary(view.ty.clone(), outer, span);
        let [key, item] = [key, value].map(|ty| self.temporary(ty.clone(), scope, span));
        let equal = self.temporary(IncanType::Primitive(IncanPrimitiveType::Bool), scope, span);
        let mut statement = |kind| bir::Statement { kind, span };
        // A literal is built once, before the loop.
        let mut literal = None;
        let needle = match needle {
            bir::Operand::Place(read) => read.place,
            constant => {
                let local = self.temporary(value.clone(), outer, span);
                literal = Some(local);
                out.push(statement(assign(local, constant)));
                bir::Place::from_local(local)
            }
        };
        let copied = copies_freely(value);
        let read = |place| {
            if copied {
                bir::Operand::place(place, bir::OwnershipFact::Copy, false)
            } else {
                borrowed(place)
            }
        };
        let sides = [read(bir::Place::from_local(item)), read(needle)];
        let result = Some(bir::Place::from_local(equal));
        let compare = if *value == IncanType::Primitive(IncanPrimitiveType::Str) {
            self.require(bir::HelperOp::StrEq);
            bir::StatementKind::Call {
                destination: result,
                callee: bir::Callee::Helper(bir::HelperOp::StrEq),
                args: sides.map(bir::ArgumentElement::One).into(),
                may_panic: false,
            }
        } else {
            let [item, needle] = sides;
            bir::StatementKind::Assign {
                place: bir::Place::from_local(equal),
                rvalue: bir::Rvalue::BinaryOp(bir::BinOp::Eq, item, needle),
            }
        };
        let answer = |place: bir::Place, value| bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Constant(bir::Constant::Bool(value))),
        };
        let matched = bir::Block {
            scope,
            stmts: vec![
                statement(answer(found.clone(), !absent)),
                statement(bir::StatementKind::Break { value: None }),
            ],
        };
        let poll = bir::StatementKind::IterNext {
            destination: bir::Place::from_local(key),
            iterator: bir::Operand::place(bir::Place::from_local(iterator), bir::OwnershipFact::MutBorrow, false),
            protocol: bir::IterProtocol::Builtin,
        };
        let search = bir::Block {
            scope,
            stmts: vec![
                statement(poll),
                entry_read(item, iterator, key, span),
                statement(compare),
                statement(bir::StatementKind::If {
                    cond: bir::Operand::place(bir::Place::from_local(equal), bir::OwnershipFact::Copy, true),
                    then_block: matched,
                    else_block: None,
                }),
            ],
        };
        out.push(statement(answer(found, absent)));
        out.push(statement(assign(iterator, borrowed(view.table))));
        out.push(statement(bir::StatementKind::Loop { body: search }));
        out.push(statement(bir::StatementKind::Drop { local: iterator }));
        out.extend(literal.map(|local| statement(bir::StatementKind::Drop { local })));
    }

    /// Add a temporary to the body.
    fn temporary(&mut self, ty: IncanType, scope: bir::ScopeId, span: HirSourceSpan) -> bir::LocalId {
        let id = bir::LocalId(self.body.locals.len() as u32);
        self.body.locals.push(bir::LocalDecl {
            id,
            name: None,
            identity: None,
            ty,
            inferred_loan: false,
            origin: bir::LocalOrigin::Temporary,
            scope,
            span,
        });
        id
    }

    /// Add a scope to the body, inside `parent`.
    fn scope(&mut self, parent: bir::ScopeId, span: HirSourceSpan) -> bir::ScopeId {
        let id = bir::ScopeId(self.body.scopes.len() as u32);
        self.body.scopes.push(bir::ScopeInfo {
            id,
            parent: Some(parent),
            span,
        });
        id
    }

    /// Record that the body now calls this runtime helper.
    fn require(&mut self, helper: bir::HelperOp) {
        let requirement = AbiV0RuntimeRequirement::RuntimeHelper(helper.as_str().into());
        if !self.body.runtime_requirements.contains(&requirement) {
            self.body.runtime_requirements.push(requirement);
        }
    }
}

/// Lend a whole place.
fn borrowed(place: bir::Place) -> bir::Operand {
    bir::Operand::place(place, bir::OwnershipFact::Borrow, false)
}

/// Store an operand in a whole local.
fn assign(local: bir::LocalId, value: bir::Operand) -> bir::StatementKind {
    bir::StatementKind::Assign {
        place: bir::Place::from_local(local),
        rvalue: bir::Rvalue::Use(value),
    }
}

/// Read the value that a polled key selects, as a loop over `table.values()` does.
fn entry_read(item: bir::LocalId, iterator: bir::LocalId, key: bir::LocalId, span: HirSourceSpan) -> bir::Statement {
    let key = bir::Operand::place(bir::Place::from_local(key), bir::OwnershipFact::Move, true);
    let mut entry = bir::Place::from_local(iterator);
    entry.projection.push(bir::PlaceElem::Index(Box::new(key)));
    bir::Statement {
        kind: assign(item, borrowed(entry)),
        span,
    }
}
