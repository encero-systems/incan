//! A module's decorated binding rows as paged lists, so the allowance of one stored write bounds one page of them.
//!
//! The rows keep their binding order in one positional list. Two sorted lookups find a binding by the frame its wrapper
//! takes and by the static position of its module storage, so a selected read reads the one page each names, and a
//! static position learns how many decorated storages come before it from the lookup's page counts. Both directories
//! store the three lists together in one field, a tuple of the rows and the two lookups.

use super::super::executable::decorated::DecoratedBindingRow;
use super::super::{Cell, CheckedNamespaceError, Project};
use super::namespace_directory::DECORATED_BINDINGS;
use super::paged_list::{
    BINDING_PAGES, KEY_PAGES, PageCache, PageSupply, PageWriter, PagedList, invalid, lookup, lookup_key,
    lookup_position, resolve,
};

/// The rows of a module's decorated bindings, and the lookups that find one by its frame and by its storage.
#[derive(Debug)]
pub(super) struct BindingLists {
    rows: PagedList,
    frames: PagedList,
    storage: PagedList,
}

/// What a position in the module's static declarations holds.
pub(super) enum StaticEntry {
    /// A declaration the directory stores, at this position of its own list.
    Stored(usize),
    /// The module storage of this decorated binding, which the reader rebuilds.
    Decorated(DecoratedBindingRow),
}

/// The key a lookup orders a frame or storage position by.
fn position_key(position: usize) -> Vec<u8> {
    (position as u64).to_be_bytes().to_vec()
}

/// The two lookups of a module's binding rows, refusing two bindings that share a frame or a storage declaration.
fn lookups(rows: &[Cell]) -> Result<(Vec<Cell>, Vec<Cell>), String> {
    let mut frames = Vec::with_capacity(rows.len());
    let mut storage = Vec::with_capacity(rows.len());
    for row in rows {
        let (frame, stored) = DecoratedBindingRow::positions(row)?;
        frames.push(Some(position_key(frame)));
        storage.push(stored.map(position_key));
    }
    let (frames, storage) = (lookup(frames), lookup(storage));
    let repeated = |entries: &[Cell]| -> Result<bool, String> {
        for entry in entries {
            if lookup_position(entry.clone())?.1 {
                return Ok(true);
            }
        }
        Ok(false)
    };
    if repeated(&frames)? {
        return Err("decorated bindings share a frame".into());
    }
    if repeated(&storage)? {
        return Err("decorated bindings share a storage declaration".into());
    }
    Ok((frames, storage))
}

impl BindingLists {
    /// Move the binding rows out of `shell`, leaving its list empty, and write them with their lookups.
    pub(super) fn write(shell: &mut [(u64, Cell)], pages: &mut PageWriter<'_>) -> Result<Cell, String> {
        let list = shell
            .iter_mut()
            .find(|(identity, _)| *identity == DECORATED_BINDINGS)
            .ok_or("checked module omits its decorated bindings")?;
        let Cell::List(rows) = std::mem::replace(&mut list.1, Cell::List(Vec::new())) else {
            return Err("expected decorated binding rows".into());
        };
        let (frames, storage) = lookups(&rows)?;
        Ok(Cell::Tuple(vec![
            pages.positional(BINDING_PAGES, rows)?,
            pages.keyed(KEY_PAGES, frames, lookup_key)?,
            pages.keyed(KEY_PAGES, storage, lookup_key)?,
        ]))
    }

    /// Read the three lists from their directory field, without any page.
    pub(super) fn read(cell: Cell) -> Result<Self, String> {
        let Cell::Tuple(parts) = cell else {
            return Err("expected decorated binding lists".into());
        };
        let [rows, frames, storage] =
            <[Cell; 3]>::try_from(parts).map_err(|_| "expected decorated binding lists".to_owned())?;
        let lists = Self {
            rows: PagedList::positional(BINDING_PAGES, rows)?,
            frames: PagedList::keyed(KEY_PAGES, lookup_key, frames)?,
            storage: PagedList::keyed(KEY_PAGES, lookup_key, storage)?,
        };
        if lists.frames.len() != lists.rows.len() || lists.storage.len() > lists.rows.len() {
            return Err("decorated binding lookups disagree with their rows".into());
        }
        Ok(lists)
    }

    /// The three lists, as a whole read reads them beside a directory's other lists.
    pub(super) fn lists(&self) -> [&PagedList; 3] {
        [&self.rows, &self.frames, &self.storage]
    }

    /// Check the entries of a whole read against each other and put the rows back in `shell`'s empty list.
    pub(super) fn fill(shell: &mut [(u64, Cell)], [rows, frames, storage]: [Vec<Cell>; 3]) -> Result<(), String> {
        if lookups(&rows)? != (frames, storage) {
            return Err("decorated binding lookups disagree with their rows".into());
        }
        match shell.iter_mut().find(|(identity, _)| *identity == DECORATED_BINDINGS) {
            Some((_, Cell::List(list))) if list.is_empty() => {
                *list = rows;
                Ok(())
            }
            _ => Err("checked module holds decorated bindings outside their lists".into()),
        }
    }

    /// The row of the binding at `binding`, in binding order.
    pub(super) fn row<E: From<CheckedNamespaceError>>(
        &self,
        binding: usize,
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<DecoratedBindingRow, E> {
        if binding >= self.rows.len() {
            return Err(invalid("executable namespace omits a decorated binding"));
        }
        let [row] = <[Cell; 1]>::try_from(resolve(&[(&self.rows, binding)], cache, supply)?)
            .map_err(|_| invalid::<E>("executable namespace omits a decorated binding"))?;
        DecoratedBindingRow::restore(row).map_err(invalid::<E>)
    }

    /// The row of the binding whose wrapper is the frame at `frame`, if one is.
    pub(super) fn at_frame<E: From<CheckedNamespaceError>>(
        &self,
        frame: usize,
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<Option<DecoratedBindingRow>, E> {
        let Some((_, entry)) = self.frames.find(&position_key(frame), cache, supply)? else {
            return Ok(None);
        };
        let row = self.row(lookup_position(entry).map_err(invalid::<E>)?.0, cache, supply)?;
        if row.frame != frame {
            return Err(invalid("decorated binding lookups disagree with their rows"));
        }
        Ok(Some(row))
    }

    /// What the module's static declaration at `position` is: a stored declaration, or a binding's storage.
    pub(super) fn at_static<E: From<CheckedNamespaceError>>(
        &self,
        position: usize,
        cache: &PageCache,
        supply: &mut PageSupply<'_, E>,
    ) -> Result<StaticEntry, E> {
        let (before, found) = self.storage.seek(&position_key(position), cache, supply)?;
        let Some(entry) = found else {
            return Ok(StaticEntry::Stored(position - before));
        };
        let row = self.row(lookup_position(entry).map_err(invalid::<E>)?.0, cache, supply)?;
        if row.storage != Some(position) {
            return Err(invalid("decorated binding lookups disagree with their rows"));
        }
        Ok(StaticEntry::Decorated(row))
    }
}
