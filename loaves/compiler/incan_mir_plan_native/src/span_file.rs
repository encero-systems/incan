//! The plan's shared source-file handle, kept shared across the serialized rustc handoff.
//!
//! A plan span names its file through [`SpanFile`], so copying a span shares one path allocation. Declared native
//! receipt adapters restore paths inside the same scoped interning owner as the existing Plan reader. The retained
//! serde implementation remains for semantic hash inputs and fixture transports; it spells only the path and interns
//! distinct paths while a reader's scope is active. The shared handle implements serde's generic traits in this facet.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::ops::Deref;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;

use incan_loaf_names::path_spelling::portable_spelling;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One source file's path text behind a shared allocation.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpanFile(Arc<str>);

thread_local! {
    /// Share paths only while the current Plan or standalone function is decoding.
    static DECODED: RefCell<Option<HashSet<Arc<str>>>> = const { RefCell::new(None) };
    /// Publication identities use the logical source path, independent of the selected physical tree.
    static DIGEST_ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

impl SpanFile {
    /// Own `path` behind a new shared allocation.
    pub fn new(path: String) -> Self {
        Self(Arc::from(path))
    }

    /// The path text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether both handles share one allocation.
    pub fn shares(&self, other: &SpanFile) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Share the path in the active decode, or give a standalone span ownership of its own path.
    pub(crate) fn decoded(path: &str) -> Self {
        DECODED.with(|decoded| {
            let mut active = decoded.borrow_mut();
            let Some(decoded) = active.as_mut() else {
                return Self(Arc::from(path));
            };
            if let Some(shared) = decoded.get(path) {
                return Self(Arc::clone(shared));
            }
            let shared: Arc<str> = Arc::from(path);
            decoded.insert(Arc::clone(&shared));
            Self(shared)
        })
    }
}

impl Deref for SpanFile {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SpanFile {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<OsStr> for SpanFile {
    fn as_ref(&self) -> &OsStr {
        OsStr::new(&*self.0)
    }
}

impl AsRef<Path> for SpanFile {
    fn as_ref(&self) -> &Path {
        Path::new(&*self.0)
    }
}

impl fmt::Display for SpanFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for SpanFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, formatter)
    }
}

/// Keep one path handle per source for the current serde read. A nested function lends its owning Plan's scope.
pub(crate) fn with_decoded_span_files<T>(work: impl FnOnce() -> T) -> T {
    struct DecodeScope;

    impl Drop for DecodeScope {
        /// Release the temporary path index after the outer decode returns or unwinds.
        fn drop(&mut self) {
            DECODED.with(|active| {
                active.borrow_mut().take();
            });
        }
    }

    let scope = DECODED.with(|active| {
        let mut active = active.borrow_mut();
        if active.is_some() {
            return None;
        }
        *active = Some(HashSet::new());
        Some(DecodeScope)
    });
    let _scope = scope;
    work()
}

/// Serialize a native plan for its producer identity with filenames relative to its authored root.
/// The ordinary transported plan still names the source used by the adapter.
pub fn with_logical_span_paths<T>(root: &Path, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<PathBuf>);

    impl Drop for Restore {
        /// Restore the caller's encoding, including on an error path.
        fn drop(&mut self) {
            DIGEST_ROOT.with(|active| active.replace(self.0.take()));
        }
    }

    let _restore = Restore(DIGEST_ROOT.with(|active| active.replace(Some(root.to_owned()))));
    work()
}

/// Lend the source's logical name under a producer digest scope: its path below the scope's root with `/` between
/// components, so equal sources under two roots, or on two hosts, have one name. A path outside the root keeps its
/// own text, with `/` between components.
pub fn logical_span_path(path: &str) -> Cow<'_, str> {
    DIGEST_ROOT.with(|root| logical_name(path, root.borrow().as_deref(), MAIN_SEPARATOR))
}

/// The logical name of `path` under `root` on a host whose separator is `separator`. The root is first stripped by
/// whole components; where the separator is `\`, a path whose text spells the root with other separators, or with
/// the verbatim prefix, is also stripped once both are spelled with `/`.
fn logical_name<'a>(path: &'a str, root: Option<&Path>, separator: char) -> Cow<'a, str> {
    let Some(root) = root else {
        return portable_spelling(path, separator);
    };
    if let Some(below) = Path::new(path).strip_prefix(root).ok().and_then(Path::to_str) {
        return portable_spelling(below, separator);
    }
    let portable = portable_spelling(path, separator);
    if separator == '\\' {
        let root = portable_spelling(&root.to_string_lossy(), separator).into_owned();
        let root = root.trim_end_matches('/');
        let below = portable
            .split_at_checked(root.len())
            .filter(|(head, _)| same_root(head, root))
            .and_then(|(_, below)| below.strip_prefix('/'))
            .filter(|below| !below.is_empty());
        if let Some(below) = below {
            return Cow::Owned(below.to_owned());
        }
    }
    portable
}

/// Whether two roots spelled with `/` are one: the same text, but for the case of a drive letter, which Windows
/// ignores and which no name shares.
fn same_root(left: &str, right: &str) -> bool {
    let drive = |text: &str| text.as_bytes().get(1) == Some(&b':');
    left == right
        || drive(left) && drive(right) && left[..1].eq_ignore_ascii_case(&right[..1]) && left[1..] == right[1..]
}

impl Serialize for SpanFile {
    /// Write the physical path for a transported Plan and its logical name for a producer digest.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&logical_span_path(&self.0))
    }
}

impl<'de> Deserialize<'de> for SpanFile {
    /// Read the path text, sharing it with other spans in the same Plan or function decode.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(PathVisitor)
    }
}

/// Decodes a path text into its shared handle without an intermediate owned string.
struct PathVisitor;

impl Visitor<'_> for PathVisitor {
    type Value = SpanFile;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a source file path")
    }

    fn visit_str<E: de::Error>(self, path: &str) -> Result<SpanFile, E> {
        Ok(SpanFile::decoded(path))
    }
}

#[cfg(test)]
mod tests {
    use super::{logical_name, with_decoded_span_files};
    use crate::{EnumDeclaration, Function, ModelDeclaration, Parameter, Plan, PlanType, SpanFile, source_span};
    use std::path::Path;

    /// A source below the digest root has one logical name on every host and under every spelling of the root; a
    /// source outside it keeps its own path, with `/` between components.
    #[test]
    fn a_logical_name_is_one_spelling_on_every_host() {
        let unix = Path::new("/work/app");
        assert_eq!(
            logical_name("/work/app/src/main.incn", Some(unix), '/'),
            "src/main.incn"
        );
        assert_eq!(
            logical_name("/elsewhere/main.incn", Some(unix), '/'),
            "/elsewhere/main.incn"
        );
        assert_eq!(
            logical_name("/work/app/src/main.incn", None, '/'),
            "/work/app/src/main.incn"
        );
        let windows = Path::new(r"C:\work\app");
        for path in [
            r"C:\work\app\src\main.incn",
            r"C:/work/app/src\main.incn",
            r"\\?\C:\work\app\src\main.incn",
            r"\\?\c:\work\app\src\main.incn",
            r"c:\work\app\src\main.incn",
        ] {
            assert_eq!(logical_name(path, Some(windows), '\\'), "src/main.incn", "{path}");
        }
        let drive = Some(Path::new(r"C:\"));
        assert_eq!(logical_name(r"\\?\c:\main.incn", drive, '\\'), "main.incn");
        assert_eq!(logical_name("é", Some(windows), '\\'), "é");
        assert_eq!(logical_name(r"D:\lib\x.incn", Some(windows), '\\'), "D:/lib/x.incn");
        assert_eq!(
            logical_name(r"C:\work\apps\x.incn", Some(windows), '\\'),
            "C:/work/apps/x.incn"
        );
    }

    /// Each decode shares its own path handles and releases the temporary interner at its boundary.
    #[test]
    fn decoded_spans_share_one_allocation_per_file() -> Result<(), Box<dyn std::error::Error>> {
        let file = "/source/main.incn";
        let span = source_span(file, 1, 1);
        let body = Function::new(
            "probe".into(),
            Vec::new(),
            PlanType::Unit,
            Vec::new(),
            Vec::new(),
            span.clone(),
        );
        let plan = Plan::new(Vec::new(), Vec::new(), vec![body], Vec::new(), span);
        let encoded = serde_json::to_string(&plan)?;
        let first: Plan = serde_json::from_str(&encoded)?;
        let independent: Plan = serde_json::from_str(&encoded)?;
        assert_eq!(first.span.file.as_str(), file);
        assert!(first.span.file.shares(&first.functions[0].span.file));
        assert!(!first.span.file.shares(&independent.span.file));
        assert!(!first.span.file.shares(&plan.span.file));

        // Declared tables share the same scoped path owner across root, declaration and nested field spans.
        let mut tables = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), plan.span.clone());
        tables.models.push(ModelDeclaration::new(
            "Record".into(),
            true,
            vec![Parameter {
                name: "value".into(),
                ty: PlanType::Int,
                span: plan.span.clone(),
            }],
            vec![true],
            Vec::new(),
            plan.span.clone(),
        ));
        tables.enums.push(EnumDeclaration::new(
            "Kind".into(),
            true,
            Vec::new(),
            Vec::new(),
            plan.span.clone(),
        ));
        let restored = crate::restore_native_declaration_tables(crate::capture_native_declaration_tables(&tables)?)?;
        let independent = crate::restore_native_declaration_tables(crate::capture_native_declaration_tables(&tables)?)?;
        assert!(restored.span.file.shares(&restored.models[0].span.file));
        assert!(restored.span.file.shares(&restored.models[0].fields[0].span.file));
        assert!(restored.span.file.shares(&restored.enums[0].span.file));
        assert!(!restored.span.file.shares(&independent.span.file));
        assert!(!restored.span.file.shares(&tables.span.file));

        let _ = with_decoded_span_files(|| serde_json::from_str::<Vec<SpanFile>>(r#"["/old.incn",false]"#));
        assert!(super::DECODED.with(|active| active.borrow().is_none()));
        Ok(())
    }
}
