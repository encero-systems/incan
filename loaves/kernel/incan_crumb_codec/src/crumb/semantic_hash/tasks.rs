// Stack-independent canonical spelling construction; tasks borrow the caller's finite TypeNode tree.

/// One continuation carries borrowed inputs or small grammar tokens, never another copy of a type subtree.
enum SpellingTask<'input> {
    Node(&'input Node, bool),
    Closed(&'input Node),
    Restore(Vec<&'input str>),
    Leave(usize),
    Fields(&'input [Shape], bool),
    Decorate(String, String),
    Compose(String, &'static str, &'static str, usize, Option<bool>),
    Nominal(usize, usize),
}

impl<'input, 'budget> SpellingBuilder<'input, 'budget> {
    /// Complete child plans before assembly on one explicit stack, balancing logical depth even on failure.
    fn spell(
        &mut self,
        node: &'input Node,
        nominal: bool,
        active: &mut Vec<&'input str>,
    ) -> Result<usize, &'static str> {
        let original = active.len();
        let mut entered = 0usize;
        let result = (|| {
            self.task_capacity(1)?;
            let mut tasks = vec![SpellingTask::Node(node, nominal)];
            let mut values = Vec::new();
            while let Some(task) = tasks.pop() {
                match task {
                    SpellingTask::Node(node, nominal) => {
                        if let Some(budget) = self.budget.as_deref_mut() {
                            budget.elements(1)?;
                            budget.enter()?;
                        }
                        entered += 1;
                        self.graph.record_node();
                        self.task_capacity(1)?;
                        tasks.push(SpellingTask::Leave(active.len()));
                        self.schedule_node(node, nominal, active, &mut tasks, &mut values)?;
                    }
                    SpellingTask::Closed(node) => {
                        self.task_capacity(2)?;
                        tasks.push(SpellingTask::Restore(std::mem::take(active)));
                        tasks.push(SpellingTask::Node(node, true));
                    }
                    SpellingTask::Restore(previous) => *active = previous,
                    SpellingTask::Leave(length) => {
                        active.truncate(length);
                        if let Some(budget) = self.budget.as_deref_mut() {
                            budget.leave();
                        }
                        entered -= 1;
                    }
                    SpellingTask::Fields(fields, nominal) => self.schedule_fields(fields, nominal, &mut tasks)?,
                    SpellingTask::Decorate(prefix, suffix) => {
                        let child = values.pop().ok_or("invalid_cell")?;
                        values.push(self.compose(&prefix, &[child], "", &suffix)?);
                    }
                    SpellingTask::Compose(prefix, separator, suffix, count, union) => {
                        let start = values.len().checked_sub(count).ok_or("invalid_cell")?;
                        let mut parts = values.split_off(start);
                        if let Some(nominal) = union {
                            parts = self.union_order(parts, nominal)?;
                        }
                        values.push(self.compose(&prefix, &parts, separator, suffix)?);
                    }
                    SpellingTask::Nominal(stem, count) => {
                        let start = values.len().checked_sub(count).ok_or("invalid_cell")?;
                        let parts = values.split_off(start);
                        let arguments = self.compose("<", &parts, ",", ">")?;
                        values.push(self.group(vec![stem, arguments])?);
                    }
                }
            }
            if values.len() != 1 {
                return Err("invalid_cell");
            }
            values.pop().ok_or("invalid_cell")
        })();
        // Failed continuations never leave the caller's shared logical depth or nominal context entered.
        for _ in 0..entered {
            if let Some(budget) = self.budget.as_deref_mut() {
                budget.leave();
            }
        }
        active.truncate(original);
        result
    }

    /// Validate one input occurrence and schedule only its immediate children; no branch calls spelling recursively.
    fn schedule_node(
        &mut self,
        node: &'input Node,
        nominal: bool,
        active: &mut Vec<&'input str>,
        tasks: &mut Vec<SpellingTask<'input>>,
        values: &mut Vec<usize>,
    ) -> Result<(), &'static str> {
        if self.budget.is_some() && matches!(node, Node::Record(..) | Node::Enum(..) | Node::Recursive(..)) {
            return Err("invalid_cell");
        }
        match node {
            Node::Scalar(kind) => values.push(self.atom(Cow::Borrowed(kind.as_bytes()))?),
            Node::Decimal(precision, scale)
                if *precision > 0 && *precision <= 38 && *scale >= 0 && scale <= precision =>
            {
                values.push(self.atom(Cow::Owned(format!("decimal<{precision},{scale}>").into_bytes()))?);
            }
            Node::Decimal(..) => return Err("invalid_cell"),
            Node::Container(kind, items) => {
                let valid = match kind.as_str() {
                    "list" | "set" | "option" => items.len() == 1,
                    "map" => items.len() == 2,
                    "union" => !items.is_empty(),
                    "tuple" => true,
                    _ => false,
                };
                if !valid {
                    return Err("invalid_cell");
                }
                self.task_capacity(items.len().checked_add(1).ok_or("limit_exceeded")?)?;
                tasks.push(SpellingTask::Compose(
                    format!("{kind}<"),
                    ",",
                    ">",
                    items.len(),
                    (kind == "union").then_some(nominal),
                ));
                tasks.extend(items.iter().rev().map(|item| SpellingTask::Node(item, nominal)));
            }
            Node::Nominal(kind, identity, arguments) if nominal && identity.len() == 6 => {
                if let Some(budget) = self.budget.as_deref_mut() {
                    budget.bytes(kind.len().checked_add(13).ok_or("limit_exceeded")?)?;
                }
                let stem = self.atom(Cow::Owned(format!("{kind}@{}", hex_string(identity)).into_bytes()))?;
                if arguments.is_empty() {
                    values.push(stem);
                } else {
                    self.task_capacity(arguments.len().checked_add(1).ok_or("limit_exceeded")?)?;
                    tasks.push(SpellingTask::Nominal(stem, arguments.len()));
                    tasks.extend(arguments.iter().rev().map(SpellingTask::Closed));
                }
            }
            Node::Nominal(..) => return Err("invalid_cell"),
            Node::Record(key, fields) => {
                self.enter_definition(key, active)?;
                self.task_capacity(1)?;
                tasks.push(SpellingTask::Fields(fields, nominal));
            }
            Node::Enum(key, variants) => {
                self.enter_definition(key, active)?;
                self.schedule_variants(variants, nominal, tasks)?;
            }
            Node::Reference(item) if nominal => {
                self.task_capacity(2)?;
                tasks.push(SpellingTask::Compose("ref<".into(), "", ">", 1, None));
                tasks.push(SpellingTask::Node(item, true));
            }
            Node::Reference(_) => values.push(self.atom(Cow::Borrowed(b"reference"))?),
            Node::Recursive(key) => {
                let offset = active
                    .iter()
                    .rev()
                    .position(|item| *item == key.as_str())
                    .ok_or("invalid_cell")?;
                values.push(self.atom(Cow::Owned(format!("^{offset}").into_bytes()))?);
            }
        }
        Ok(())
    }

    /// Sort exact field identities before scheduling storage children under the same enclosing nominal context.
    fn schedule_fields(
        &mut self,
        fields: &'input [Shape],
        nominal: bool,
        tasks: &mut Vec<SpellingTask<'input>>,
    ) -> Result<(), &'static str> {
        self.allocate(fields.len(), std::mem::size_of::<&Shape>())?;
        let mut ordered: Vec<_> = fields.iter().collect();
        ordered.sort_by(|left, right| left.identity.cmp(&right.identity));
        if ordered.iter().any(|field| field.identity.len() != 6)
            || ordered.windows(2).any(|pair| pair[0].identity == pair[1].identity)
        {
            return Err("invalid_cell");
        }
        self.task_capacity(
            ordered
                .len()
                .checked_mul(2)
                .and_then(|count| count.checked_add(1))
                .ok_or("limit_exceeded")?,
        )?;
        tasks.push(SpellingTask::Compose("record{".into(), ";", "}", ordered.len(), None));
        for field in ordered.into_iter().rev() {
            let canonical = if field.canonical { '1' } else { '0' };
            tasks.push(SpellingTask::Decorate(
                format!("{}:", hex_string(&field.identity)),
                format!(":{canonical}:{}", field.absent),
            ));
            tasks.push(SpellingTask::Node(&field.storage, nominal));
        }
        Ok(())
    }

    /// Enum payloads retain the enum's nominal level; their anonymous record wrappers add no ancestor.
    fn schedule_variants(
        &mut self,
        variants: &'input [(Vec<u8>, Vec<Shape>)],
        nominal: bool,
        tasks: &mut Vec<SpellingTask<'input>>,
    ) -> Result<(), &'static str> {
        self.allocate(variants.len(), std::mem::size_of::<&(Vec<u8>, Vec<Shape>)>())?;
        let mut ordered: Vec<_> = variants.iter().collect();
        ordered.sort_by(|left, right| left.0.cmp(&right.0));
        if ordered.iter().any(|(identity, _)| identity.len() != 6)
            || ordered.windows(2).any(|pair| pair[0].0 == pair[1].0)
        {
            return Err("invalid_cell");
        }
        self.task_capacity(
            ordered
                .len()
                .checked_mul(2)
                .and_then(|count| count.checked_add(1))
                .ok_or("limit_exceeded")?,
        )?;
        tasks.push(SpellingTask::Compose("enum{".into(), ";", "}", ordered.len(), None));
        for (identity, fields) in ordered.into_iter().rev() {
            tasks.push(SpellingTask::Decorate(
                format!("{}:", hex_string(identity)),
                String::new(),
            ));
            tasks.push(SpellingTask::Fields(fields, nominal));
        }
        Ok(())
    }

    /// Completed fragments encode only observable back-reference distances, so exact root identity is a complete key.
    fn union_order(&mut self, parts: Vec<usize>, nominal: bool) -> Result<Vec<usize>, &'static str> {
        self.allocate(parts.len(), std::mem::size_of::<([u8; 32], usize)>())?;
        let mut keyed = Vec::with_capacity(parts.len());
        for part in parts {
            if let Some(budget) = self.budget.as_deref_mut() {
                if !self.graph.has_digest(part) {
                    budget.bytes(self.graph.len(part))?;
                }
                budget.elements(1)?;
            }
            keyed.push((self.graph.digest(part), part));
        }
        keyed.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| self.graph.compare(left.1, right.1)));
        if nominal
            && keyed
                .windows(2)
                .any(|pair| pair[0].0 == pair[1].0 && self.graph.compare(pair[0].1, pair[1].1) == Ordering::Equal)
        {
            return Err("invalid_cell");
        }
        Ok(keyed.into_iter().map(|(_, part)| part).collect())
    }

    /// Definition names scope recursive edges only; they never replace exact retained fragment content.
    fn enter_definition(&self, key: &'input str, active: &mut Vec<&'input str>) -> Result<(), &'static str> {
        if active.contains(&key) {
            return Err("invalid_cell");
        }
        active.push(key);
        Ok(())
    }

    /// Settle each pending task's actual layout and its possible result index before queue construction.
    fn task_capacity(&mut self, count: usize) -> Result<(), &'static str> {
        self.allocate(
            count,
            std::mem::size_of::<SpellingTask<'input>>() + std::mem::size_of::<usize>(),
        )
    }
}

/// Construct the reader's linear-size union tree directly, outside the corpus JSON parser's depth policy.
#[cfg(test)]
fn nested_union_fixture(levels: usize) -> Node {
    let mut node = Node::Scalar("i64".into());
    for _ in 0..levels {
        node = Node::Container(
            "union".into(),
            vec![Node::Scalar("i64".into()), Node::Container("list".into(), vec![node])],
        );
    }
    node
}

/// Dismantle an owned test input iteratively so a recursive derived destructor does not hide the speller's result.
#[cfg(test)]
fn drop_spelling_fixture(root: Node) {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        match node {
            Node::Container(_, items) | Node::Nominal(_, _, items) => pending.extend(items),
            Node::Record(_, fields) => pending.extend(fields.into_iter().map(|field| field.storage)),
            Node::Enum(_, variants) => {
                for (_, fields) in variants {
                    pending.extend(fields.into_iter().map(|field| field.storage));
                }
            }
            Node::Reference(item) => pending.push(*item),
            Node::Scalar(_) | Node::Decimal(..) | Node::Recursive(_) => {}
        }
    }
}

/// Extend the existing grammar control with actual preparation/digest counts, deep dispatch and contextual bytes.
#[cfg(test)]
fn verify_spelling_stack_controls() -> Result<(), &'static str> {
    let mut observed = Vec::new();
    for levels in [200, 400] {
        let node = nested_union_fixture(levels);
        let plan = selector_plan(&node).ok_or("nested union fixture was refused")?;
        let counts = plan.work_counts();
        assert_eq!(counts.0, levels * 3 + 1);
        assert_eq!(counts.1, levels + 1);
        assert!(counts.2 > counts.0 && counts.3 > plan.len());
        assert_eq!(
            plan.render().ok_or("nested union render was refused")?.len(),
            3 + levels * 17
        );
        observed.push(counts);
        drop(plan);
        drop_spelling_fixture(node);
    }
    assert!(observed[1].0 <= observed[0].0 * 2);
    assert!(observed[1].1 <= observed[0].1 * 2);
    // Distinct growing member spellings require their complete SHA inputs; do not call this cursor work linear.
    assert!(observed[1].2 > observed[0].2 * 2);
    assert!(observed[1].3 > observed[0].3 * 2);

    let mut deep = Node::Scalar("i64".into());
    for _ in 0..10_000 {
        deep = Node::Container("list".into(), vec![deep]);
    }
    let plan = selector_plan(&deep).ok_or("deep unary-list fixture was refused")?;
    assert_eq!(plan.work_counts().0, 10_001);
    assert_eq!(plan.work_counts().1, 0);
    assert_eq!(plan.render().ok_or("deep unary-list render was refused")?.len(), 60_003);
    drop(plan);
    drop_spelling_fixture(deep);

    // These are two separately owned tiny input occurrences; exact fragment identity shares their finished digests.
    let shared = Node::Container("tuple".into(), vec![nested_union_fixture(1), nested_union_fixture(1)]);
    assert_eq!(
        selector_plan(&shared)
            .ok_or("shared closed fixture was refused")?
            .work_counts()
            .1,
        2
    );
    let field = |identity: &[u8], storage: Node| Shape {
        identity: identity.to_vec(),
        storage,
        canonical: true,
        absent: 'r',
    };
    let branch = || {
        Node::Container(
            "union".into(),
            vec![
                Node::Scalar("i64".into()),
                Node::Container("list".into(), vec![Node::Recursive("Outer".into())]),
            ],
        )
    };
    let recursive = Node::Record(
        "Outer".into(),
        vec![field(
            b"aaaaaa",
            Node::Container(
                "union".into(),
                vec![
                    Node::Scalar("string".into()),
                    Node::Container("option".into(), vec![branch()]),
                ],
            ),
        )],
    );
    assert_eq!(
        shape_spelling(&recursive).as_deref(),
        Some("record{616161616161:union<string,option<union<i64,list<^0>>>>:1:r}")
    );
    let contexts = Node::Record(
        "Outer".into(),
        vec![
            field(b"aaaaaa", branch()),
            field(
                b"bbbbbb",
                Node::Record("Inner".into(), vec![field(b"aaaaaa", branch())]),
            ),
        ],
    );
    let plan = spelling_plan(&contexts, false, None).map_err(|_| "recursive context fixture was refused")?;
    assert_eq!(plan.work_counts().1, 3);
    assert_eq!(
        plan.render().as_deref(),
        Some(
            "record{616161616161:union<i64,list<^0>>:1:r;626262626262:record{616161616161:union<list<^1>,i64>:1:r}:1:r}"
        )
    );
    Ok(())
}
