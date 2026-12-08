use crate::ast::*;
use crate::diagnostic::{ExpectedToken, FrontendDiagnostic, LayoutDiagnosticKind};
use crate::lexer::{Tag, Token};

pub(crate) fn parse(
    tokens: Vec<Token>,
    source_length: usize,
) -> Result<Program, FrontendDiagnostic> {
    let mut parser = Parser {
        tokens,
        index: 0,
        newlines: true,
        at_item_start: true,
        layout_error: None,
        depth: 0,
    };
    let result = parser.parse_program(source_length);
    let program = match parser.layout_error.take() {
        None => result,
        Some(layout) => match result {
            Err(error) if error.span.start < layout.span.start => Err(error),
            _ => Err(layout),
        },
    }?;
    match crate::depth::too_deep(&program) {
        None => Ok(program),
        Some(span) => Err(FrontendDiagnostic::too_deep(span)),
    }
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    /// Whether line breaks end items in the innermost construct, which holds
    /// inside statement sequences but not inside `()`, `[]` or field lists.
    newlines: bool,
    /// Whether the current token starts a new item of a statement sequence.
    at_item_start: bool,
    /// The first line break that continued an item it should have ended.
    layout_error: Option<FrontendDiagnostic>,
    /// How many expressions, types, patterns and blocks enclose the current
    /// token, which is at most the depth of the tree being built.
    depth: usize,
}

/// The optional `-> Type`, `-> &Type` or `-> &mut Type` and the optional
/// `with {…}` after the parameters of a function, function type or closure.
struct ReturnClause {
    borrow: Option<Spanned<BorrowKind>>,
    ty: Option<TypeExpr>,
    effects: Option<EffectSet>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParameterContext {
    /// Named functions, methods and trait methods: types required, receiver allowed.
    Function,
    /// `extern fn` and effect operations: types required, no receiver.
    Fixed,
    /// Closures: types optional.
    Closure,
    /// Effect handlers: types optional, no modes.
    Handler,
}

impl Parser {
    /// Parses one level of nesting with `parse`. Source that nests deeper
    /// than the spec allows is rejected before the recursion grows further.
    fn nested<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<T, FrontendDiagnostic> {
        if self.depth >= crate::depth::MAX_NESTING {
            return Err(FrontendDiagnostic::too_deep(self.current().span));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn parse_program(&mut self, source_length: usize) -> Result<Program, FrontendDiagnostic> {
        self.at_item_start = true;
        let requires = if self.at(Tag::Requires) {
            let requires = self.parse_file_requires()?;
            self.end_item(Tag::Eof, Tag::Semicolon)?;
            Some(requires)
        } else {
            None
        };
        let uses = self.parse_use_declarations(Tag::Eof)?;
        let items = self.sequence(Tag::Eof, Tag::Semicolon, |parser| {
            parser.parse_declaration(Tag::Eof)
        })?;
        self.expect(Tag::Eof)?;
        Ok(Program {
            span: Span::new(0, source_length),
            requires,
            uses,
            items,
        })
    }

    /// Checks the separator after one item of a statement sequence and
    /// consumes it when it is an explicit `separator` token.
    fn end_item(&mut self, closer: Tag, separator: Tag) -> Result<(), FrontendDiagnostic> {
        if self.at(closer) || self.current().newline_before {
            return Ok(());
        }
        if self.at(separator) {
            let token = self.bump();
            if self.at(closer) || self.current().newline_before {
                return Err(FrontendDiagnostic::layout(
                    token.span,
                    LayoutDiagnosticKind::TrailingSeparator,
                ));
            }
            return Ok(());
        }
        Err(FrontendDiagnostic::layout(
            self.current().span,
            LayoutDiagnosticKind::MissingSeparator,
        ))
    }

    fn parse_file_requires(&mut self) -> Result<FileRequires, FrontendDiagnostic> {
        let start = self.expect(Tag::Requires)?.span.start;
        let effects = self.parse_effect_set()?;
        Ok(FileRequires {
            span: Span::new(start, effects.span.end),
            effects,
        })
    }

    fn parse_use_declarations(
        &mut self,
        closer: Tag,
    ) -> Result<Vec<UseDeclaration>, FrontendDiagnostic> {
        let mut uses = Vec::new();
        loop {
            self.at_item_start = true;
            if !self.at_use_declaration() {
                return Ok(uses);
            }
            uses.push(self.parse_use_declaration()?);
            self.end_item(closer, Tag::Semicolon)?;
        }
    }

    fn at_use_declaration(&self) -> bool {
        self.at(Tag::Use) || (self.at(Tag::Pub) && self.nth_tag(1) == Tag::Use)
    }

    fn parse_use_declaration(&mut self) -> Result<UseDeclaration, FrontendDiagnostic> {
        let start = self.current().span.start;
        let visibility = self.parse_visibility();
        self.expect(Tag::Use)?;
        let path = self.parse_path(true)?;
        let suffix = if self.eat(Tag::As).is_some() {
            Some(UseSuffix::Alias(self.expect_identifier()?))
        } else if self.at(Tag::ColonColon) && self.nth_tag(1) == Tag::LBrace {
            let suffix_start = self.bump().span.start;
            let (items, braces) = self.delimited(Tag::LBrace, Tag::RBrace, Self::parse_use_item)?;
            Some(UseSuffix::Items {
                span: Span::new(suffix_start, braces.end),
                items,
            })
        } else {
            None
        };
        Ok(UseDeclaration {
            span: Span::new(start, self.previous_end()),
            visibility,
            path,
            suffix,
        })
    }

    fn parse_use_item(&mut self) -> Result<UseItem, FrontendDiagnostic> {
        let start = self.current().span.start;
        let name = self.expect_identifier()?;
        let alias = if self.eat(Tag::As).is_some() {
            Some(self.expect_identifier()?)
        } else {
            None
        };
        let end = alias.as_ref().map_or(name.span.end, |alias| alias.span.end);
        Ok(UseItem {
            span: Span::new(start, end),
            name,
            alias,
        })
    }

    fn parse_declaration(&mut self, enclosing_end: Tag) -> Result<Declaration, FrontendDiagnostic> {
        let start = self.current().span.start;
        if self.eat(Tag::Impl).is_some() {
            let kind = self.parse_impl_declaration()?;
            return Ok(Spanned::new(kind, Span::new(start, self.previous_end())));
        }

        let visibility = self.parse_visibility();
        let has_visibility = visibility.is_some();
        let kind = match self.current_tag() {
            Tag::Fn => {
                self.bump();
                DeclarationKind::Function(Declared {
                    visibility,
                    item: self.parse_function_declaration()?,
                })
            }
            Tag::Struct => {
                self.bump();
                DeclarationKind::Struct(Declared {
                    visibility,
                    item: self.parse_struct_declaration()?,
                })
            }
            Tag::Enum => {
                self.bump();
                DeclarationKind::Enum(Declared {
                    visibility,
                    item: self.parse_enum_declaration()?,
                })
            }
            Tag::Trait => {
                self.bump();
                DeclarationKind::Trait(Declared {
                    visibility,
                    item: self.parse_trait_declaration()?,
                })
            }
            Tag::Effect => {
                self.bump();
                if self.at_contextual("alias") && self.nth_tag(1) == Tag::Ident {
                    self.bump();
                    DeclarationKind::EffectAlias(Declared {
                        visibility,
                        item: self.parse_effect_alias_declaration()?,
                    })
                } else {
                    DeclarationKind::Effect(Declared {
                        visibility,
                        item: self.parse_effect_declaration()?,
                    })
                }
            }
            Tag::Extern => {
                self.bump();
                DeclarationKind::Extern(Declared {
                    visibility,
                    item: self.parse_extern_declaration()?,
                })
            }
            Tag::Const => {
                self.bump();
                DeclarationKind::Const(Declared {
                    visibility,
                    item: self.parse_const_declaration()?,
                })
            }
            Tag::Mod => {
                self.bump();
                DeclarationKind::Module(Declared {
                    visibility,
                    item: self.parse_module_declaration()?,
                })
            }
            Tag::Ident if self.at_contextual("type") => {
                self.bump();
                DeclarationKind::TypeAlias(Declared {
                    visibility,
                    item: self.parse_type_alias_declaration()?,
                })
            }
            _ => {
                return Err(self.unexpected(declaration_expectations(
                    !has_visibility,
                    (!has_visibility).then_some(enclosing_end),
                )));
            }
        };
        Ok(Spanned::new(kind, Span::new(start, self.previous_end())))
    }

    fn parse_visibility(&mut self) -> Option<Visibility> {
        self.eat(Tag::Pub)
            .map(|token| Visibility { span: token.span })
    }

    fn parse_function_declaration(&mut self) -> Result<FunctionDeclaration, FrontendDiagnostic> {
        let signature = self.parse_function_signature(ParameterContext::Function)?;
        let body = self.parse_block()?;
        Ok(FunctionDeclaration { signature, body })
    }

    fn parse_function_signature(
        &mut self,
        context: ParameterContext,
    ) -> Result<FunctionSignature, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let (type_parameters, effect_parameters) = self.parse_callable_parameters()?;
        let parameters = self.parse_parameters(context)?;
        let ReturnClause {
            borrow: return_borrow,
            ty: return_type,
            effects,
        } = self.parse_return_clause()?;
        Ok(FunctionSignature {
            name,
            type_parameters,
            effect_parameters,
            parameters,
            return_borrow,
            return_type,
            effects,
        })
    }

    fn parse_return_clause(&mut self) -> Result<ReturnClause, FrontendDiagnostic> {
        let (borrow, ty) = if self.eat(Tag::Arrow).is_some() {
            (self.parse_borrow(), Some(self.parse_type_expr()?))
        } else {
            (None, None)
        };
        let effects = if self.eat(Tag::With).is_some() {
            Some(self.parse_effect_set()?)
        } else {
            None
        };
        Ok(ReturnClause {
            borrow,
            ty,
            effects,
        })
    }

    fn parse_parameters(
        &mut self,
        context: ParameterContext,
    ) -> Result<Vec<Parameter>, FrontendDiagnostic> {
        let mut first = true;
        let (parameters, _) = self.delimited(Tag::LParen, Tag::RParen, |parser| {
            let receiver = first && context == ParameterContext::Function;
            first = false;
            parser.parse_parameter(context, receiver)
        })?;
        Ok(parameters)
    }

    fn parse_parameter(
        &mut self,
        context: ParameterContext,
        receiver: bool,
    ) -> Result<Parameter, FrontendDiagnostic> {
        let start = self.current().span.start;
        if receiver && self.at(Tag::Amp) {
            let borrow = self.parse_borrow();
            if !self.at_contextual("self") {
                return Err(self.unexpected(vec![ExpectedToken::Fixed("self".to_owned())]));
            }
            let name = self.expect_identifier()?;
            return Ok(Parameter {
                span: Span::new(start, name.span.end),
                mutable: None,
                name,
                borrow,
                ty: None,
            });
        }
        let mutable = if matches!(
            context,
            ParameterContext::Function | ParameterContext::Closure
        ) {
            self.eat(Tag::Mut).map(|keyword| keyword.span)
        } else {
            None
        };
        let name = self.expect_identifier()?;
        if receiver && name.text == "self" {
            return Ok(Parameter {
                span: Span::new(start, name.span.end),
                mutable,
                name,
                borrow: None,
                ty: None,
            });
        }
        if self.eat(Tag::Colon).is_some() {
            let borrow = if context == ParameterContext::Handler {
                None
            } else {
                self.parse_borrow()
            };
            let ty = self.parse_type_expr()?;
            return Ok(Parameter {
                span: Span::new(start, ty.span.end),
                mutable,
                name,
                borrow,
                ty: Some(ty),
            });
        }
        if matches!(
            context,
            ParameterContext::Closure | ParameterContext::Handler
        ) {
            return Ok(Parameter {
                span: Span::new(start, name.span.end),
                mutable,
                name,
                borrow: None,
                ty: None,
            });
        }
        Err(self.unexpected(vec![Tag::Colon.expected()]))
    }

    /// `&` or `&mut`, if present.
    fn parse_borrow(&mut self) -> Option<Spanned<BorrowKind>> {
        let ampersand = self.eat(Tag::Amp)?;
        Some(match self.eat(Tag::Mut) {
            Some(keyword) => Spanned::new(
                BorrowKind::Mutable,
                Span::new(ampersand.span.start, keyword.span.end),
            ),
            None => Spanned::new(BorrowKind::Shared, ampersand.span),
        })
    }

    fn parse_struct_declaration(&mut self) -> Result<StructDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let type_parameters = self.parse_type_parameters()?;
        let (fields, _) = self.delimited(Tag::LBrace, Tag::RBrace, Self::parse_struct_field)?;
        Ok(StructDeclaration {
            name,
            type_parameters,
            fields,
        })
    }

    fn parse_struct_field(&mut self) -> Result<StructField, FrontendDiagnostic> {
        let start = self.current().span.start;
        let visibility = self.parse_visibility();
        let name = self.expect_identifier()?;
        self.expect(Tag::Colon)?;
        let ty = self.parse_type_expr()?;
        Ok(StructField {
            span: Span::new(start, ty.span.end),
            visibility,
            name,
            ty,
        })
    }

    fn parse_enum_declaration(&mut self) -> Result<EnumDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let type_parameters = self.parse_type_parameters()?;
        let (variants, _) = self.delimited(Tag::LBrace, Tag::RBrace, Self::parse_enum_variant)?;
        Ok(EnumDeclaration {
            name,
            type_parameters,
            variants,
        })
    }

    fn parse_enum_variant(&mut self) -> Result<EnumVariant, FrontendDiagnostic> {
        let start = self.current().span.start;
        let name = self.expect_identifier()?;
        let fields = if self.at(Tag::LParen) {
            let (types, _) = self.delimited1(Tag::LParen, Tag::RParen, Self::parse_type_expr)?;
            VariantFields::Positional(types)
        } else if self.at(Tag::LBrace) {
            let (fields, _) = self.delimited(Tag::LBrace, Tag::RBrace, Self::parse_named_field)?;
            VariantFields::Named(fields)
        } else {
            VariantFields::Unit
        };
        Ok(EnumVariant {
            span: Span::new(start, self.previous_end()),
            name,
            fields,
        })
    }

    fn parse_named_field(&mut self) -> Result<NamedField, FrontendDiagnostic> {
        let start = self.current().span.start;
        let name = self.expect_identifier()?;
        self.expect(Tag::Colon)?;
        let ty = self.parse_type_expr()?;
        Ok(NamedField {
            span: Span::new(start, ty.span.end),
            name,
            ty,
        })
    }

    fn parse_impl_declaration(&mut self) -> Result<DeclarationKind, FrontendDiagnostic> {
        let type_parameters = self.parse_type_parameters()?;
        let first_type = self.parse_named_type()?;
        if self.eat(Tag::For).is_some() {
            let target = self.parse_named_type()?;
            let where_clause = if self.at(Tag::Where) {
                Some(self.parse_where_clause()?)
            } else {
                None
            };
            let members = self.parse_impl_members(false)?;
            Ok(DeclarationKind::TraitImpl(TraitImplDeclaration {
                type_parameters,
                trait_type: first_type,
                target,
                where_clause,
                members,
            }))
        } else {
            let members = self.parse_impl_members(true)?;
            Ok(DeclarationKind::InherentImpl(InherentImplDeclaration {
                type_parameters,
                target: first_type,
                members,
            }))
        }
    }

    fn parse_impl_members(
        &mut self,
        inherent: bool,
    ) -> Result<Vec<ImplMember>, FrontendDiagnostic> {
        let (members, _) =
            self.braced_sequence(Tag::Semicolon, |parser| parser.parse_impl_member(inherent))?;
        Ok(members)
    }

    fn parse_where_clause(&mut self) -> Result<WhereClause, FrontendDiagnostic> {
        let keyword = self.expect(Tag::Where)?;
        let predicates = self.comma_separated1(Tag::LBrace, Self::parse_where_predicate)?;
        Ok(WhereClause {
            span: Span::new(keyword.span.start, self.previous_end()),
            keyword_span: keyword.span,
            predicates,
        })
    }

    fn parse_where_predicate(&mut self) -> Result<WherePredicate, FrontendDiagnostic> {
        let start = self.current().span.start;
        let subject = self.parse_type_expr()?;
        self.expect(Tag::Colon)?;
        let bounds = self.parse_bounds()?;
        let end = bounds.last().expect("where predicate has a bound").span.end;
        Ok(WherePredicate {
            span: Span::new(start, end),
            subject,
            bounds,
        })
    }

    fn parse_bounds(&mut self) -> Result<Vec<NamedType>, FrontendDiagnostic> {
        let mut bounds = vec![self.parse_named_type()?];
        while self.eat(Tag::Plus).is_some() {
            bounds.push(self.parse_named_type()?);
        }
        Ok(bounds)
    }

    fn parse_impl_member(&mut self, inherent: bool) -> Result<ImplMember, FrontendDiagnostic> {
        let start = self.current().span.start;
        let visibility = if inherent {
            self.parse_visibility()
        } else {
            None
        };
        let kind = if self.eat(Tag::Fn).is_some() {
            ImplMemberKind::Function(self.parse_function_declaration()?)
        } else if self.at_contextual("type") {
            self.bump();
            let name = self.expect_identifier()?;
            self.expect(Tag::Equal)?;
            let value = self.parse_type_expr()?;
            ImplMemberKind::AssociatedType(AssociatedTypeValue { name, value })
        } else {
            return Err(self.unexpected(vec![
                Tag::Fn.expected(),
                ExpectedToken::Fixed("type".to_owned()),
            ]));
        };
        Ok(ImplMember {
            span: Span::new(start, self.previous_end()),
            visibility,
            kind,
        })
    }

    fn parse_trait_declaration(&mut self) -> Result<TraitDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let type_parameters = self.parse_type_parameters()?;
        let supertraits = if self.eat(Tag::Colon).is_some() {
            self.parse_bounds()?
        } else {
            Vec::new()
        };
        let (members, _) = self.braced_sequence(Tag::Semicolon, Self::parse_trait_member)?;
        Ok(TraitDeclaration {
            name,
            type_parameters,
            supertraits,
            members,
        })
    }

    fn parse_trait_member(&mut self) -> Result<TraitMember, FrontendDiagnostic> {
        let start = self.current().span.start;
        let kind = if self.eat(Tag::Fn).is_some() {
            TraitMemberKind::Method(self.parse_function_signature(ParameterContext::Function)?)
        } else if self.at_contextual("type") {
            self.bump();
            let name = self.expect_identifier()?;
            let bounds = if self.eat(Tag::Colon).is_some() {
                self.parse_bounds()?
            } else {
                Vec::new()
            };
            let default = if self.eat(Tag::Equal).is_some() {
                Some(self.parse_type_expr()?)
            } else {
                None
            };
            TraitMemberKind::AssociatedType(TraitAssociatedType {
                name,
                bounds,
                default,
            })
        } else {
            return Err(self.unexpected(vec![
                Tag::Fn.expected(),
                ExpectedToken::Fixed("type".to_owned()),
                Tag::RBrace.expected(),
            ]));
        };
        Ok(Spanned::new(kind, Span::new(start, self.previous_end())))
    }

    fn parse_effect_declaration(&mut self) -> Result<EffectDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let type_parameters = self.parse_type_parameters()?;
        let (operations, _) = self.braced_sequence(Tag::Semicolon, Self::parse_effect_operation)?;
        Ok(EffectDeclaration {
            name,
            type_parameters,
            operations,
        })
    }

    fn parse_effect_operation(&mut self) -> Result<EffectOperation, FrontendDiagnostic> {
        let start = self.expect(Tag::Fn)?.span.start;
        let name = self.expect_identifier()?;
        let parameters = self.parse_parameters(ParameterContext::Fixed)?;
        self.expect(Tag::Arrow)?;
        let return_type = self.parse_type_expr()?;
        Ok(EffectOperation {
            span: Span::new(start, return_type.span.end),
            name,
            parameters,
            return_type,
        })
    }

    fn parse_effect_alias_declaration(
        &mut self,
    ) -> Result<EffectAliasDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let type_parameters = self.parse_type_parameters()?;
        self.expect(Tag::Equal)?;
        let effects = self.parse_effect_set()?;
        Ok(EffectAliasDeclaration {
            name,
            type_parameters,
            effects,
        })
    }

    fn parse_extern_declaration(&mut self) -> Result<ExternDeclaration, FrontendDiagnostic> {
        if self.eat(Tag::Fn).is_some() {
            let signature = self.parse_function_signature(ParameterContext::Fixed)?;
            if signature.effects.is_none() {
                return Err(self.unexpected(vec![Tag::With.expected()]));
            }
            Ok(ExternDeclaration::Function(Box::new(signature)))
        } else if self.at_contextual("type") {
            self.bump();
            let name = self.expect_identifier()?;
            let type_parameters = self.parse_type_parameters()?;
            Ok(ExternDeclaration::Type {
                name,
                type_parameters,
            })
        } else {
            Err(self.unexpected(vec![
                Tag::Fn.expected(),
                ExpectedToken::Fixed("type".to_owned()),
            ]))
        }
    }

    fn parse_type_alias_declaration(&mut self) -> Result<TypeAliasDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let type_parameters = self.parse_type_parameters()?;
        self.expect(Tag::Equal)?;
        let value = self.parse_type_expr()?;
        Ok(TypeAliasDeclaration {
            name,
            type_parameters,
            value,
        })
    }

    fn parse_const_declaration(&mut self) -> Result<ConstDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let annotation = if self.eat(Tag::Colon).is_some() {
            Some(self.parse_type_expr()?)
        } else {
            None
        };
        self.expect(Tag::Equal)?;
        let value = self.parse_expr()?;
        Ok(ConstDeclaration {
            name,
            annotation,
            value,
        })
    }

    fn parse_module_declaration(&mut self) -> Result<ModuleDeclaration, FrontendDiagnostic> {
        let name = self.expect_identifier()?;
        let requires = if self.eat(Tag::Requires).is_some() {
            Some(self.parse_effect_set()?)
        } else {
            None
        };
        let ((uses, items), _) = self.enclosed(Tag::LBrace, Tag::RBrace, true, |parser| {
            let uses = parser.parse_use_declarations(Tag::RBrace)?;
            let items = parser.sequence(Tag::RBrace, Tag::Semicolon, |parser| {
                parser.parse_declaration(Tag::RBrace)
            })?;
            Ok((uses, items))
        })?;
        Ok(ModuleDeclaration {
            name,
            requires,
            uses,
            items,
        })
    }

    fn parse_type_parameters(&mut self) -> Result<Vec<TypeParameter>, FrontendDiagnostic> {
        if !self.at(Tag::Less) {
            return Ok(Vec::new());
        }
        let (parameters, _) =
            self.delimited1(Tag::Less, Tag::Greater, Self::parse_type_parameter)?;
        Ok(parameters)
    }

    fn parse_callable_parameters(
        &mut self,
    ) -> Result<(Vec<TypeParameter>, Vec<EffectParameter>), FrontendDiagnostic> {
        let mut type_parameters = Vec::new();
        let mut effect_parameters = Vec::new();
        if self.at(Tag::Less) {
            self.delimited1(Tag::Less, Tag::Greater, |parser| {
                if parser.at(Tag::Effect) {
                    let start = parser.bump().span.start;
                    let name = parser.expect_identifier()?;
                    effect_parameters.push(EffectParameter {
                        span: Span::new(start, name.span.end),
                        name,
                    });
                } else if !effect_parameters.is_empty() {
                    return Err(parser.unexpected(vec![Tag::Effect.expected()]));
                } else {
                    type_parameters.push(parser.parse_type_parameter()?);
                }
                Ok(())
            })?;
        }
        Ok((type_parameters, effect_parameters))
    }

    fn parse_type_parameter(&mut self) -> Result<TypeParameter, FrontendDiagnostic> {
        let start = self.current().span.start;
        let name = self.expect_identifier()?;
        let bounds = if self.eat(Tag::Colon).is_some() {
            self.parse_bounds()?
        } else {
            Vec::new()
        };
        let end = bounds.last().map_or(name.span.end, |bound| bound.span.end);
        Ok(TypeParameter {
            span: Span::new(start, end),
            name,
            bounds,
        })
    }

    fn parse_type_expr(&mut self) -> Result<TypeExpr, FrontendDiagnostic> {
        self.nested(Self::parse_type_level)
    }

    fn parse_type_level(&mut self) -> Result<TypeExpr, FrontendDiagnostic> {
        match self.current_tag() {
            Tag::LParen => self.parse_parenthesized_type(),
            Tag::Fn => self.parse_function_type(),
            Tag::Ident | Tag::Super => {
                let named = self.parse_named_type()?;
                Ok(Spanned::new(TypeKind::Named(named.kind), named.span))
            }
            _ => Err(self.unexpected(type_expectations())),
        }
    }

    fn parse_function_type(&mut self) -> Result<TypeExpr, FrontendDiagnostic> {
        let start = self.expect(Tag::Fn)?.span.start;
        let (parameters, _) = self.delimited(
            Tag::LParen,
            Tag::RParen,
            Self::parse_function_type_parameter,
        )?;
        let ReturnClause {
            borrow: return_borrow,
            ty: return_type,
            effects,
        } = self.parse_return_clause()?;
        Ok(Spanned::new(
            TypeKind::Function(FunctionType {
                parameters,
                return_borrow,
                return_type: return_type.map(Box::new),
                effects,
            }),
            Span::new(start, self.previous_end()),
        ))
    }

    fn parse_function_type_parameter(
        &mut self,
    ) -> Result<FunctionTypeParameter, FrontendDiagnostic> {
        let start = self.current().span.start;
        let borrow = self.parse_borrow();
        let ty = self.parse_type_expr()?;
        Ok(FunctionTypeParameter {
            span: Span::new(start, ty.span.end),
            borrow,
            ty,
        })
    }

    fn parse_named_type(&mut self) -> Result<NamedType, FrontendDiagnostic> {
        let path = self.parse_path(false)?;
        let start = path.span.start;
        let path_end = path.span.end;
        let arguments = self.parse_type_arguments()?;
        let end = if arguments.is_empty() {
            path_end
        } else {
            self.previous_end()
        };
        Ok(Spanned::new(
            NamedTypeKind { path, arguments },
            Span::new(start, end),
        ))
    }

    fn parse_type_arguments(&mut self) -> Result<Vec<TypeArgument>, FrontendDiagnostic> {
        if !self.at(Tag::Less) {
            return Ok(Vec::new());
        }
        let (arguments, _) = self.delimited1(Tag::Less, Tag::Greater, Self::parse_type_argument)?;
        Ok(arguments)
    }

    fn parse_type_argument(&mut self) -> Result<TypeArgument, FrontendDiagnostic> {
        if self.at(Tag::Ident) && self.nth_tag(1) == Tag::Equal {
            let start = self.current().span.start;
            let name = self.expect_identifier()?;
            self.expect(Tag::Equal)?;
            let value = self.parse_type_expr()?;
            Ok(TypeArgument::AssociatedType {
                span: Span::new(start, value.span.end),
                name,
                value,
            })
        } else {
            Ok(TypeArgument::Type(self.parse_type_expr()?))
        }
    }

    fn parse_parenthesized_type(&mut self) -> Result<TypeExpr, FrontendDiagnostic> {
        let (kind, span) = self.enclosed(Tag::LParen, Tag::RParen, false, |parser| {
            let first = parser.parse_type_expr()?;
            if parser.eat(Tag::Comma).is_none() {
                return Ok(TypeKind::Grouped(Box::new(first)));
            }
            let rest = parser.comma_separated1(Tag::RParen, Self::parse_type_expr)?;
            Ok(TypeKind::Tuple(
                std::iter::once(first).chain(rest).collect(),
            ))
        })?;
        Ok(Spanned::new(kind, span))
    }

    fn parse_effect_set(&mut self) -> Result<EffectSet, FrontendDiagnostic> {
        let (effects, span) = self.delimited(Tag::LBrace, Tag::RBrace, Self::parse_effect_expr)?;
        Ok(EffectSet { span, effects })
    }

    fn parse_effect_expr(&mut self) -> Result<EffectExpr, FrontendDiagnostic> {
        let start = self.current().span.start;
        let kind = if self.eat(Tag::Unsafe).is_some() {
            EffectKind::Unsafe
        } else if self.at(Tag::Ident) || self.at(Tag::Super) {
            let path = self.parse_path(false)?;
            let (arguments, effect_arguments) = self.parse_effect_application_arguments()?;
            EffectKind::Named {
                path,
                arguments,
                effect_arguments,
            }
        } else {
            return Err(self.unexpected(vec![
                Tag::Ident.expected(),
                Tag::Super.expected(),
                Tag::Unsafe.expected(),
            ]));
        };
        Ok(Spanned::new(kind, Span::new(start, self.previous_end())))
    }

    fn parse_effect_application_arguments(
        &mut self,
    ) -> Result<(Vec<TypeExpr>, Vec<EffectRowArgument>), FrontendDiagnostic> {
        let mut arguments = Vec::new();
        let mut effect_arguments = Vec::new();
        if self.at(Tag::Less) {
            self.delimited1(Tag::Less, Tag::Greater, |parser| {
                // The first argument is always a type.
                if arguments.is_empty() {
                    arguments.push(parser.parse_type_expr()?);
                } else if let Some(effect) = parser.eat(Tag::Effect) {
                    let effects = parser.parse_effect_set()?;
                    effect_arguments.push(EffectRowArgument {
                        span: Span::new(effect.span.start, effects.span.end),
                        effects,
                    });
                } else if !effect_arguments.is_empty() {
                    return Err(
                        parser.unexpected(vec![Tag::Effect.expected(), Tag::Greater.expected()])
                    );
                } else {
                    arguments.push(parser.parse_type_expr()?);
                }
                Ok(())
            })?;
        }
        Ok((arguments, effect_arguments))
    }

    fn parse_path(&mut self, stop_before_use_items: bool) -> Result<Path, FrontendDiagnostic> {
        let start = self.current().span.start;
        let mut segments = vec![self.parse_path_segment()?];
        while self.at(Tag::ColonColon) {
            if stop_before_use_items && self.nth_tag(1) == Tag::LBrace {
                break;
            }
            self.bump();
            segments.push(self.parse_path_segment()?);
        }
        Ok(Path {
            span: Span::new(start, self.previous_end()),
            segments,
        })
    }

    fn parse_path_segment(&mut self) -> Result<PathSegment, FrontendDiagnostic> {
        if let Some(token) = self.eat(Tag::Super) {
            Ok(PathSegment::Super(token.span))
        } else if self.at(Tag::Ident) {
            Ok(PathSegment::Identifier(self.expect_identifier()?))
        } else {
            Err(self.unexpected(vec![Tag::Ident.expected(), Tag::Super.expected()]))
        }
    }

    fn parse_expr(&mut self) -> Result<Expr, FrontendDiagnostic> {
        self.parse_expr_with_named_construction(true)
    }

    fn parse_control_head(&mut self) -> Result<Expr, FrontendDiagnostic> {
        self.parse_expr_with_named_construction(false)
    }

    fn parse_expr_with_named_construction(
        &mut self,
        allow_named_construction: bool,
    ) -> Result<Expr, FrontendDiagnostic> {
        let mut expression = self.parse_binary(allow_named_construction, 1)?;
        while self.eat(Tag::Catch).is_some() {
            let (arms, body_span) = self.parse_match_body()?;
            let span = Span::new(expression.span.start, body_span.end);
            expression = Spanned::new(
                ExprKind::Catch {
                    expression: Box::new(expression),
                    arms,
                },
                span,
            );
        }
        Ok(expression)
    }

    fn parse_binary(
        &mut self,
        allow_named: bool,
        min_precedence: u8,
    ) -> Result<Expr, FrontendDiagnostic> {
        // Descend only for an actual operator, rather than retaining every
        // precedence level on the stack around each nested primary expression.
        let mut expression = self.parse_unary(allow_named)?;
        let mut max_precedence = u8::MAX;
        while let Some((kind, precedence)) = binary_operator(self.current_tag()) {
            if precedence < min_precedence || precedence > max_precedence || self.line_break_here()
            {
                break;
            }
            let operator = self.bump();
            let right = self.parse_binary(allow_named, precedence + 1)?;
            expression = make_binary(expression, operator.span, kind, right);
            // Leave a disallowed chain for the enclosing production's normal
            // diagnostic. Its operators cannot be consumed by a lower level.
            max_precedence = if matches!(
                kind,
                BinaryOperator::Equal
                    | BinaryOperator::NotEqual
                    | BinaryOperator::Less
                    | BinaryOperator::Greater
                    | BinaryOperator::LessEqual
                    | BinaryOperator::GreaterEqual
                    | BinaryOperator::RangeExclusive
                    | BinaryOperator::RangeInclusive
            ) {
                precedence - 1
            } else {
                precedence
            };
        }
        // `&` only borrows; after an operand on the same line it is a mistaken
        // binary operator, most likely meant as `&&`.
        if self.at(Tag::Amp) && !self.line_break_here() {
            return Err(self.unexpected(vec![Tag::AndAnd.expected()]));
        }
        Ok(expression)
    }

    fn parse_unary(&mut self, allow_named: bool) -> Result<Expr, FrontendDiagnostic> {
        self.nested(|parser| parser.parse_unary_level(allow_named))
    }

    fn parse_unary_level(&mut self, allow_named: bool) -> Result<Expr, FrontendDiagnostic> {
        if let Some(borrow) = self.parse_borrow() {
            let operand = self.parse_unary(allow_named)?;
            let span = Span::new(borrow.span.start, operand.span.end);
            return Ok(Spanned::new(
                ExprKind::Borrow {
                    kind: borrow,
                    operand: Box::new(operand),
                },
                span,
            ));
        }
        let Some(kind) = unary_operator(self.current_tag()) else {
            return self.parse_postfix(allow_named);
        };
        let operator = self.bump();
        let operand = self.parse_unary(allow_named)?;
        let span = Span::new(operator.span.start, operand.span.end);
        Ok(Spanned::new(
            ExprKind::Unary {
                operator: Spanned::new(kind, operator.span),
                operand: Box::new(operand),
            },
            span,
        ))
    }

    fn parse_postfix(&mut self, allow_named: bool) -> Result<Expr, FrontendDiagnostic> {
        // Keep the postfix loop's temporaries out of the recursive primary path.
        let expression = self.parse_primary(allow_named)?;
        self.parse_postfix_tail(expression)
    }

    fn parse_postfix_tail(&mut self, mut expression: Expr) -> Result<Expr, FrontendDiagnostic> {
        loop {
            if self.at(Tag::LParen) && !self.line_break_here() {
                let (arguments, end) = self.parse_call_arguments()?;
                let span = Span::new(expression.span.start, end);
                expression = Spanned::new(
                    ExprKind::Call {
                        callee: Box::new(expression),
                        arguments,
                    },
                    span,
                );
                continue;
            }
            if self.at(Tag::LBracket) && !self.line_break_here() {
                let (index, end) = self.parse_index()?;
                let span = Span::new(expression.span.start, end);
                expression = Spanned::new(
                    ExprKind::Index {
                        receiver: Box::new(expression),
                        index: Box::new(index),
                    },
                    span,
                );
                continue;
            }
            if self.eat(Tag::Dot).is_some() {
                if self.at(Tag::Integer) {
                    let index = self.expect_integer()?;
                    let span = Span::new(expression.span.start, index.span.end);
                    expression = Spanned::new(
                        ExprKind::TupleField {
                            receiver: Box::new(expression),
                            index,
                        },
                        span,
                    );
                } else {
                    let name = self.expect_identifier()?;
                    if self.at(Tag::LParen) && !self.line_break_here() {
                        let (arguments, end) = self.parse_call_arguments()?;
                        let span = Span::new(expression.span.start, end);
                        expression = Spanned::new(
                            ExprKind::MethodCall {
                                receiver: Box::new(expression),
                                method: name,
                                arguments,
                            },
                            span,
                        );
                    } else {
                        let span = Span::new(expression.span.start, name.span.end);
                        expression = Spanned::new(
                            ExprKind::Field {
                                receiver: Box::new(expression),
                                name,
                            },
                            span,
                        );
                    }
                }
                continue;
            }
            return Ok(expression);
        }
    }

    fn parse_index(&mut self) -> Result<(Expr, usize), FrontendDiagnostic> {
        let (index, span) = self.enclosed(Tag::LBracket, Tag::RBracket, false, Self::parse_expr)?;
        Ok((index, span.end))
    }

    fn parse_call_arguments(&mut self) -> Result<(Vec<Expr>, usize), FrontendDiagnostic> {
        let (arguments, span) = self.delimited(Tag::LParen, Tag::RParen, Self::parse_expr)?;
        Ok((arguments, span.end))
    }

    fn parse_primary(&mut self, allow_named: bool) -> Result<Expr, FrontendDiagnostic> {
        match primary_parser(self.current_tag()) {
            Some(parse) => parse(self, allow_named),
            None => Err(self.unexpected(expression_expectations())),
        }
    }

    /// Consumes the current token and makes a node of its text with `kind`.
    fn literal<K>(&mut self, kind: impl FnOnce(String) -> K) -> Spanned<K> {
        let token = self.bump();
        Spanned::new(kind(token.text), token.span)
    }

    fn parse_path_expression(&mut self, allow_named: bool) -> Result<Expr, FrontendDiagnostic> {
        let path = self.parse_path(false)?;
        if allow_named && self.at(Tag::LBrace) && !self.line_break_here() {
            self.parse_named_construct(path)
        } else {
            let span = path.span;
            Ok(Spanned::new(ExprKind::Path(path), span))
        }
    }

    fn parse_block_expression(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let block = self.parse_block()?;
        let span = block.span;
        Ok(Spanned::new(ExprKind::Block(block), span))
    }

    fn parse_interpolated_string(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let first = self.expect(Tag::InterpolationStart)?;
        let start = first.span.start;
        let mut parts = vec![InterpolationPart::String(StringValue {
            span: first.span,
            value: first.text,
        })];
        let end = self.with_newlines(false, |parser| {
            loop {
                parts.push(InterpolationPart::Expression(Box::new(
                    parser.parse_expr()?,
                )));
                if !parser.at(Tag::InterpolationMiddle) && !parser.at(Tag::InterpolationEnd) {
                    return Err(parser.unexpected(vec![
                        Tag::InterpolationMiddle.expected(),
                        Tag::InterpolationEnd.expected(),
                    ]));
                }
                let token = parser.bump();
                parts.push(InterpolationPart::String(StringValue {
                    span: token.span,
                    value: token.text,
                }));
                if token.tag == Tag::InterpolationEnd {
                    return Ok(token.span.end);
                }
            }
        })?;
        Ok(Spanned::new(
            ExprKind::InterpolatedString(parts),
            Span::new(start, end),
        ))
    }

    fn parse_named_construct(&mut self, path: Path) -> Result<Expr, FrontendDiagnostic> {
        let start = path.span.start;
        let (entries, braces) = self.enclosed(Tag::LBrace, Tag::RBrace, false, |parser| {
            let mut entries = Vec::new();
            if let Some(dots) = parser.eat(Tag::DotDot) {
                let value = parser.parse_expr()?;
                entries.push(ConstructEntry {
                    span: Span::new(dots.span.start, value.span.end),
                    kind: ConstructEntryKind::Spread(value),
                });
                if parser.eat(Tag::Comma).is_none() {
                    return Ok(entries);
                }
            }
            entries.extend(parser.comma_separated(Tag::RBrace, Self::parse_construct_field)?);
            Ok(entries)
        })?;
        Ok(Spanned::new(
            ExprKind::NamedConstruct { path, entries },
            Span::new(start, braces.end),
        ))
    }

    fn parse_construct_field(&mut self) -> Result<ConstructEntry, FrontendDiagnostic> {
        let start = self.current().span.start;
        let name = self.expect_identifier()?;
        let value = if self.eat(Tag::Colon).is_some() {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let end = value.as_ref().map_or(name.span.end, |value| value.span.end);
        Ok(ConstructEntry {
            span: Span::new(start, end),
            kind: ConstructEntryKind::Field { name, value },
        })
    }

    fn parse_list_literal(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let (elements, span) = self.delimited(Tag::LBracket, Tag::RBracket, Self::parse_expr)?;
        Ok(Spanned::new(ExprKind::List(elements), span))
    }

    fn parse_parenthesized_or_tuple(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let (kind, span) = self.enclosed(Tag::LParen, Tag::RParen, false, |parser| {
            if parser.at(Tag::RParen) {
                return Ok(ExprKind::Unit);
            }
            let first = parser.parse_expr()?;
            if parser.eat(Tag::Comma).is_none() {
                return Ok(ExprKind::Parenthesized(Box::new(first)));
            }
            let rest = parser.comma_separated1(Tag::RParen, Self::parse_expr)?;
            Ok(ExprKind::Tuple(
                std::iter::once(first).chain(rest).collect(),
            ))
        })?;
        Ok(Spanned::new(kind, span))
    }

    fn parse_if_expression(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let start = self.expect(Tag::If)?.span.start;
        let condition = self.parse_control_head()?;
        let then_branch = self.parse_block()?;
        let else_branch = if self.eat(Tag::Else).is_some() {
            if self.at(Tag::If) {
                Some(Box::new(self.parse_if_expression()?))
            } else {
                Some(Box::new(self.parse_block_expression()?))
            }
        } else {
            None
        };
        let end = else_branch
            .as_ref()
            .map_or(then_branch.span.end, |branch| branch.span.end);
        Ok(Spanned::new(
            ExprKind::If {
                condition: Box::new(condition),
                then_branch,
                else_branch,
            },
            Span::new(start, end),
        ))
    }

    fn parse_match_expression(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let start = self.expect(Tag::Match)?.span.start;
        let scrutinee = Box::new(self.parse_control_head()?);
        let (arms, body_span) = self.parse_match_body()?;
        Ok(Spanned::new(
            ExprKind::Match { scrutinee, arms },
            Span::new(start, body_span.end),
        ))
    }

    fn parse_match_body(&mut self) -> Result<(Vec<MatchArm>, Span), FrontendDiagnostic> {
        self.braced_sequence(Tag::Comma, Self::parse_match_arm)
    }

    fn parse_match_arm(&mut self) -> Result<MatchArm, FrontendDiagnostic> {
        let start = self.current().span.start;
        let pattern = self.parse_or_pattern()?;
        let guard = if self.eat(Tag::If).is_some() {
            Some(self.parse_expr()?)
        } else {
            None
        };
        self.expect(Tag::FatArrow)?;
        let body = self.parse_expr()?;
        Ok(MatchArm {
            span: Span::new(start, body.span.end),
            pattern,
            guard,
            body,
        })
    }

    fn parse_handle_expression(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let start = self.expect(Tag::Handle)?.span.start;
        let body = self.parse_block()?;
        self.expect(Tag::With)?;
        let (handlers, braces) = self.braced_sequence(Tag::Comma, Self::parse_handler)?;
        Ok(Spanned::new(
            ExprKind::Handle { body, handlers },
            Span::new(start, braces.end),
        ))
    }

    fn parse_handler(&mut self) -> Result<Handler, FrontendDiagnostic> {
        let start = self.current().span.start;
        let effect = self.parse_path(false)?;
        self.expect(Tag::Dot)?;
        let operation = self.expect_identifier()?;
        let parameters = self.parse_parameters(ParameterContext::Handler)?;
        self.expect(Tag::FatArrow)?;
        let body = self.parse_expr()?;
        Ok(Handler {
            span: Span::new(start, body.span.end),
            effect,
            operation,
            parameters,
            body,
        })
    }

    fn parse_closure_expression(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let start = self.expect(Tag::Fn)?.span.start;
        let parameters = self.parse_parameters(ParameterContext::Closure)?;
        let ReturnClause {
            borrow: return_borrow,
            ty: return_type,
            effects,
        } = self.parse_return_clause()?;
        let body = self.parse_block()?;
        let end = body.span.end;
        Ok(Spanned::new(
            ExprKind::Closure(ClosureExpression {
                parameters,
                return_borrow,
                return_type: return_type.map(Box::new),
                effects,
                body,
            }),
            Span::new(start, end),
        ))
    }

    fn parse_unsafe_expression(&mut self) -> Result<Expr, FrontendDiagnostic> {
        let start = self.expect(Tag::Unsafe)?.span.start;
        let body = self.parse_block()?;
        let end = body.span.end;
        Ok(Spanned::new(ExprKind::Unsafe(body), Span::new(start, end)))
    }

    fn parse_block(&mut self) -> Result<Block, FrontendDiagnostic> {
        self.nested(Self::parse_block_level)
    }

    fn parse_block_level(&mut self) -> Result<Block, FrontendDiagnostic> {
        let (mut statements, span) = self.braced_sequence(Tag::Semicolon, Self::parse_statement)?;
        let tail = take_tail(&mut statements);
        Ok(Block {
            span,
            statements,
            tail,
        })
    }

    fn parse_statement(&mut self) -> Result<Statement, FrontendDiagnostic> {
        if self.at(Tag::Eof) {
            return Err(self.unexpected(vec![Tag::RBrace.expected()]));
        }
        // Keep the keyword statements' temporaries out of the recursive
        // expression path.
        if self.at_keyword_statement() {
            self.parse_keyword_statement()
        } else {
            self.parse_expression_statement()
        }
    }

    fn at_keyword_statement(&self) -> bool {
        match self.current_tag() {
            Tag::Let
            | Tag::Return
            | Tag::Break
            | Tag::Continue
            | Tag::While
            | Tag::For
            | Tag::Loop => true,
            Tag::If => self.nth_tag(1) == Tag::Let,
            _ => false,
        }
    }

    fn parse_expression_statement(&mut self) -> Result<Statement, FrontendDiagnostic> {
        let start = self.current().span.start;
        let expression = self.parse_expr()?;
        let kind = match assignment_operator(self.current_tag()) {
            Some(operator) => self.parse_assignment(expression, operator)?,
            None => StatementKind::Expression(expression),
        };
        Ok(Spanned::new(kind, Span::new(start, self.previous_end())))
    }

    fn parse_assignment(
        &mut self,
        target: Expr,
        operator: AssignmentOperator,
    ) -> Result<StatementKind, FrontendDiagnostic> {
        let operator_token = self.bump();
        let target = expression_place(target)?;
        let value = self.parse_expr()?;
        Ok(StatementKind::Assignment {
            target,
            operator: Spanned::new(operator, operator_token.span),
            value,
        })
    }

    fn parse_keyword_statement(&mut self) -> Result<Statement, FrontendDiagnostic> {
        let start = self.current().span.start;
        let kind = match self.current_tag() {
            Tag::Let => self.parse_let_statement()?,
            Tag::Return => {
                self.bump();
                let value = if self.at_item_end() {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                StatementKind::Return(value)
            }
            Tag::Break => {
                self.bump();
                StatementKind::Break
            }
            Tag::Continue => {
                self.bump();
                StatementKind::Continue
            }
            Tag::If if self.nth_tag(1) == Tag::Let => self.parse_if_let_statement()?,
            Tag::While => {
                self.bump();
                let condition = self.parse_control_head()?;
                let body = self.parse_block()?;
                StatementKind::While { condition, body }
            }
            Tag::For => self.parse_for_statement()?,
            Tag::Loop => {
                self.bump();
                StatementKind::Loop(self.parse_block()?)
            }
            _ => unreachable!("only keyword statements reach this parser"),
        };
        Ok(Spanned::new(kind, Span::new(start, self.previous_end())))
    }

    fn parse_let_statement(&mut self) -> Result<StatementKind, FrontendDiagnostic> {
        self.expect(Tag::Let)?;
        let binding = if self.at(Tag::LParen) {
            LetBinding::Tuple(self.parse_pattern()?)
        } else {
            let mutable = self.eat(Tag::Mut).map(|keyword| keyword.span);
            let name = self.expect_identifier()?;
            let (annotation_borrow, annotation) = if self.eat(Tag::Colon).is_some() {
                (self.parse_borrow(), Some(self.parse_type_expr()?))
            } else {
                (None, None)
            };
            LetBinding::Name {
                name,
                mutable,
                annotation_borrow,
                annotation,
            }
        };
        self.expect(Tag::Equal)?;
        let value = self.parse_expr()?;
        Ok(StatementKind::Let { binding, value })
    }

    fn parse_if_let_statement(&mut self) -> Result<StatementKind, FrontendDiagnostic> {
        self.expect(Tag::If)?;
        self.expect(Tag::Let)?;
        let pattern = self.parse_pattern()?;
        self.expect(Tag::Equal)?;
        let value = self.parse_control_head()?;
        let then_branch = self.parse_block()?;
        let else_branch = if self.eat(Tag::Else).is_some() {
            Some(self.parse_block()?)
        } else {
            None
        };
        Ok(StatementKind::IfLet {
            pattern,
            value,
            then_branch,
            else_branch,
        })
    }

    fn parse_for_statement(&mut self) -> Result<StatementKind, FrontendDiagnostic> {
        self.expect(Tag::For)?;
        let binding = if self.at(Tag::LParen) {
            let (names, span) = self.enclosed(Tag::LParen, Tag::RParen, false, |parser| {
                let first = parser.expect_identifier()?;
                parser.expect(Tag::Comma)?;
                let rest = parser.comma_separated1(Tag::RParen, Self::expect_identifier)?;
                Ok(std::iter::once(first).chain(rest).collect())
            })?;
            ForBinding::Tuple { span, names }
        } else {
            ForBinding::Name(self.expect_identifier()?)
        };
        self.expect(Tag::In)?;
        let iterable = self.parse_control_head()?;
        let body = self.parse_block()?;
        Ok(StatementKind::For {
            binding,
            iterable,
            body,
        })
    }

    fn parse_or_pattern(&mut self) -> Result<OrPattern, FrontendDiagnostic> {
        let first = self.parse_pattern()?;
        let start = first.span.start;
        let mut alternatives = vec![first];
        while self.eat(Tag::Pipe).is_some() {
            alternatives.push(self.parse_pattern()?);
        }
        let end = alternatives.last().expect("pattern is nonempty").span.end;
        Ok(OrPattern {
            span: Span::new(start, end),
            alternatives,
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, FrontendDiagnostic> {
        self.nested(Self::parse_pattern_level)
    }

    fn parse_pattern_level(&mut self) -> Result<Pattern, FrontendDiagnostic> {
        match pattern_parser(self.current_tag()) {
            Some(parse) => parse(self),
            None => Err(self.unexpected(pattern_expectations())),
        }
    }

    fn parse_identifier_pattern(&mut self) -> Result<Pattern, FrontendDiagnostic> {
        if self.at_contextual("_")
            && !matches!(self.nth_tag(1), Tag::ColonColon | Tag::LParen | Tag::LBrace)
        {
            let token = self.bump();
            return Ok(Spanned::new(PatternKind::Wildcard, token.span));
        }
        self.parse_path_pattern()
    }

    fn parse_path_pattern(&mut self) -> Result<Pattern, FrontendDiagnostic> {
        let path = self.parse_path(false)?;
        let start = path.span.start;
        let fields = if self.at(Tag::LParen) {
            let (patterns, _) = self.delimited1(Tag::LParen, Tag::RParen, Self::parse_pattern)?;
            Some(PatternFields::Positional(patterns))
        } else if self.at(Tag::LBrace) && !self.line_break_here() {
            let ((fields, rest), _) = self.enclosed(
                Tag::LBrace,
                Tag::RBrace,
                false,
                Self::parse_named_pattern_fields,
            )?;
            Some(PatternFields::Named { fields, rest })
        } else {
            None
        };
        Ok(Spanned::new(
            PatternKind::Path { path, fields },
            Span::new(start, self.previous_end()),
        ))
    }

    /// The named fields of a pattern and the span of its `..`, if any.
    fn parse_named_pattern_fields(
        &mut self,
    ) -> Result<(Vec<NamedPatternField>, Option<Span>), FrontendDiagnostic> {
        let mut fields = Vec::new();
        loop {
            if let Some(rest) = self.eat(Tag::DotDot) {
                self.eat(Tag::Comma);
                return Ok((fields, Some(rest.span)));
            }
            if self.at(Tag::RBrace) {
                return Ok((fields, None));
            }
            fields.push(self.parse_named_pattern_field()?);
            if self.eat(Tag::Comma).is_none() {
                return Ok((fields, None));
            }
        }
    }

    fn parse_named_pattern_field(&mut self) -> Result<NamedPatternField, FrontendDiagnostic> {
        let start = self.current().span.start;
        let name = self.expect_identifier()?;
        let pattern = if self.eat(Tag::Colon).is_some() {
            Some(self.parse_pattern()?)
        } else {
            None
        };
        let end = pattern.as_ref().map_or(name.span.end, |item| item.span.end);
        Ok(NamedPatternField {
            span: Span::new(start, end),
            name,
            pattern,
        })
    }

    fn parse_tuple_pattern(&mut self) -> Result<Pattern, FrontendDiagnostic> {
        let (patterns, span) = self.enclosed(Tag::LParen, Tag::RParen, false, |parser| {
            let first = parser.parse_pattern()?;
            parser.expect(Tag::Comma)?;
            let rest = parser.comma_separated1(Tag::RParen, Self::parse_pattern)?;
            Ok(std::iter::once(first).chain(rest).collect())
        })?;
        Ok(Spanned::new(PatternKind::Tuple(patterns), span))
    }

    fn expect_identifier(&mut self) -> Result<Identifier, FrontendDiagnostic> {
        let token = self.expect(Tag::Ident)?;
        Ok(Identifier {
            text: token.text,
            span: token.span,
        })
    }

    fn expect_integer(&mut self) -> Result<StringValue, FrontendDiagnostic> {
        let token = self.expect(Tag::Integer)?;
        Ok(StringValue {
            span: token.span,
            value: token.text,
        })
    }

    /// Runs `parse` in a construct where line breaks are or are not
    /// significant, then restores the enclosing setting.
    fn with_newlines<T>(&mut self, newlines: bool, parse: impl FnOnce(&mut Self) -> T) -> T {
        let saved = std::mem::replace(&mut self.newlines, newlines);
        let result = parse(self);
        self.newlines = saved;
        result
    }

    /// Parses `open`, then `inner` and `close` with line breaks significant
    /// or not, and returns what `inner` parsed with the span from `open` to
    /// `close`.
    fn enclosed<T>(
        &mut self,
        open: Tag,
        close: Tag,
        newlines: bool,
        inner: impl FnOnce(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<(T, Span), FrontendDiagnostic> {
        let start = self.expect(open)?.span.start;
        self.with_newlines(newlines, |parser| {
            let value = inner(parser)?;
            let end = parser.expect(close)?.span.end;
            Ok((value, Span::new(start, end)))
        })
    }

    /// Parses `open`, any number of `item`s separated by `,` and `close`, with
    /// line breaks insignificant.
    fn delimited<T>(
        &mut self,
        open: Tag,
        close: Tag,
        item: impl FnMut(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<(Vec<T>, Span), FrontendDiagnostic> {
        self.enclosed(open, close, false, |parser| {
            parser.comma_separated(close, item)
        })
    }

    /// Like [`Self::delimited`], with at least one item.
    fn delimited1<T>(
        &mut self,
        open: Tag,
        close: Tag,
        item: impl FnMut(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<(Vec<T>, Span), FrontendDiagnostic> {
        self.enclosed(open, close, false, |parser| {
            parser.comma_separated1(close, item)
        })
    }

    /// Parses any number of `item`s separated by `,` up to `close`, allowing
    /// a trailing `,`.
    fn comma_separated<T>(
        &mut self,
        close: Tag,
        item: impl FnMut(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<Vec<T>, FrontendDiagnostic> {
        if self.at(close) {
            return Ok(Vec::new());
        }
        self.comma_separated1(close, item)
    }

    /// Like [`Self::comma_separated`], with at least one item.
    fn comma_separated1<T>(
        &mut self,
        close: Tag,
        mut item: impl FnMut(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<Vec<T>, FrontendDiagnostic> {
        let mut items = vec![item(self)?];
        while self.eat(Tag::Comma).is_some() && !self.at(close) {
            items.push(item(self)?);
        }
        Ok(items)
    }

    /// Parses `{`, a statement sequence of `item`s separated by line breaks
    /// or `separator`, and `}`.
    fn braced_sequence<T>(
        &mut self,
        separator: Tag,
        item: impl FnMut(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<(Vec<T>, Span), FrontendDiagnostic> {
        self.enclosed(Tag::LBrace, Tag::RBrace, true, |parser| {
            parser.sequence(Tag::RBrace, separator, item)
        })
    }

    /// Parses a statement sequence of `item`s up to `close`, separated by line
    /// breaks or `separator`.
    fn sequence<T>(
        &mut self,
        close: Tag,
        separator: Tag,
        mut item: impl FnMut(&mut Self) -> Result<T, FrontendDiagnostic>,
    ) -> Result<Vec<T>, FrontendDiagnostic> {
        let mut items = Vec::new();
        loop {
            self.at_item_start = true;
            if self.at(close) {
                return Ok(items);
            }
            items.push(item(self)?);
            self.end_item(close, separator)?;
        }
    }

    /// Whether a significant line break separates the current token from the
    /// previous one, so the current token cannot continue an expression.
    fn line_break_here(&self) -> bool {
        self.newlines && self.current().newline_before
    }

    /// Whether the current item ends before the current token, which is how
    /// `return` without a value is recognized.
    fn at_item_end(&self) -> bool {
        matches!(
            self.current_tag(),
            Tag::RBrace | Tag::Semicolon | Tag::Comma | Tag::Eof
        ) || self.line_break_here()
    }

    fn at_contextual(&self, spelling: &str) -> bool {
        self.at(Tag::Ident) && self.current().text == spelling
    }

    fn at(&self, tag: Tag) -> bool {
        self.current_tag() == tag
    }

    fn current_tag(&self) -> Tag {
        self.current().tag
    }

    fn nth_tag(&self, distance: usize) -> Tag {
        self.tokens
            .get(self.index + distance)
            .map_or(Tag::Eof, |token| token.tag)
    }

    fn current(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn bump(&mut self) -> Token {
        let token = self.current().clone();
        if self.newlines
            && token.newline_before
            && !self.at_item_start
            && self.layout_error.is_none()
            && !continues_line(self.previous_tag(), token.tag)
        {
            self.layout_error = Some(FrontendDiagnostic::layout(
                token.span,
                LayoutDiagnosticKind::UnexpectedLineBreak,
            ));
        }
        self.at_item_start = false;
        if token.tag != Tag::Eof {
            self.index += 1;
        }
        token
    }

    fn eat(&mut self, tag: Tag) -> Option<Token> {
        self.at(tag).then(|| self.bump())
    }

    fn expect(&mut self, tag: Tag) -> Result<Token, FrontendDiagnostic> {
        if self.at(tag) {
            Ok(self.bump())
        } else {
            Err(self.unexpected(vec![tag.expected()]))
        }
    }

    fn unexpected(&self, expected: Vec<ExpectedToken>) -> FrontendDiagnostic {
        FrontendDiagnostic::unexpected(self.current().span, self.current_tag().found(), expected)
    }

    fn previous_tag(&self) -> Tag {
        self.index
            .checked_sub(1)
            .map_or(Tag::Eof, |index| self.tokens[index].tag)
    }

    fn previous_end(&self) -> usize {
        self.tokens[self.index - 1].span.end
    }
}

/// Whether a line break between `previous` and `next` continues the current
/// item: the previous line ends with an operator or opening delimiter, or the
/// next line starts with a token that can only continue an item.
fn continues_line(previous: Tag, next: Tag) -> bool {
    matches!(
        next,
        Tag::Dot | Tag::Else | Tag::Catch | Tag::With | Tag::RParen | Tag::RBracket | Tag::RBrace
    ) || matches!(
        previous,
        Tag::Plus
            | Tag::Minus
            | Tag::Star
            | Tag::Slash
            | Tag::Percent
            | Tag::EqualEqual
            | Tag::BangEqual
            | Tag::Less
            | Tag::Greater
            | Tag::LessEqual
            | Tag::GreaterEqual
            | Tag::AndAnd
            | Tag::OrOr
            | Tag::Bang
            | Tag::Pipe
            | Tag::Amp
            | Tag::Equal
            | Tag::PlusEqual
            | Tag::MinusEqual
            | Tag::StarEqual
            | Tag::SlashEqual
            | Tag::PercentEqual
            | Tag::DotDot
            | Tag::DotDotEqual
            | Tag::Dot
            | Tag::ColonColon
            | Tag::Arrow
            | Tag::FatArrow
            | Tag::Comma
            | Tag::Colon
            | Tag::LParen
            | Tag::LBracket
            | Tag::LBrace
    )
}

/// Moves a final expression statement into the block tail.
fn take_tail(statements: &mut Vec<Statement>) -> Option<Box<Expr>> {
    if !matches!(
        statements.last(),
        Some(Spanned {
            kind: StatementKind::Expression(_),
            ..
        })
    ) {
        return None;
    }
    let Some(Spanned {
        kind: StatementKind::Expression(expression),
        ..
    }) = statements.pop()
    else {
        unreachable!("the last statement was checked")
    };
    Some(Box::new(expression))
}

/// Converts a parsed assignment target into a place, or reports that it is not
/// a local name followed by field, tuple-field and index projections.
fn expression_place(expression: Expr) -> Result<PlaceExpr, FrontendDiagnostic> {
    let span = expression.span;
    let mut projections = Vec::new();
    let mut current = expression;
    loop {
        match current.kind {
            ExprKind::Path(path) if path.segments.len() == 1 => {
                let Some(PathSegment::Identifier(root)) = path.segments.into_iter().next() else {
                    break;
                };
                projections.reverse();
                return Ok(PlaceExpr {
                    span,
                    root,
                    projections,
                });
            }
            ExprKind::Field { receiver, name } => {
                projections.push(PlaceProjection::Field(name));
                current = *receiver;
            }
            ExprKind::TupleField { receiver, index } => {
                projections.push(PlaceProjection::TupleField(index));
                current = *receiver;
            }
            ExprKind::Index { receiver, index } => {
                projections.push(PlaceProjection::Index(index));
                current = *receiver;
            }
            _ => break,
        }
    }
    Err(FrontendDiagnostic::expected_place(span))
}

fn assignment_operator(tag: Tag) -> Option<AssignmentOperator> {
    Some(match tag {
        Tag::Equal => AssignmentOperator::Assign,
        Tag::PlusEqual => AssignmentOperator::AddAssign,
        Tag::MinusEqual => AssignmentOperator::SubtractAssign,
        Tag::StarEqual => AssignmentOperator::MultiplyAssign,
        Tag::SlashEqual => AssignmentOperator::DivideAssign,
        Tag::PercentEqual => AssignmentOperator::RemainderAssign,
        _ => return None,
    })
}

fn declaration_expectations(
    allow_visibility: bool,
    enclosing_end: Option<Tag>,
) -> Vec<ExpectedToken> {
    let mut expected = vec![
        Tag::Fn.expected(),
        Tag::Struct.expected(),
        Tag::Enum.expected(),
        Tag::Impl.expected(),
        Tag::Trait.expected(),
        Tag::Effect.expected(),
        Tag::Extern.expected(),
        Tag::Const.expected(),
        Tag::Mod.expected(),
        ExpectedToken::Fixed("type".to_owned()),
    ];
    if allow_visibility {
        expected.push(Tag::Pub.expected());
    } else {
        expected.retain(|item| item != &Tag::Impl.expected());
    }
    if let Some(end) = enclosing_end {
        expected.push(end.expected());
    }
    expected
}

fn type_expectations() -> Vec<ExpectedToken> {
    vec![
        Tag::Ident.expected(),
        Tag::Super.expected(),
        Tag::LParen.expected(),
        Tag::Fn.expected(),
    ]
}

/// The tokens that start an expression: the `&` of a borrow, a unary
/// operator, or the start of a primary expression.
fn expression_expectations() -> Vec<ExpectedToken> {
    Tag::all()
        .filter(|&tag| {
            tag == Tag::Amp || unary_operator(tag).is_some() || primary_parser(tag).is_some()
        })
        .map(Tag::expected)
        .collect()
}

fn pattern_expectations() -> Vec<ExpectedToken> {
    Tag::all()
        .filter(|&tag| pattern_parser(tag).is_some())
        .map(Tag::expected)
        .collect()
}

type PrimaryParser = fn(&mut Parser, bool) -> Result<Expr, FrontendDiagnostic>;

/// How a primary expression that starts with `tag` is parsed, if one can;
/// the `bool` is whether a path may begin a named construction.
fn primary_parser(tag: Tag) -> Option<PrimaryParser> {
    let parse: PrimaryParser = match tag {
        Tag::Integer => |parser, _| Ok(parser.literal(ExprKind::Integer)),
        Tag::Float => |parser, _| Ok(parser.literal(ExprKind::Float)),
        Tag::String => |parser, _| Ok(parser.literal(ExprKind::String)),
        Tag::RawString => |parser, _| {
            Ok(parser.literal(|value| ExprKind::RawString {
                value,
                delimiter: RawStringDelimiter::Quote,
            }))
        },
        Tag::HashRawString => |parser, _| {
            Ok(parser.literal(|value| ExprKind::RawString {
                value,
                delimiter: RawStringDelimiter::HashQuote,
            }))
        },
        Tag::InterpolationStart => |parser, _| parser.parse_interpolated_string(),
        Tag::True => |parser, _| Ok(parser.literal(|_| ExprKind::Boolean(true))),
        Tag::False => |parser, _| Ok(parser.literal(|_| ExprKind::Boolean(false))),
        Tag::Ident | Tag::Super => Parser::parse_path_expression,
        Tag::LBracket => |parser, _| parser.parse_list_literal(),
        Tag::LParen => |parser, _| parser.parse_parenthesized_or_tuple(),
        Tag::LBrace => |parser, _| parser.parse_block_expression(),
        Tag::If => |parser, _| parser.parse_if_expression(),
        Tag::Match => |parser, _| parser.parse_match_expression(),
        Tag::Handle => |parser, _| parser.parse_handle_expression(),
        Tag::Fn => |parser, _| parser.parse_closure_expression(),
        Tag::Unsafe => |parser, _| parser.parse_unsafe_expression(),
        _ => return None,
    };
    Some(parse)
}

type PatternParser = fn(&mut Parser) -> Result<Pattern, FrontendDiagnostic>;

/// How a pattern that starts with `tag` is parsed, if one can.
fn pattern_parser(tag: Tag) -> Option<PatternParser> {
    let parse: PatternParser = match tag {
        Tag::Integer => |parser| Ok(parser.literal(PatternKind::Integer)),
        Tag::Float => |parser| Ok(parser.literal(PatternKind::Float)),
        Tag::String => |parser| Ok(parser.literal(PatternKind::String)),
        Tag::True => |parser| Ok(parser.literal(|_| PatternKind::Boolean(true))),
        Tag::False => |parser| Ok(parser.literal(|_| PatternKind::Boolean(false))),
        Tag::Ident => Parser::parse_identifier_pattern,
        Tag::Super => Parser::parse_path_pattern,
        Tag::LParen => Parser::parse_tuple_pattern,
        _ => return None,
    };
    Some(parse)
}

fn unary_operator(tag: Tag) -> Option<UnaryOperator> {
    Some(match tag {
        Tag::Minus => UnaryOperator::Negate,
        Tag::Bang => UnaryOperator::Not,
        _ => return None,
    })
}

fn binary_operator(tag: Tag) -> Option<(BinaryOperator, u8)> {
    Some(match tag {
        Tag::OrOr => (BinaryOperator::LogicOr, 1),
        Tag::AndAnd => (BinaryOperator::LogicAnd, 2),
        Tag::EqualEqual => (BinaryOperator::Equal, 3),
        Tag::BangEqual => (BinaryOperator::NotEqual, 3),
        Tag::Less => (BinaryOperator::Less, 4),
        Tag::Greater => (BinaryOperator::Greater, 4),
        Tag::LessEqual => (BinaryOperator::LessEqual, 4),
        Tag::GreaterEqual => (BinaryOperator::GreaterEqual, 4),
        Tag::DotDot => (BinaryOperator::RangeExclusive, 5),
        Tag::DotDotEqual => (BinaryOperator::RangeInclusive, 5),
        Tag::Plus => (BinaryOperator::Add, 6),
        Tag::Minus => (BinaryOperator::Subtract, 6),
        Tag::Star => (BinaryOperator::Multiply, 7),
        Tag::Slash => (BinaryOperator::Divide, 7),
        Tag::Percent => (BinaryOperator::Remainder, 7),
        _ => return None,
    })
}

fn make_binary(left: Expr, operator_span: Span, operator: BinaryOperator, right: Expr) -> Expr {
    let span = Span::new(left.span.start, right.span.end);
    Spanned::new(
        ExprKind::Binary {
            left: Box::new(left),
            operator: Spanned::new(operator, operator_span),
            right: Box::new(right),
        },
        span,
    )
}
