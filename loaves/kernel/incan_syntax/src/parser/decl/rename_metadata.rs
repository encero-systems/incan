use crate::ast::RenameMetadata;

impl Parser<'_> {
    /// Read the type parameters and rename descriptor in the header of a model or enum.
    fn nominal_rename_header(&mut self, name: &str) -> Result<(Vec<TypeParam>, Option<RenameMetadata>), CompileError> {
        let type_params = if self.starts_rename_metadata() {
            Vec::new()
        } else {
            self.type_params()?
        };
        Ok((type_params, self.optional_rename_metadata(name, true)?))
    }

    /// Distinguish a rename descriptor from a type-parameter list, which can bind the same identifier.
    fn starts_rename_metadata(&self) -> bool {
        self.check_punct(PunctuationId::LBracket)
            && matches!(&self.peek_next().kind, TokenKind::Ident(key)
                if field_metadata::from_str(key) == Some(FieldMetadataKey::RenamedFrom))
            && self.tokens.get(self.pos + 2).is_some_and(|token| {
                token.kind.is_operator(OperatorId::Eq) || token.kind == TokenKind::Punctuation(PunctuationId::LBrace)
            })
    }

    /// Parse a bracketed rename descriptor before a declaration body or a variant payload.
    fn optional_rename_metadata(
        &mut self,
        owner: &str,
        declaration: bool,
    ) -> Result<Option<RenameMetadata>, CompileError> {
        if !self.match_punct(PunctuationId::LBracket) {
            return Ok(None);
        }
        let key = self.identifier_spanned()?;
        if field_metadata::from_str(&key.node) != Some(FieldMetadataKey::RenamedFrom) {
            return Err(errors::unknown_field_metadata_key(&key.node, key.span));
        }
        let rename = if self.match_punct(PunctuationId::LBrace) {
            self.rename_block(owner, key.span, declaration)?
        } else {
            self.expect_op(OperatorId::Eq, "Expected '=' after rename metadata key")?;
            let value = self.field_metadata_value(&key.node, FieldMetadataValueKind::StringOrStringList, owner)?;
            let (names, names_were_list) = Self::rename_names(value, &key.node, owner)?;
            RenameMetadata {
                names,
                names_were_list,
                was_block: false,
                package: None,
                registry: None,
                lifecycle: None,
                span: key.span,
            }
        };
        self.expect_punct(PunctuationId::RBracket, "Expected ']' after rename metadata")?;
        Ok(Some(rename))
    }

    /// Preserve the source's scalar or list spelling while checking the rename value's literal kind.
    fn rename_names(
        value: ParsedFieldMetadataValue,
        key: &str,
        owner: &str,
    ) -> Result<(Vec<Spanned<String>>, bool), CompileError> {
        match value {
            ParsedFieldMetadataValue::String(value) => Ok((vec![value], false)),
            ParsedFieldMetadataValue::StringList { values, .. } => Ok((values, true)),
            ParsedFieldMetadataValue::Boolean(value) => Err(errors::invalid_field_metadata_value(
                key,
                field_metadata::value_kind_description(FieldMetadataValueKind::StringOrStringList),
                owner,
                value.span,
            )),
        }
    }

    /// Parse the shared rename block, admitting historical namespace overrides only on declarations.
    fn rename_block(&mut self, owner: &str, span: Span, declaration: bool) -> Result<RenameMetadata, CompileError> {
        let mut names = None;
        let mut package = None;
        let mut registry = None;
        let mut lifecycle = LifecycleMetadata::default();
        self.skip_newlines();
        while !self.check_punct(PunctuationId::RBrace) {
            let key = self.identifier_spanned()?;
            self.expect_op(OperatorId::Eq, "Expected '=' after rename metadata key")?;
            if key.node == "name" {
                if names.is_some() {
                    return Err(errors::duplicate_field_metadata_key(&key.node, key.span));
                }
                let value = self.field_metadata_value(&key.node, FieldMetadataValueKind::StringOrStringList, owner)?;
                names = Some(Self::rename_names(value, &key.node, owner)?);
            } else {
                let slot = match key.node.as_str() {
                    "package" if declaration => &mut package,
                    "registry" if declaration => &mut registry,
                    "since" => &mut lifecycle.since,
                    "retire_in" => &mut lifecycle.retire_in,
                    "message" => &mut lifecycle.message,
                    "by" => &mut lifecycle.by,
                    "issue" => &mut lifecycle.issue,
                    _ => return Err(errors::unknown_field_metadata_key(&key.node, key.span)),
                };
                if slot.is_some() {
                    return Err(errors::duplicate_field_metadata_key(&key.node, key.span));
                }
                let value_span = self.current_span();
                let TokenKind::String(value) = self.peek().kind.clone() else {
                    return Err(errors::invalid_field_metadata_value(
                        &key.node,
                        "a string literal",
                        owner,
                        value_span,
                    ));
                };
                self.advance();
                *slot = Some(Spanned::new(value, value_span));
            }
            self.match_punct(PunctuationId::Comma);
            self.skip_newlines();
        }
        self.expect_punct(PunctuationId::RBrace, "Expected '}' after rename metadata")?;
        let (names, names_were_list) = names.ok_or_else(|| {
            errors::invalid_field_metadata_value(
                field_metadata::as_str(FieldMetadataKey::RenamedFrom),
                "a block containing name as a string literal or a list of string literals",
                owner,
                span,
            )
        })?;
        Ok(RenameMetadata {
            names,
            names_were_list,
            was_block: true,
            package,
            registry,
            lifecycle: (lifecycle != LifecycleMetadata::default()).then_some(lifecycle),
            span,
        })
    }
}
