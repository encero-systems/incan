//! Wire rows for checked closure sites and their independently retained capture storage.

use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableArgumentSource, CallableItemFacts, ClosureBranch, ClosureCaptureAccess,
    ClosureCaptureSource, ClosureFrameFacts, ClosureRegion, NominalFrameVersion,
};

use super::super::read_fields;
use super::{Cell, Project, collections};

const ORIGINAL_ITEM_FIELD: u64 = 0x6f726967696e;
use incan_semantics_core::{IncanType, SemanticSourceTargetKind, encode_checked_declaration_identity};

/// Publish the checked named read's target and adapter address.
pub(super) fn project_item(item: &CallableItemFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        encode_checked_declaration_identity(&item.target).project(),
        IncanType::project_list(&item.arguments),
        item.destination.project(),
        item.statement.project(),
        item.start.project(),
        Cell::List(
            item.branches
                .iter()
                .map(|branch| project_closure_branch(branch, version))
                .collect(),
        ),
    ];
    if version.has_decorated_items() {
        fields.push(Cell::Record(vec![(ORIGINAL_ITEM_FIELD, item.original.project())]));
    }
    Cell::Tuple(fields)
}

/// Admit the named callable and its position without consulting executable statements.
pub(super) fn restore_item(value: Cell, version: NominalFrameVersion) -> Result<CallableItemFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace callable item".into());
    };
    let original = if version.has_decorated_items() {
        let Some(Cell::Record(role)) = fields.pop() else {
            return Err("missing namespace callable item role".into());
        };
        let [original] = read_fields(role, [ORIGINAL_ITEM_FIELD])?;
        bool::restore(original)?
    } else {
        false
    };
    let [target, arguments, destination, statement, start, Cell::List(branches)]: [_; 6] = fields
        .try_into()
        .map_err(|_| "invalid namespace callable item fields")?
    else {
        return Err("invalid namespace callable item path".into());
    };
    let target = super::restore_identity(&String::restore(target)?)?;
    if target.kind != SemanticSourceTargetKind::Function {
        return Err("namespace callable item has a nonfunction target".into());
    }
    Ok(CallableItemFacts {
        target,
        original,
        arguments: IncanType::restore_list(arguments)?,
        destination: usize::restore(destination)?,
        statement: usize::restore(statement)?,
        start: usize::restore(start)?,
        branches: branches
            .into_iter()
            .map(|branch| restore_closure_branch(branch, version))
            .collect::<Result<_, _>>()?,
    })
}

/// Bind the closure's helper site and ABI slots without retaining an executable statement.
pub(super) fn project_closure(closure: &ClosureFrameFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        closure.statement.project(),
        closure.start.project(),
        closure.destination.project(),
        usize::project_list(&closure.captures),
        bool::project_list(&closure.defaults),
        closure.consumes.project(),
        closure.send.project(),
        closure.sync.project(),
    ];
    if version.has_shared_closures() {
        fields.push(usize::project_list(&closure.shared_text));
    }
    if version.has_closure_branches() {
        fields.push(Cell::List(
            closure
                .branches
                .iter()
                .map(|branch| project_closure_branch(branch, version))
                .collect(),
        ));
    }
    if version.has_selected_effects() {
        fields.push(collections::project_formats(&closure.formats, version));
    }
    if version.has_capture_sources() {
        fields.push(Cell::List(
            closure
                .capture_sources
                .iter()
                .map(|source| project_capture_source(source, version))
                .collect(),
        ));
    }
    Cell::Tuple(fields)
}

/// Restore the exact declaration of a closure's checked storage independently of its enclosing frame.
pub(super) fn restore_closure(value: Cell, version: NominalFrameVersion) -> Result<ClosureFrameFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace closure site".into());
    };
    let capture_sources = if version.has_capture_sources() {
        let Some(Cell::List(sources)) = fields.pop() else {
            return Err("invalid namespace closure capture sources".into());
        };
        sources
            .into_iter()
            .map(|source| restore_capture_source(source, version))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let formats = if version.has_selected_effects() {
        collections::restore_formats(
            fields.pop().ok_or("missing namespace closure format use list")?,
            version,
        )?
    } else {
        Vec::new()
    };
    let branches = if version.has_closure_branches() {
        let Some(Cell::List(branches)) = fields.pop() else {
            return Err("invalid namespace closure branch list".into());
        };
        branches
            .into_iter()
            .map(|branch| restore_closure_branch(branch, version))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let shared_text = if version.has_shared_closures() {
        let field = fields.pop().ok_or("missing namespace closure capture loans")?;
        usize::restore_list(field)?
    } else {
        Vec::new()
    };
    let [statement, start, destination, captures, defaults, consumes, send, sync] = fields
        .try_into()
        .map_err(|_| "invalid namespace closure declaration fields")?;
    let closure = ClosureFrameFacts {
        branches,
        statement: usize::restore(statement)?,
        start: usize::restore(start)?,
        destination: usize::restore(destination)?,
        captures: usize::restore_list(captures)?,
        shared_text,
        capture_sources,
        defaults: bool::restore_list(defaults)?,
        consumes: bool::restore(consumes)?,
        send: bool::restore(send)?,
        sync: bool::restore(sync)?,
        formats,
    };
    if !closure.shared_text.is_empty()
        && (closure.requires_owned_environment()
            || closure
                .shared_text
                .iter()
                .any(|&ordinal| ordinal >= closure.captures.len())
            || closure.shared_text.windows(2).any(|pair| pair[0] >= pair[1]))
    {
        return Err("invalid namespace closure capture loans".into());
    }
    if closure
        .capture_sources
        .windows(2)
        .any(|pair| pair[0].position >= pair[1].position)
        || closure.capture_sources.iter().any(|source| {
            source.position >= closure.captures.len() || closure.shared_text.binary_search(&source.position).is_ok()
        })
    {
        return Err("invalid namespace closure source captures".into());
    }
    Ok(closure)
}

/// Retain the checked role and match-arm position, with the older boolean conditional encoding unchanged.
pub(super) fn project_closure_branch(branch: &ClosureBranch, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![branch.statement.project()];
    if version.has_capture_sources() {
        let (tag, arm) = match branch.region {
            ClosureRegion::Then => (0usize, None),
            ClosureRegion::Else => (1, None),
            ClosureRegion::Block => (2, None),
            ClosureRegion::Match { arm, body: false } => (3, Some(arm)),
            ClosureRegion::Match { arm, body: true } => (4, Some(arm)),
        };
        fields.extend([tag.project(), arm.project()]);
    } else {
        fields.push((branch.region == ClosureRegion::Else).project());
    }
    Cell::Tuple(fields)
}

/// Restore one nested source position without opening its executable branch.
pub(super) fn restore_closure_branch(value: Cell, version: NominalFrameVersion) -> Result<ClosureBranch, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace closure branch".into());
    };
    let (statement, region) = if version.has_capture_sources() {
        let [statement, tag, arm] = fields
            .try_into()
            .map_err(|_| "invalid namespace closure region fields")?;
        let arm = Option::<usize>::restore(arm)?;
        let region = match (usize::restore(tag)?, arm) {
            (0, None) => ClosureRegion::Then,
            (1, None) => ClosureRegion::Else,
            (2, None) => ClosureRegion::Block,
            (3, Some(arm)) => ClosureRegion::Match { arm, body: false },
            (4, Some(arm)) => ClosureRegion::Match { arm, body: true },
            _ => return Err("invalid namespace closure region selector".into()),
        };
        (statement, region)
    } else {
        let [statement, is_else] = fields
            .try_into()
            .map_err(|_| "invalid namespace closure conditional fields")?;
        let region = if bool::restore(is_else)? {
            ClosureRegion::Else
        } else {
            ClosureRegion::Then
        };
        (statement, region)
    };
    Ok(ClosureBranch {
        statement: usize::restore(statement)?,
        region,
    })
}

/// Preserve the capture's source and checked access independently of the evaluator's binding.
fn project_capture_source(source: &ClosureCaptureSource, version: NominalFrameVersion) -> Cell {
    let access = match source.access {
        ClosureCaptureAccess::Copy => 0usize,
        ClosureCaptureAccess::Move => 1,
        ClosureCaptureAccess::Clone => 2,
        ClosureCaptureAccess::Shared => 3,
        ClosureCaptureAccess::Exclusive => 4,
    };
    let mut fields = vec![source.position.project(), source.source.project(), access.project()];
    if version.has_projected_captures() {
        fields.push(source.dereference.project());
        fields.push(collections::project_fields(&source.fields));
    }
    Cell::Tuple(fields)
}

/// Restore a checked capture source before selecting its native storage.
fn restore_capture_source(value: Cell, version: NominalFrameVersion) -> Result<ClosureCaptureSource, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace closure capture source".into());
    };
    let (dereference, path) = if version.has_projected_captures() {
        let path = collections::restore_fields(fields.pop().ok_or("missing namespace capture fields")?)?;
        let dereference = bool::restore(fields.pop().ok_or("missing namespace capture dereference")?)?;
        (dereference, path)
    } else {
        (false, Vec::new())
    };
    let [position, source, access] = fields
        .try_into()
        .map_err(|_| "invalid namespace closure capture source fields")?;
    let access = match usize::restore(access)? {
        0 => ClosureCaptureAccess::Copy,
        1 => ClosureCaptureAccess::Move,
        2 => ClosureCaptureAccess::Clone,
        3 => ClosureCaptureAccess::Shared,
        4 => ClosureCaptureAccess::Exclusive,
        _ => return Err("invalid namespace closure capture access".into()),
    };
    if (dereference || !path.is_empty())
        && !matches!(access, ClosureCaptureAccess::Shared | ClosureCaptureAccess::Exclusive)
    {
        return Err("namespace projected capture is not a checked loan".into());
    }
    Ok(ClosureCaptureSource {
        position: usize::restore(position)?,
        source: usize::restore(source)?,
        access,
        dereference,
        fields: path,
    })
}

/// Retain the checked call's helper address and the source of its callable storage.
pub(super) fn project_callable_argument(argument: &CallableArgumentFacts, version: NominalFrameVersion) -> Cell {
    let (tag, position) = match argument.source {
        CallableArgumentSource::Closure(position) => (0usize, position),
        CallableArgumentSource::Local(position) => (1, position),
        CallableArgumentSource::ScopedClosure(position) => (2, position),
    };
    let source = if version.has_callable_inputs() {
        Cell::Tuple(vec![tag.project(), position.project()])
    } else {
        position.project()
    };
    let mut fields = vec![
        argument.statement.project(),
        argument.start.project(),
        encode_checked_declaration_identity(&argument.target).project(),
        argument.slot.project(),
        source,
    ];
    if version.has_scoped_callable_arguments() {
        fields.push(Cell::List(
            argument
                .branches
                .iter()
                .map(|branch| project_closure_branch(branch, version))
                .collect(),
        ));
        fields.push(collections::project_fields(&argument.fields));
    }
    Cell::Tuple(fields)
}

/// Restore the checked argument site and callable storage path before selecting its native ABI.
pub(super) fn restore_callable_argument(
    value: Cell,
    version: NominalFrameVersion,
) -> Result<CallableArgumentFacts, String> {
    let Cell::Tuple(mut row) = value else {
        return Err("invalid namespace callable argument".into());
    };
    let (branches, fields) = if version.has_scoped_callable_arguments() {
        let fields = collections::restore_fields(row.pop().ok_or("missing namespace callable argument field path")?)?;
        let Some(Cell::List(branches)) = row.pop() else {
            return Err("invalid namespace callable argument regions".into());
        };
        let branches = branches
            .into_iter()
            .map(|branch| restore_closure_branch(branch, version))
            .collect::<Result<_, _>>()?;
        (branches, fields)
    } else {
        (Vec::new(), Vec::new())
    };
    let [statement, start, target, slot, source] = row
        .try_into()
        .map_err(|_| "invalid namespace callable argument fields")?;
    let source = if version.has_callable_inputs() {
        let Cell::Tuple(selection) = source else {
            return Err("invalid namespace callable source".into());
        };
        let [tag, position] = selection
            .try_into()
            .map_err(|_| "invalid namespace callable source fields")?;
        let position = usize::restore(position)?;
        match usize::restore(tag)? {
            0 => CallableArgumentSource::Closure(position),
            1 => CallableArgumentSource::Local(position),
            2 if version.has_scoped_callable_arguments() => CallableArgumentSource::ScopedClosure(position),
            _ => return Err("invalid namespace callable source kind".into()),
        }
    } else {
        CallableArgumentSource::Closure(usize::restore(source)?)
    };
    Ok(CallableArgumentFacts {
        branches,
        statement: usize::restore(statement)?,
        start: usize::restore(start)?,
        target: super::restore_identity(&String::restore(target)?)?,
        slot: usize::restore(slot)?,
        source,
        fields,
    })
}

/// Check that each argument reads an earlier evaluator or an admitted local through its own checked path.
pub(super) fn invalid_callable_arguments(
    arguments: &[CallableArgumentFacts],
    closures: &[ClosureFrameFacts],
    invalid_slot: impl Fn(usize) -> bool,
) -> bool {
    arguments
        .windows(2)
        .any(|pair| pair[0].lexical_address().cmp(pair[1].lexical_address()).is_gt())
        || arguments.iter().any(|argument| match argument.source {
            CallableArgumentSource::Local(slot) => invalid_slot(slot),
            CallableArgumentSource::Closure(source) => {
                !argument.branches.is_empty()
                    || !argument.fields.is_empty()
                    || source >= argument.statement
                    || closures
                        .binary_search_by_key(&source, ClosureFrameFacts::root_statement)
                        .ok()
                        .is_none_or(|position| !closures[position].branches.is_empty())
            }
            CallableArgumentSource::ScopedClosure(source) => {
                argument.branches.is_empty()
                    || !argument.fields.is_empty()
                    || closures
                        .get(source)
                        .is_none_or(|site| site.branches != argument.branches || site.statement >= argument.statement)
            }
        })
}
