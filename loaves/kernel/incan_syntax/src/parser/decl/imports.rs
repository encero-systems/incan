/// Import parsing (`import ...`, `from ... import ...`, `rust::`, `python ...`).
impl<'a> Parser<'a> {
    /// Parse the optional public-module path after a `pub::<library>` dependency key.
    fn pub_library_module_path(&mut self) -> Result<Vec<String>, CompileError> {
        let mut path = Vec::new();
        while self.match_punct(PunctuationId::Dot) || self.match_punct(PunctuationId::ColonColon) {
            path.push(self.identifier()?);
        }
        Ok(path)
    }

    /// Require the `::` that separates `pub` from the dependency key in a `pub::<library>` import.
    ///
    /// Any other token is refused with the form-specific diagnostic; a `.` in that position is consumed first, so the
    /// diagnostic points at what follows it.
    fn expect_pub_namespace_separator(&mut self, form: errors::PubImportForm) -> Result<(), CompileError> {
        if self.match_punct(PunctuationId::ColonColon) {
            return Ok(());
        }
        self.match_punct(PunctuationId::Dot);
        Err(errors::pub_import_expected_namespace_separator(
            self.current_span(),
            form,
        ))
    }

    /// Parse one source, package, Python, or Rust import declaration after its optional visibility marker.
    fn import_decl(&mut self, visibility: Visibility) -> Result<ImportDecl, CompileError> {
        // Check for "from ... import ..." syntax
        if self.match_keyword(KeywordId::From) {
            // Check for "from rust::crate import ..." syntax
            if self.match_keyword(KeywordId::Rust) {
                // RFC 005: dot-notation `from rust.crate import ...` — warn and recover by treating `.` as `::`.
                if self.check_punct(PunctuationId::Dot) {
                    self.warnings.push(errors::rust_import_dot_notation(
                        self.current_span(),
                        errors::RustImportForm::From,
                    ));
                    self.match_punct(PunctuationId::Dot);
                } else {
                    self.expect_punct(PunctuationId::ColonColon, "Expected '::' after 'rust'")?;
                }
                let (crate_name, path) = self.rust_crate_path()?;
                let (version, features) = self.rust_import_spec()?;
                self.expect_keyword(KeywordId::Import, "Expected 'import' after rust crate path")?;

                let items = self.parse_import_items(true)?;

                return Ok(ImportDecl {
                    visibility,
                    kind: ImportKind::RustFrom {
                        crate_name,
                        path,
                        version,
                        features,
                        items,
                    },
                    alias: None,
                });
            }

            // Check for "from pub::library import ..." syntax
            if self.match_keyword(KeywordId::Pub) {
                self.expect_pub_namespace_separator(errors::PubImportForm::From)?;
                let library = self.identifier()?;
                let path = self.pub_library_module_path()?;
                self.expect_keyword(KeywordId::Import, "Expected 'import' after pub library path")?;

                let items = self.parse_import_items(false)?;

                return Ok(ImportDecl {
                    visibility,
                    kind: ImportKind::PubFrom { library, path, items },
                    alias: None,
                });
            }

            // Regular from import
            let module = self.source_import_path()?;
            self.expect_keyword(KeywordId::Import, "Expected 'import' after module path")?;

            // Parse import items: `ItemA, ItemB as alias` or `(ItemA, ItemB as alias,)`.
            let items = self.parse_import_items(false)?;

            return Ok(ImportDecl {
                visibility,
                kind: ImportKind::From { module, items },
                alias: None,
            });
        }

        // Regular import syntax (Rust-style)
        self.expect_keyword(KeywordId::Import, "Expected 'import'")?;

        let kind = if self.match_keyword(KeywordId::Python) {
            // Python import: import python "package" as alias
            let pkg = self.string_literal()?;
            ImportKind::Python(pkg)
        } else if self.match_keyword(KeywordId::Rust) {
            // Rust crate import: import rust::serde_json or import rust::serde_json::Value
            // RFC 005: dot-notation `import rust.crate` — warn and recover by treating `.` as `::`.
            if self.check_punct(PunctuationId::Dot) {
                self.warnings.push(errors::rust_import_dot_notation(
                    self.current_span(),
                    errors::RustImportForm::Import,
                ));
                self.match_punct(PunctuationId::Dot);
            } else {
                self.expect_punct(PunctuationId::ColonColon, "Expected '::' after 'rust'")?;
            }
            let (crate_name, path) = self.rust_crate_path()?;
            let (version, features) = self.rust_import_spec()?;
            ImportKind::RustCrate {
                crate_name,
                path,
                version,
                features,
            }
        } else if self.match_keyword(KeywordId::Pub) {
            self.expect_pub_namespace_separator(errors::PubImportForm::Import)?;
            let library = self.identifier()?;
            let path = self.pub_library_module_path()?;
            ImportKind::PubLibrary { library, path }
        } else {
            let path = self.source_import_path()?;
            ImportKind::Module(path)
        };

        let alias = if self.match_keyword(KeywordId::As) {
            Some(self.identifier()?)
        } else {
            None
        };

        Ok(ImportDecl {
            visibility,
            kind,
            alias,
        })
    }

    /// Parse a Rust crate path after `rust::` (or `rust.` recovery) Returns (crate_name, optional_path_within_crate)
    /// Examples:
    /// - `serde_json` -> ("serde_json", [])
    /// - `serde_json::Value` -> ("serde_json", ["Value"])
    /// - `std::collections::HashMap` -> ("std", ["collections", "HashMap"])
    /// - `substrait::proto::type` -> ("substrait", ["proto", "type"]) — Rust modules may match Incan keywords (e.g.
    ///   Substrait's `proto::type`); use `identifier_or_any_keyword` for segments.
    ///
    /// Both `::` and `.` are accepted as separators here to support dot-notation recovery (`from rust.std.time import
    /// Instant` → same result as `from rust::std::time import Instant`).
    fn rust_crate_path(&mut self) -> Result<(String, Vec<Ident>), CompileError> {
        let crate_name = self.identifier_or_any_keyword()?;
        let mut path = Vec::new();

        while self.match_punct(PunctuationId::ColonColon) || self.match_punct(PunctuationId::Dot) {
            let segment = self.identifier_or_any_keyword()?;
            path.push(segment);
        }

        Ok(current_rust_crate_path(crate_name, path))
    }

    /// Parse optional `@ "version"` and `with ["feature"]` specifiers for rust imports.
    fn rust_import_spec(&mut self) -> Result<(Option<String>, Vec<String>), CompileError> {
        let mut version = None;
        let mut features = Vec::new();

        if self.match_punct(PunctuationId::At) {
            version = Some(self.string_literal()?);

            if self.match_keyword(KeywordId::With) {
                features = self.string_list()?;
            }
        } else if self.match_keyword(KeywordId::With) {
            features = self.string_list()?;
        }

        Ok((version, features))
    }

    /// Parse a bracketed list of string literals, e.g. `["a", "b"]`.
    fn string_list(&mut self) -> Result<Vec<String>, CompileError> {
        self.expect_punct(PunctuationId::LBracket, "Expected '[' to start feature list")?;
        let mut items = Vec::new();

        if self.match_punct(PunctuationId::RBracket) {
            return Ok(items);
        }

        loop {
            items.push(self.string_literal()?);
            if self.match_punct(PunctuationId::Comma) {
                continue;
            }
            self.expect_punct(PunctuationId::RBracket, "Expected ']' after feature list")?;
            break;
        }

        Ok(items)
    }

    /// Consume the leading dots of a relative import path and return how many directory levels they climb.
    ///
    /// A run of `n` adjacent dots climbs `n - 1` levels: `..` one, `...` two, `....` three. The lexer splits a longer
    /// run into `...`, `..` and `.` tokens, so the dots are counted across tokens whose spans touch. A run starts with
    /// `..` or `...`; a lone `.` is not consumed. Runs separated by whitespace (`.. ..`) each climb on their own.
    fn relative_import_dot_levels(&mut self) -> usize {
        let mut levels = 0;
        let mut run: usize = 0;
        let mut run_end = None;
        loop {
            let token = self.peek();
            let dots = if token.kind.is_operator(OperatorId::DotDot) {
                2
            } else if token.kind.is_punctuation(PunctuationId::Ellipsis) {
                3
            } else if token.kind.is_punctuation(PunctuationId::Dot) {
                1
            } else {
                break;
            };
            if run_end != Some(token.span.start) {
                if dots < 2 {
                    break;
                }
                levels += run.saturating_sub(1);
                run = 0;
            }
            run += dots;
            run_end = Some(token.span.end);
            self.advance();
        }
        levels + run.saturating_sub(1)
    }

    /// Parse an Incan import path. A bare `loaf` is a module name, and a qualified `loaf` selects the source root.
    fn source_import_path(&mut self) -> Result<ImportPath, CompileError> {
        let separated = matches!(
            self.peek_next().kind,
            TokenKind::Punctuation(PunctuationId::Dot | PunctuationId::ColonColon)
        );
        if self.check_keyword(KeywordId::Crate) {
            let root = self.current_span();
            let replacement = if separated {
                self.advance();
                self.advance();
                self.module_path(true).ok().map(|path| path.segments.join("."))
            } else {
                None
            };
            return Err(errors::retired_source_import_root(root, replacement.as_deref()));
        }
        let at_loaf_root = separated && matches!(&self.peek().kind, TokenKind::Ident(name) if name == LOAF_IMPORT_ROOT);
        if at_loaf_root {
            self.advance();
            self.advance();
        }
        self.module_path(at_loaf_root)
    }

    /// Parse a module path, retaining whether the caller consumed an explicit source-root prefix.
    /// - Simple: `models`, `utils::helpers`
    /// - Relative with dots: `..common`, `...shared.utils`
    /// - Relative with super: `super::common`, `super::super::utils`
    /// - Absolute after a source-root prefix: `loaf.config`
    /// - Dotted paths: `db.models`, `api.handlers.auth`
    fn module_path(&mut self, is_absolute: bool) -> Result<ImportPath, CompileError> {
        let mut parent_levels = 0;
        let mut segments = Vec::new();

        if !is_absolute {
            parent_levels = self.relative_import_dot_levels();
        }

        // Check for `super` (Rust-style parent navigation)
        while !is_absolute && self.match_keyword(KeywordId::Super) {
            parent_levels += 1;
            // Expect :: or . after super
            if !self.match_punct(PunctuationId::ColonColon) && !self.match_punct(PunctuationId::Dot) {
                // Could be end of path if no more segments
                if !self.check_keyword(KeywordId::Import)
                    && !self.check_keyword(KeywordId::As)
                    && !self.check(&TokenKind::Newline)
                {
                    return Err(errors::import_path_expected_separator_after_super(self.current_span()));
                }
            }
        }

        // Parse the actual path segments
        match self.identifier_or_import_keyword() {
            Ok(first) => {
                segments.push(first);
                while self.match_punct(PunctuationId::ColonColon) || self.match_punct(PunctuationId::Dot) {
                    segments.push(self.identifier_or_import_keyword()?);
                }
            }
            Err(error) if is_absolute => return Err(error),
            Err(_) => {}
        }

        Ok(ImportPath {
            parent_levels,
            is_absolute,
            segments,
        })
    }

    /// Parse a comma-separated list of import items, with optional parenthesization.
    ///
    /// Accepts both:
    /// - Bare list: `ItemA, ItemB as alias, ItemC`
    /// - Parenthesized list: `(\n    ItemA,\n    ItemB as alias,\n    ItemC,\n)`
    ///
    /// The lexer's `bracket_depth` tracking suppresses `Newline`/`Indent`/`Dedent` tokens inside `(...)`, so no
    /// explicit newline handling is needed here — multi-line layouts parse identically to single-line layouts.
    ///
    /// When `rust_item_names` is true (`from rust::... import ...`), imported symbols may be Incan keywords matching
    /// Rust items (e.g. Substrait's `type` module): use [`Self::identifier_or_any_keyword`]. Incan `from module import
    /// ...` keeps strict identifiers.
    fn parse_import_items(&mut self, rust_item_names: bool) -> Result<Vec<ImportItem>, CompileError> {
        let parenthesized = self.match_punct(PunctuationId::LParen);
        let mut items = Vec::new();

        // ---- Empty parenthesized list: `from db import ()` ----
        if parenthesized && self.match_punct(PunctuationId::RParen) {
            return Err(errors::import_list_empty(self.current_span()));
        }

        // ---- Parse one item at a time ----
        loop {
            let name_span = self.current_span();
            let name = if rust_item_names {
                self.identifier_or_any_keyword()?
            } else {
                let name = self.identifier_or_reserved_module_keyword()?;
                self.refuse_retired_callable_spelling(&name, &[], name_span);
                name
            };
            let alias = if self.match_keyword(KeywordId::As) {
                Some(self.identifier()?)
            } else {
                None
            };
            items.push(ImportItem { name, alias });

            if !self.match_punct(PunctuationId::Comma) {
                break;
            }
            // Allow a trailing comma before `)` without requiring another identifier.
            if parenthesized && self.check_punct(PunctuationId::RParen) {
                break;
            }
        }

        if parenthesized {
            self.expect_punct(PunctuationId::RParen, "Expected ')' to close import list")?;
        }

        Ok(items)
    }
}

/// The crate and module 0.5.1 spelled the standard testing crate with (`rust::incan_stdlib::testing`, where `TestEnv`
/// lived). The standard Loaf's `testing` facet provides those items now.
const EARLIER_TESTING_PATH: (&str, &str) = ("incan_stdlib", "testing");

/// A Rust import path in its current spelling: the earlier testing path names the standard testing facet. Every reader
/// of the import (checking, Rust facts, native reach, lowering) then sees the crate a test links, so a file in that
/// spelling checks, builds and tests as one in the current spelling does, wherever that spelling is accepted.
fn current_rust_crate_path(crate_name: String, path: Vec<Ident>) -> (String, Vec<Ident>) {
    let (earlier_crate, earlier_module) = EARLIER_TESTING_PATH;
    if crate_name == earlier_crate && path.first().is_some_and(|module| module == earlier_module) {
        let rest = path.into_iter().skip(1).collect();
        return (incan_lang::lang::stdlib::facets::TESTING.to_owned(), rest);
    }
    (crate_name, path)
}
