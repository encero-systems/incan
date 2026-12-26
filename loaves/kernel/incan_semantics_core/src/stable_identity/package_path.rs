//! A package declaration named by stable names from its library's root.
//!
//! A [`CanonicalSymbolId`] of a package declaration carries the declaration's span, so a record that keeps one stops
//! naming anything once the library moves that declaration. A [`PackageDeclarationPath`] names the same declaration by
//! what an edit that leaves its meaning alone cannot change: the top-level declaration as its library's declaration row
//! is keyed (namespace, origin, name, kind and signature), then each named member below it. It holds no span and no
//! ordinal; where two declarations cannot be told apart by these names, the path names both and resolving it fails.

use serde::{Deserialize, Serialize};

use super::{DeclarationSignature, StableDeclarationId, StableDeclarationLocation};
use crate::facts::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

/// One named step below a package's top-level declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackagePathStep {
    /// Which namespace the member lives in.
    pub namespace: SymbolNamespace,
    /// The member's declared name.
    pub name: String,
    /// The member's declaration category.
    pub kind: SemanticSourceTargetKind,
    /// The member's checked signature, where it is known and separates overloads.
    pub signature: Option<DeclarationSignature>,
    /// Whether the compiler generated the member from its owner rather than reading it from a source declaration.
    pub generated: bool,
}

/// A package declaration named by stable names from its library's root, with no span and no ordinal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PackageDeclarationPath {
    /// The top-level declaration, as its library's declaration row is keyed.
    declaration: StableDeclarationId,
    /// The named members from the top-level declaration down to the one this path names.
    steps: Vec<PackagePathStep>,
}

impl PackageDeclarationPath {
    /// Name a package's top-level declaration and the members below it. Only a module-level declaration of a package
    /// starts a path.
    pub fn new(declaration: StableDeclarationId, steps: Vec<PackagePathStep>) -> Option<Self> {
        let top_level = declaration.location == StableDeclarationLocation::ModuleLevel;
        let package = matches!(declaration.origin, SymbolOrigin::Package { .. });
        (top_level && package).then_some(Self { declaration, steps })
    }

    /// Name a top-level package declaration by its checked identity and the signature its declaration row is keyed by.
    pub fn top_level(identity: &CanonicalSymbolId, signature: Option<DeclarationSignature>) -> Option<Self> {
        if identity.scope_discriminant.is_some() {
            return None;
        }
        Self::new(
            StableDeclarationId::from_canonical(identity, signature, None)?,
            Vec::new(),
        )
    }

    /// The path one member below this one.
    pub fn member(mut self, step: PackagePathStep) -> Self {
        self.steps.push(step);
        self
    }

    /// The top-level declaration the path starts from.
    pub fn declaration(&self) -> &StableDeclarationId {
        &self.declaration
    }

    /// The members below the top-level declaration, outermost first.
    pub fn steps(&self) -> &[PackagePathStep] {
        &self.steps
    }

    /// The library and declaring module of the top-level declaration.
    pub fn package(&self) -> Option<(&str, &[String])> {
        match &self.declaration.origin {
            SymbolOrigin::Package { library, module_path } => Some((library, module_path)),
            _ => None,
        }
    }

    /// Whether `identity` has this path's last name, namespace and kind; its span and its owner are not compared.
    pub fn names(&self, identity: &CanonicalSymbolId) -> bool {
        match self.steps.last() {
            Some(step) => {
                identity.namespace == step.namespace
                    && identity.declaration_name == step.name
                    && identity.kind == step.kind
                    && identity.origin == self.declaration.origin
            }
            None => {
                identity.namespace == self.declaration.namespace
                    && identity.origin == self.declaration.origin
                    && identity.declaration_name == self.declaration.declaration_name
                    && identity.kind == self.declaration.kind
                    && identity.scope_discriminant.is_none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PackageDeclarationPath, PackagePathStep};
    use crate::facts::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};
    use crate::hir::HirSourceSpan;

    /// A function `name` of the `kit.parts` package module, declared at `start..end`.
    fn function(name: &str, start: usize, end: usize) -> CanonicalSymbolId {
        CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Package {
                library: "kit".into(),
                module_path: vec!["parts".into()],
            },
            declaration_name: name.into(),
            kind: SemanticSourceTargetKind::Function,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(start, end),
        }
    }

    /// A declaration that an edit moved or lengthened has the path it had before; another name has another path.
    #[test]
    fn a_moved_package_declaration_keeps_its_path() {
        let placed = PackageDeclarationPath::top_level(&function("lookup", 20, 70), None);
        assert!(placed.is_some());
        assert_eq!(
            placed,
            PackageDeclarationPath::top_level(&function("lookup", 40, 95), None)
        );
        assert_ne!(
            placed,
            PackageDeclarationPath::top_level(&function("find", 20, 70), None)
        );
        let moved = function("lookup", 40, 95);
        assert!(placed.as_ref().is_some_and(|path| path.names(&moved)));
    }

    /// Only a module-level declaration of a package starts a path: a project module's declaration and a scoped binding
    /// have none.
    #[test]
    fn only_a_top_level_package_declaration_starts_a_path() {
        let mut project = function("lookup", 20, 70);
        project.origin = SymbolOrigin::Module(vec!["parts".into()]);
        assert_eq!(PackageDeclarationPath::top_level(&project, None), None);
        let mut scoped = function("lookup", 20, 70);
        scoped.scope_discriminant = Some(crate::facts::ScopeDiscriminant(3));
        assert_eq!(PackageDeclarationPath::top_level(&scoped, None), None);
    }

    /// A member is named below its owner by namespace, name and kind; the same name under another owner is another
    /// path.
    #[test]
    fn a_member_path_names_its_owner() {
        let step = PackagePathStep {
            namespace: SymbolNamespace::Member,
            name: "get".into(),
            kind: SemanticSourceTargetKind::Method,
            signature: None,
            generated: false,
        };
        let mut first = function("Cells", 10, 90);
        first.kind = SemanticSourceTargetKind::Class;
        let mut second = function("Rows", 100, 190);
        second.kind = SemanticSourceTargetKind::Class;
        let first = PackageDeclarationPath::top_level(&first, None).map(|path| path.member(step.clone()));
        let second = PackageDeclarationPath::top_level(&second, None).map(|path| path.member(step));
        assert!(first.is_some());
        assert_ne!(first, second);
        assert_eq!(first.as_ref().map(|path| path.steps().len()), Some(1));
    }
}
