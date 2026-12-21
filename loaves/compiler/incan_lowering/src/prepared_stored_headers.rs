//! Keep what each frame of a unit declares beside its native incremental state, so a build lowers a frame again only
//! when its checked input changed.
//!
//! rustc reuses an unchanged frame's MIR under the frame's checked input. A stored header is that frame's projected
//! product under the same input, so it stands for the MIR it was stored with. A frame whose product no publication
//! keeps, such as a closed instance, an initializer or a decorated original, stores the product itself: when rustc
//! asks for its MIR after all, the frame still isn't lowered again.
//!
//! A header names each model and enum by checked declaration, and it keeps the calls the frame makes before a runtime
//! facade redirects them: each build redirects a stored header through its own runtime modules, as it redirects a
//! lowered product.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use incan_mir_plan_native::{
    ExternalFunction, Function, PositionChange, WirePositions, encode_frame_headers, open_plan_function_record,
    place_mapped_product_record, plan_function_digest, read_frame_headers, resolve_nominals,
};
use incan_semantics_core::body_ir::Body;
use incan_semantics_core::semantic_digest::semantic_digest;
use internal_models_bindings::MappedView;

use super::products::OrdinaryProducts;
use super::{FrameAddress, FrameScope, OrdinaryRecipe};
use crate::attributes::native_attributes;
use crate::checked_values::indexed_location;
use crate::computed_statics::static_initializer_name;
use crate::instance_products::restore_requests;
use crate::nominal_records::encode_named_scalar;
use crate::plan_indices::plan_index;
use crate::scalar_store::{publish_capture, restore_scalar_product};
use crate::trace_channel::frame_header;
use crate::type_parameters::Instance;

/// The directory of a unit's stored headers, beside the incremental state they were stored with.
const HEADERS: &str = "frame-headers";
/// Separates a header's key from every other use of a frame's checked input.
const HEADER_KEY: &str = "incan.native-frame-header/1";

/// What a stored header is read by, and where the frame's source places the frame now.
pub(super) struct HeaderKey {
    digest: String,
    file: String,
    line: i64,
}

impl HeaderKey {
    /// Identify a frame's header, or find no input that an unchanged frame would repeat.
    ///
    /// The input carries each node's place relative to the declaration when the frame's record holds one, and byte
    /// offsets otherwise. Offsets don't tell where a line breaks, so the line starts inside the frame join the key.
    pub(super) fn select(
        scope: FrameScope<'_>,
        recipe: &OrdinaryRecipe,
        source: usize,
        lines: &[i64],
        generation: &str,
    ) -> Result<Option<Self>, String> {
        let Some(mut input) = scope.frame_input(recipe, source)? else {
            return Ok(None);
        };
        let body = scope.frame_body(recipe)?;
        let file = &scope.files[source];
        let (line, breaks) = match input.take_line() {
            Some(line) => (line, None),
            None => {
                let start = indexed_location(lines, &body.span, "");
                let line_after = |offset| lines.partition_point(|&line| line <= plan_index(offset));
                let within = &lines[line_after(body.span.start)..line_after(body.span.end)];
                (start.line, Some((start.line, start.column, within)))
            }
        };
        // A computed static's initializer is named for its storage; every other frame for its declaration.
        let name = match recipe {
            OrdinaryRecipe::Checked(FrameAddress::StaticInitializer(slot)) => Cow::Owned(static_initializer_name(
                &scope.context.static_declarations[*slot],
                &scope.program.decorated_bindings,
            )),
            _ => Cow::Borrowed(body.name.as_str()),
        };
        let input = scope.frame_digest(recipe, source, input)?;
        let digest = semantic_digest(&(HEADER_KEY, generation, input, name.as_ref(), file, breaks))
            .map_err(|why| why.to_string())?;
        Ok(Some(Self {
            digest,
            file: file.clone(),
            line,
        }))
    }
}

/// The stored headers of one unit, one page for each source that declares a frame.
pub(super) struct StoredHeaders {
    directory: PathBuf,
    pages: BTreeMap<usize, SourcePage>,
}

/// One source's headers: those an earlier build left, and those this build's frames use.
struct SourcePage {
    path: PathBuf,
    stored: BTreeMap<String, MappedView>,
    current: BTreeMap<String, CurrentRow>,
}

/// Where a header this build uses comes from.
enum CurrentRow {
    Stored,
    Added(Vec<u8>),
}

impl StoredHeaders {
    /// Read and keep headers in the directory that holds the unit's native incremental state.
    pub(super) fn beside(incremental: &Path) -> Self {
        Self {
            directory: incremental.join(HEADERS),
            pages: BTreeMap::new(),
        }
    }

    /// Open one source's page the first time a frame of it is declared. An absent or unreadable page holds nothing.
    fn page(&mut self, source: usize, file: &str) -> Result<&mut SourcePage, String> {
        match self.pages.entry(source) {
            std::collections::btree_map::Entry::Occupied(page) => Ok(page.into_mut()),
            std::collections::btree_map::Entry::Vacant(slot) => {
                let name = semantic_digest(&file).map_err(|why| why.to_string())?;
                let path = self.directory.join(name.trim_start_matches("sha256:"));
                let stored = fs::read(&path)
                    .ok()
                    .and_then(|encoded| read_frame_headers(encoded).ok())
                    .unwrap_or_default();
                Ok(slot.insert(SourcePage {
                    path,
                    stored,
                    current: BTreeMap::new(),
                }))
            }
        }
    }

    /// Declare a frame from its stored header. A header that names a declaration, an instance or a crate this unit no
    /// longer has is a miss.
    pub(super) fn read(
        &mut self,
        scope: FrameScope<'_>,
        products: &OrdinaryProducts,
        key: &HeaderKey,
        (body, source): (&Body, usize),
    ) -> Result<Option<RestoredHeader>, String> {
        let page = self.page(source, &key.file)?;
        let Some(row) = page.stored.get(&key.digest) else {
            return Ok(None);
        };
        let mut restored = match restore_header(scope, products, key, row) {
            Ok(restored) => restored,
            Err(reason) => {
                frame_header("unread", &format!("{} {reason}", body.name));
                return Ok(None);
            }
        };
        page.current.insert(key.digest.clone(), CurrentRow::Stored);
        let ((function, _, _), _) = &mut restored;
        function.is_async = body.is_async;
        function.attributes = native_attributes(body);
        frame_header("read", &function.name);
        Ok(Some(restored))
    }

    /// Keep a frame's header, or its whole product, for the next build. A frame whose declaration can't be named
    /// outside this build is declared again from a new product each time.
    pub(super) fn keep(
        &mut self,
        products: &OrdinaryProducts,
        key: HeaderKey,
        (body, source): (&Body, usize),
        kept: KeptFrame<'_>,
        requests: &Result<Vec<Vec<u8>>, String>,
    ) -> Result<(), String> {
        let name = &kept.function.name.clone();
        let row = requests
            .as_ref()
            .map_err(String::clone)
            .and_then(|requests| encode_header(products, &key, body, kept, requests));
        match row {
            Ok(row) => {
                frame_header("kept", name);
                let page = self.page(source, &key.file)?;
                page.current.insert(key.digest, CurrentRow::Added(row));
            }
            Err(reason) => frame_header("unkept", &format!("{name} {reason}")),
        }
        Ok(())
    }

    /// Write every page this build's frames changed, and drop the pages of sources the unit no longer has.
    pub(super) fn publish(&self) -> Result<(), String> {
        let failed = |why: std::io::Error| format!("cannot keep frame headers in {}: {why}", self.directory.display());
        fs::create_dir_all(&self.directory).map_err(failed)?;
        let mut written = BTreeSet::new();
        for page in self.pages.values().filter(|page| !page.current.is_empty()) {
            written.insert(page.path.as_path());
            page.write().map_err(failed)?;
        }
        for entry in fs::read_dir(&self.directory).map_err(failed)? {
            let path = entry.map_err(failed)?.path();
            if is_page(&path) && !written.contains(path.as_path()) {
                match fs::remove_file(&path) {
                    Err(why) if why.kind() != ErrorKind::NotFound => return Err(failed(why)),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Recognize a page by its digest name, so a page that another build is still writing stays its own.
fn is_page(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

impl SourcePage {
    /// Replace the page unless this build's frames use exactly the headers it holds.
    fn write(&self) -> std::io::Result<()> {
        let added = self.current.values().any(|row| matches!(row, CurrentRow::Added(_)));
        if !added && self.current.len() == self.stored.len() {
            return Ok(());
        }
        let rows = self.current.iter().filter_map(|(key, row)| {
            let row = match row {
                CurrentRow::Stored => self.stored.get(key)?.0.as_bytes(),
                CurrentRow::Added(row) => row.as_slice(),
            };
            Some((key.as_str(), row))
        });
        let encoded = encode_frame_headers(rows).map_err(std::io::Error::other)?;
        publish_capture(&self.path, &encoded)
    }
}

/// A header's function, its external calls and its helpers, with the instances they request.
pub(super) type RestoredHeader = ((Function, Vec<ExternalFunction>, Vec<Function>), Vec<Instance>);

/// What a frame leaves for the next build: its function and helpers, whole or as they declare, and the calls they make.
pub(super) struct KeptFrame<'a> {
    pub(super) function: Function,
    pub(super) externals: &'a [ExternalFunction],
    pub(super) helpers: Vec<Function>,
}

/// Read one stored header where the source places the frame now, in this unit's declarations, or tell why it can't be.
fn restore_header(
    scope: FrameScope<'_>,
    products: &OrdinaryProducts,
    key: &HeaderKey,
    row: &MappedView,
) -> Result<RestoredHeader, String> {
    let (record, function) = open_plan_function_record(row)?;
    let [digest, line] = record.inputs.as_slice() else {
        return Err("header has no key and line".into());
    };
    if *digest != key.digest || plan_function_digest(function.0.as_bytes(), &record.requests)? != record.digest {
        return Err("header differs from the one its key stored".into());
    }
    let positions = if *line == key.line.to_string() {
        WirePositions::preserve()
    } else {
        WirePositions::new(PositionChange::Relocate(String::new(), 0, key.file.clone(), key.line))
    };
    let placed = place_mapped_product_record(&function, &positions)?;
    let (nominals, linked) = products.authority();
    let resolved =
        resolve_nominals(placed.nominals(), nominals).ok_or("header names a type this unit no longer declares")?;
    let restored = restore_scalar_product(&placed, &resolved, linked, Some(scope.context))?;
    let requests = restore_requests(&record.requests, scope.context, Some(scope.program))
        .ok_or("header asks for an instance this unit no longer has")?;
    Ok((restored, requests))
}

/// Encode what a frame leaves. Its coroutine state and native attributes are its checked declaration's own, so the
/// next build reads them there.
fn encode_header(
    products: &OrdinaryProducts,
    key: &HeaderKey,
    body: &Body,
    kept: KeptFrame<'_>,
    requests: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    let KeptFrame {
        mut function,
        externals,
        helpers,
    } = kept;
    if function.is_async != body.is_async {
        return Err("coroutine state differs from the checked declaration".into());
    }
    function.is_async = false;
    function.attributes.clear();
    let inputs = [key.digest.clone(), key.line.to_string()];
    let (_, encoded) = encode_named_scalar(
        &function,
        externals,
        products.authority().0,
        &inputs,
        &[],
        &helpers,
        requests,
    )?;
    Ok(encoded)
}
