//! Recursive-descent parser for the browser JavaScript subset.

use super::ast::*;
use super::lexer::{self, Tok, Token};
use super::JsError;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const MAX_NESTING: usize = 64;

pub fn parse(input: &str) -> Result<Vec<Stmt>, JsError> {
    let tokens = lexer::tokenize(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    let mut statements = Vec::new();
    while !parser.at_eof() {
        statements.push(parser.parse_statement()?);
        if statements.len() > 4096 {
            return Err(JsError::new("script too complex: too many statements"));
        }
    }
    Ok(statements)
}

pub fn parse_expression_str(input: &str) -> Result<Expr, JsError> {
    let tokens = lexer::tokenize(input)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    let expr = parser.parse_expression()?;
    if !parser.at_eof() {
        return parser.error("unexpected token in expression");
    }
    Ok(expr)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_kind(&self) -> &Tok {
        &self.peek().kind
    }

    fn peek_nth(&self, offset: usize) -> &Tok {
        let index = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[index].kind
    }

    fn line(&self) -> usize {
        self.peek().line
    }

    fn error<T>(&self, message: &str) -> Result<T, JsError> {
        Err(JsError::new(format!(
            "syntax error at line {}: {}",
            self.line(),
            message
        )))
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek_kind(), Tok::Eof)
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if !matches!(token.kind, Tok::Eof) {
            self.pos += 1;
        }
        token
    }

    fn peek_ident_is(&self, wanted: &str) -> bool {
        matches!(self.peek_kind(), Tok::Ident(name) if name == wanted)
    }

    fn peek_nth_ident_is(&self, offset: usize, wanted: &str) -> bool {
        matches!(self.peek_nth(offset), Tok::Ident(name) if name == wanted)
    }

    fn eat_ident(&mut self, wanted: &str) -> bool {
        if self.peek_ident_is(wanted) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn peek_punct(&self, wanted: char) -> bool {
        matches!(self.peek_kind(), Tok::Punct(ch) if *ch == wanted)
    }

    fn eat_punct(&mut self, wanted: char) -> bool {
        if self.peek_punct(wanted) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, wanted: char) -> Result<(), JsError> {
        if self.eat_punct(wanted) {
            Ok(())
        } else {
            self.error(&format!("expected '{}'", wanted))
        }
    }

    fn peek_op(&self, wanted: &str) -> bool {
        matches!(self.peek_kind(), Tok::Op(op) if op == wanted)
    }

    fn eat_op(&mut self, wanted: &str) -> bool {
        if self.peek_op(wanted) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_op(&mut self, wanted: &str) -> Result<(), JsError> {
        if self.eat_op(wanted) {
            Ok(())
        } else {
            self.error(&format!("expected '{}'", wanted))
        }
    }

    fn parse_ident(&mut self) -> Result<String, JsError> {
        match self.peek_kind().clone() {
            Tok::Ident(name) => {
                self.advance();
                Ok(name)
            }
            _ => self.error("expected identifier"),
        }
    }

    fn enter(&mut self) -> Result<(), JsError> {
        if self.depth >= MAX_NESTING {
            return Err(JsError::new("syntax nesting limit reached"));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_statement(&mut self) -> Result<Stmt, JsError> {
        self.enter()?;
        let result = self.parse_statement_inner();
        self.leave();
        result
    }

    fn parse_statement_inner(&mut self) -> Result<Stmt, JsError> {
        if self.eat_punct(';') {
            return Ok(Stmt::Empty);
        }
        if self.peek_punct('{') {
            let body = self.parse_block_statements()?;
            return Ok(Stmt::Block(body));
        }
        if self.peek_ident_is("class") {
            self.advance();
            let name = self.parse_ident()?;
            let (super_class, methods, fields) = self.parse_class_tail()?;
            return Ok(Stmt::ClassDecl {
                name,
                super_class,
                methods,
                fields,
            });
        }
        if self.peek_ident_is("var") {
            self.advance();
            return self.parse_var_decl(VarKind::Var, true);
        }
        if self.peek_ident_is("const") {
            self.advance();
            return self.parse_var_decl(VarKind::Const, true);
        }
        if self.peek_ident_is("let") {
            let declaration = match self.peek_nth(1) {
                Tok::Ident(_) => true,
                Tok::Punct('[') | Tok::Punct('{') => true,
                _ => false,
            };
            if declaration {
                self.advance();
                return self.parse_var_decl(VarKind::Let, true);
            }
        }
        if self.peek_ident_is("async") && self.peek_nth_ident_is(1, "function") {
            self.advance();
            self.advance();
            let (name, params, body) = self.parse_function_decl_parts()?;
            return Ok(Stmt::FunctionDecl {
                name,
                params,
                body,
                is_async: true,
            });
        }
        if self.peek_ident_is("function") {
            self.advance();
            let (name, params, body) = self.parse_function_decl_parts()?;
            return Ok(Stmt::FunctionDecl {
                name,
                params,
                body,
                is_async: false,
            });
        }
        if self.peek_ident_is("if") {
            self.advance();
            self.expect_punct('(')?;
            let cond = self.parse_expression()?;
            self.expect_punct(')')?;
            let then_branch = Box::new(self.parse_statement()?);
            let else_branch = if self.eat_ident("else") {
                Some(Box::new(self.parse_statement()?))
            } else {
                None
            };
            return Ok(Stmt::If {
                cond,
                then_branch,
                else_branch,
            });
        }
        if self.peek_ident_is("while") {
            self.advance();
            self.expect_punct('(')?;
            let cond = self.parse_expression()?;
            self.expect_punct(')')?;
            let body = Box::new(self.parse_statement()?);
            return Ok(Stmt::While { cond, body });
        }
        if self.peek_ident_is("for") {
            self.advance();
            return self.parse_for();
        }
        if self.peek_ident_is("return") {
            self.advance();
            let value = if self.peek_punct(';')
                || self.peek_punct('}')
                || self.at_eof()
                || self.peek().line != self.tokens[self.pos.saturating_sub(1)].line
            {
                None
            } else {
                Some(self.parse_expression()?)
            };
            self.eat_punct(';');
            return Ok(Stmt::Return(value));
        }
        if self.peek_ident_is("throw") {
            self.advance();
            let value = self.parse_expression()?;
            self.eat_punct(';');
            return Ok(Stmt::Throw(value));
        }
        if self.peek_ident_is("break") {
            self.advance();
            self.eat_punct(';');
            return Ok(Stmt::Break);
        }
        if self.peek_ident_is("continue") {
            self.advance();
            self.eat_punct(';');
            return Ok(Stmt::Continue);
        }
        if self.peek_ident_is("try") {
            self.advance();
            return self.parse_try();
        }
        if self.peek_ident_is("switch") {
            self.advance();
            return self.parse_switch();
        }
        let expr = self.parse_expression()?;
        self.eat_punct(';');
        Ok(Stmt::Expr(expr))
    }

    fn parse_var_decl(&mut self, kind: VarKind, with_semicolon: bool) -> Result<Stmt, JsError> {
        let mut decls = Vec::new();
        loop {
            let name = self.parse_ident()?;
            let init = if self.eat_op("=") {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            decls.push((name, init));
            if !self.eat_punct(',') {
                break;
            }
        }
        if with_semicolon {
            self.eat_punct(';');
        }
        Ok(Stmt::VarDecl { kind, decls })
    }

    fn parse_block_statements(&mut self) -> Result<Vec<Stmt>, JsError> {
        self.expect_punct('{')?;
        let mut body = Vec::new();
        while !self.peek_punct('}') {
            if self.at_eof() {
                return self.error("unterminated block");
            }
            body.push(self.parse_statement()?);
        }
        self.expect_punct('}')?;
        Ok(body)
    }

    fn parse_params(&mut self) -> Result<Vec<Param>, JsError> {
        self.expect_punct('(')?;
        self.parse_param_list_after_open()
    }

    fn parse_param_list_after_open(&mut self) -> Result<Vec<Param>, JsError> {
        let mut params = Vec::new();
        if self.eat_punct(')') {
            return Ok(params);
        }
        loop {
            let rest = self.eat_op("...");
            let name = self.parse_ident()?;
            let default = if !rest && self.eat_op("=") {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            params.push(Param { name, default, rest });
            if self.eat_punct(',') {
                if self.peek_punct(')') {
                    break;
                }
                continue;
            }
            break;
        }
        self.expect_punct(')')?;
        Ok(params)
    }

    fn parse_function_decl_parts(&mut self) -> Result<(String, Vec<Param>, Vec<Stmt>), JsError> {
        self.eat_op("*");
        let name = self.parse_ident()?;
        let params = self.parse_params()?;
        let body = self.parse_block_statements()?;
        Ok((name, params, body))
    }

    fn parse_function_expr_parts(
        &mut self,
        is_async: bool,
    ) -> Result<Expr, JsError> {
        self.eat_op("*");
        let name = if matches!(self.peek_kind(), Tok::Ident(_)) {
            Some(self.parse_ident()?)
        } else {
            None
        };
        let params = self.parse_params()?;
        let body = self.parse_block_statements()?;
        Ok(Expr::Function {
            name,
            params,
            body,
            is_async,
            is_arrow: false,
        })
    }

    fn parse_class_tail(
        &mut self,
    ) -> Result<(Option<Box<Expr>>, Vec<ClassMethod>, Vec<ClassField>), JsError> {
        let super_class = if self.eat_ident("extends") {
            let expr = self.parse_postfix()?;
            Some(Box::new(expr))
        } else {
            None
        };
        let (methods, fields) = self.parse_class_body()?;
        Ok((super_class, methods, fields))
    }

    fn parse_class_body(&mut self) -> Result<(Vec<ClassMethod>, Vec<ClassField>), JsError> {
        self.expect_punct('{')?;
        let mut methods = Vec::new();
        let mut fields = Vec::new();
        while !self.peek_punct('}') {
            if self.at_eof() {
                return self.error("unterminated class body");
            }
            if self.eat_punct(';') {
                continue;
            }
            let mut is_static = false;
            if self.peek_ident_is("static")
                && !matches!(self.peek_nth(1), Tok::Punct('('))
                && !self.peek_op_ahead(1, "=")
            {
                self.advance();
                is_static = true;
            }
            let mut is_async = false;
            if self.peek_ident_is("async")
                && !matches!(self.peek_nth(1), Tok::Punct('('))
                && !self.peek_op_ahead(1, "=")
            {
                self.advance();
                is_async = true;
            }
            let mut accessor: Option<&str> = None;
            if (self.peek_ident_is("get") || self.peek_ident_is("set"))
                && !matches!(self.peek_nth(1), Tok::Punct('(') | Tok::Punct('=') | Tok::Punct(';'))
            {
                accessor = Some(if self.peek_ident_is("get") { "get" } else { "set" });
                self.advance();
            }
            let raw_name = match self.peek_kind().clone() {
                Tok::Ident(name) => {
                    self.advance();
                    name
                }
                Tok::String(text) => {
                    self.advance();
                    text
                }
                Tok::Number(number) => {
                    self.advance();
                    super::value::number_to_string(number)
                }
                _ => return self.error("expected class member name"),
            };
            let name = match accessor {
                Some("get") => super::value::accessor_get_key(&raw_name),
                Some(_) => super::value::accessor_set_key(&raw_name),
                None => raw_name,
            };
            if self.peek_punct('(') {
                let params = self.parse_params()?;
                let body = self.parse_block_statements()?;
                methods.push(ClassMethod {
                    name,
                    params,
                    body,
                    is_static,
                    is_async,
                });
            } else {
                let value = if self.eat_op("=") {
                    Some(self.parse_assignment()?)
                } else {
                    None
                };
                self.eat_punct(';');
                fields.push(ClassField {
                    name,
                    value,
                    is_static,
                });
            }
        }
        self.expect_punct('}')?;
        Ok((methods, fields))
    }

    fn parse_try(&mut self) -> Result<Stmt, JsError> {
        let try_block = self.parse_block_statements()?;
        let mut catch_name = None;
        let mut catch_block = Vec::new();
        let mut had_catch = false;
        if self.eat_ident("catch") {
            had_catch = true;
            if self.eat_punct('(') {
                catch_name = Some(self.parse_ident()?);
                self.expect_punct(')')?;
            }
            catch_block = self.parse_block_statements()?;
            if catch_block.is_empty() {
                catch_block.push(Stmt::Empty);
            }
        }
        let finally_block = if self.eat_ident("finally") {
            Some(self.parse_block_statements()?)
        } else {
            None
        };
        if !had_catch && finally_block.is_none() {
            return self.error("try requires catch or finally");
        }
        Ok(Stmt::TryCatch {
            try_block,
            catch_name,
            catch_block,
            finally_block,
        })
    }

    fn parse_switch(&mut self) -> Result<Stmt, JsError> {
        self.expect_punct('(')?;
        let discriminant = self.parse_expression()?;
        self.expect_punct(')')?;
        self.expect_punct('{')?;
        let mut cases = Vec::new();
        while !self.peek_punct('}') {
            if self.at_eof() {
                return self.error("unterminated switch");
            }
            let test = if self.eat_ident("case") {
                Some(self.parse_expression()?)
            } else if self.eat_ident("default") {
                None
            } else {
                return self.error("expected case or default");
            };
            self.expect_punct(':')?;
            let mut body = Vec::new();
            while !self.peek_punct('}')
                && !self.peek_ident_is("case")
                && !self.peek_ident_is("default")
            {
                if self.at_eof() {
                    return self.error("unterminated switch case");
                }
                body.push(self.parse_statement()?);
            }
            cases.push(SwitchCase { test, body });
        }
        self.expect_punct('}')?;
        Ok(Stmt::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_for(&mut self) -> Result<Stmt, JsError> {
        self.expect_punct('(')?;
        if let Tok::Ident(kind_name) = self.peek_kind().clone() {
            if matches!(kind_name.as_str(), "let" | "const" | "var")
                && matches!(self.peek_nth(1), Tok::Ident(_))
                && self.peek_nth_ident_is(2, "of")
            {
                let kind = match kind_name.as_str() {
                    "let" => Some(VarKind::Let),
                    "const" => Some(VarKind::Const),
                    _ => Some(VarKind::Var),
                };
                self.advance();
                let name = self.parse_ident()?;
                self.advance();
                let iterable = self.parse_assignment()?;
                self.expect_punct(')')?;
                let body = Box::new(self.parse_statement()?);
                return Ok(Stmt::ForOf {
                    kind,
                    name,
                    iterable,
                    body,
                });
            }
        }
        if matches!(self.peek_kind(), Tok::Ident(_)) && self.peek_nth_ident_is(1, "of") {
            let name = self.parse_ident()?;
            self.advance();
            let iterable = self.parse_assignment()?;
            self.expect_punct(')')?;
            let body = Box::new(self.parse_statement()?);
            return Ok(Stmt::ForOf {
                kind: None,
                name,
                iterable,
                body,
            });
        }
        let init = if self.eat_punct(';') {
            None
        } else {
            let kind = if self.peek_ident_is("let") {
                Some(VarKind::Let)
            } else if self.peek_ident_is("const") {
                Some(VarKind::Const)
            } else if self.peek_ident_is("var") {
                Some(VarKind::Var)
            } else {
                None
            };
            if let Some(kind) = kind {
                self.advance();
                let decl = self.parse_var_decl(kind, false)?;
                self.expect_punct(';')?;
                Some(Box::new(decl))
            } else {
                let expr = self.parse_expression()?;
                self.expect_punct(';')?;
                Some(Box::new(Stmt::Expr(expr)))
            }
        };
        let cond = if self.peek_punct(';') {
            None
        } else {
            Some(self.parse_expression()?)
        };
        self.expect_punct(';')?;
        let update = if self.peek_punct(')') {
            None
        } else {
            Some(self.parse_expression()?)
        };
        self.expect_punct(')')?;
        let body = Box::new(self.parse_statement()?);
        Ok(Stmt::For {
            init,
            cond,
            update,
            body,
        })
    }

    fn parse_expression(&mut self) -> Result<Expr, JsError> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<Expr, JsError> {
        let left = self.parse_conditional()?;
        let assign_op = match self.peek_kind() {
            Tok::Op(op) => match op.as_str() {
                "=" => Some(AssignOp::Set),
                "+=" => Some(AssignOp::Add),
                "-=" => Some(AssignOp::Sub),
                "*=" => Some(AssignOp::Mul),
                "/=" => Some(AssignOp::Div),
                "%=" => Some(AssignOp::Mod),
                _ => None,
            },
            _ => None,
        };
        if let Some(op) = assign_op {
            self.advance();
            if let Expr::Member { optional: true, .. } = left {
                return self.error("invalid assignment to optional chain");
            }
            if !matches!(left, Expr::Ident(_) | Expr::Member { .. }) {
                return self.error("invalid assignment target");
            }
            let value = self.parse_assignment()?;
            return Ok(Expr::Assign {
                op,
                target: Box::new(left),
                value: Box::new(value),
            });
        }
        Ok(left)
    }

    fn parse_conditional(&mut self) -> Result<Expr, JsError> {
        let cond = self.parse_logical_or()?;
        if self.eat_punct('?') {
            let then_expr = self.parse_assignment()?;
            self.expect_punct(':')?;
            let else_expr = self.parse_assignment()?;
            return Ok(Expr::Conditional {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Ok(cond)
    }

    fn parse_logical_or(&mut self) -> Result<Expr, JsError> {
        let mut left = self.parse_logical_and()?;
        loop {
            let op = if self.eat_op("||") {
                LogicalOp::Or
            } else if self.eat_op("??") {
                LogicalOp::Nullish
            } else {
                break;
            };
            let right = self.parse_logical_and()?;
            left = Expr::Logical {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_logical_and(&mut self) -> Result<Expr, JsError> {
        let mut left = self.parse_equality()?;
        while self.eat_op("&&") {
            let right = self.parse_equality()?;
            left = Expr::Logical {
                op: LogicalOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, JsError> {
        let mut left = self.parse_relational()?;
        loop {
            let op = if self.eat_op("===") {
                BinOp::StrictEq
            } else if self.eat_op("!==") {
                BinOp::StrictNe
            } else if self.eat_op("==") {
                BinOp::Eq
            } else if self.eat_op("!=") {
                BinOp::Ne
            } else {
                break;
            };
            let right = self.parse_relational()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr, JsError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = if self.eat_op("<") {
                BinOp::Lt
            } else if self.eat_op("<=") {
                BinOp::Le
            } else if self.eat_op(">") {
                BinOp::Gt
            } else if self.eat_op(">=") {
                BinOp::Ge
            } else if self.eat_ident("instanceof") {
                BinOp::InstanceOf
            } else {
                break;
            };
            let right = self.parse_additive()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, JsError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = if self.eat_op("+") {
                BinOp::Add
            } else if self.eat_op("-") {
                BinOp::Sub
            } else {
                break;
            };
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, JsError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = if self.eat_op("*") {
                BinOp::Mul
            } else if self.eat_op("/") {
                BinOp::Div
            } else if self.eat_op("%") {
                BinOp::Mod
            } else {
                break;
            };
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, JsError> {
        self.enter()?;
        let result = self.parse_unary_inner();
        self.leave();
        result
    }

    fn parse_unary_inner(&mut self) -> Result<Expr, JsError> {
        if self.eat_op("!") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(expr),
            });
        }
        if self.eat_op("-") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(expr),
            });
        }
        if self.eat_op("+") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Pos,
                expr: Box::new(expr),
            });
        }
        if self.eat_ident("typeof") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Typeof,
                expr: Box::new(expr),
            });
        }
        if self.eat_ident("void") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Void,
                expr: Box::new(expr),
            });
        }
        if self.eat_ident("await") {
            let expr = self.parse_unary()?;
            return Ok(Expr::Await(Box::new(expr)));
        }
        for op in ["++", "--"] {
            if self.eat_op(op) {
                let delta = if op == "++" { 1.0 } else { -1.0 };
                let target = self.parse_unary()?;
                if !matches!(target, Expr::Ident(_) | Expr::Member { optional: false, .. }) {
                    return self.error("invalid update target");
                }
                return Ok(Expr::Update {
                    target: Box::new(target),
                    delta,
                    prefix: true,
                });
            }
        }
        self.parse_postfix()
    }

    fn parse_arguments_after_open(&mut self) -> Result<Vec<Expr>, JsError> {
        self.enter()?;
        let mut args = Vec::new();
        if self.eat_punct(')') {
            self.leave();
            return Ok(args);
        }
        loop {
            if self.eat_op("...") {
                let expr = self.parse_assignment()?;
                args.push(Expr::Spread(Box::new(expr)));
            } else {
                args.push(self.parse_assignment()?);
            }
            if self.eat_punct(',') {
                if self.peek_punct(')') {
                    break;
                }
                continue;
            }
            break;
        }
        self.expect_punct(')')?;
        self.leave();
        Ok(args)
    }

    fn parse_member_chain_no_call(&mut self, mut expr: Expr) -> Result<Expr, JsError> {
        loop {
            if self.eat_punct('.') {
                let name = self.parse_property_name()?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: Box::new(Expr::String(name)),
                    optional: false,
                };
            } else if self.eat_punct('[') {
                let property = self.parse_expression()?;
                self.expect_punct(']')?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: Box::new(property),
                    optional: false,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_postfix(&mut self) -> Result<Expr, JsError> {
        let mut expr = if self.eat_ident("new") {
            let callee = self.parse_primary()?;
            let callee = self.parse_member_chain_no_call(callee)?;
            let args = if self.eat_punct('(') {
                self.parse_arguments_after_open()?
            } else {
                Vec::new()
            };
            Expr::New {
                callee: Box::new(callee),
                args,
            }
        } else {
            self.parse_primary()?
        };
        let mut optional_chain = false;
        loop {
            if self.eat_punct('.') {
                let name = self.parse_property_name()?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: Box::new(Expr::String(name)),
                    optional: optional_chain,
                };
            } else if self.eat_op("?.") {
                optional_chain = true;
                if self.eat_punct('(') {
                    let args = self.parse_arguments_after_open()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        optional: true,
                    };
                } else if self.eat_punct('[') {
                    let property = self.parse_expression()?;
                    self.expect_punct(']')?;
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property: Box::new(property),
                        optional: true,
                    };
                } else {
                    let name = self.parse_property_name()?;
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property: Box::new(Expr::String(name)),
                        optional: true,
                    };
                }
            } else if self.eat_punct('[') {
                let property = self.parse_expression()?;
                self.expect_punct(']')?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: Box::new(property),
                    optional: optional_chain,
                };
            } else if self.eat_punct('(') {
                let args = self.parse_arguments_after_open()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                    optional: optional_chain,
                };
            } else if self.eat_op("++") {
                if !matches!(expr, Expr::Ident(_) | Expr::Member { optional: false, .. }) {
                    return self.error("invalid update target");
                }
                expr = Expr::Update {
                    target: Box::new(expr),
                    delta: 1.0,
                    prefix: false,
                };
            } else if self.eat_op("--") {
                if !matches!(expr, Expr::Ident(_) | Expr::Member { optional: false, .. }) {
                    return self.error("invalid update target");
                }
                expr = Expr::Update {
                    target: Box::new(expr),
                    delta: -1.0,
                    prefix: false,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_property_name(&mut self) -> Result<String, JsError> {
        match self.peek_kind().clone() {
            Tok::Ident(name) => {
                self.advance();
                Ok(name)
            }
            Tok::String(text) => {
                self.advance();
                Ok(text)
            }
            Tok::Number(number) => {
                self.advance();
                Ok(super::value::number_to_string(number))
            }
            _ => self.error("expected property name"),
        }
    }

    fn is_arrow_paren_ahead(&self) -> bool {
        let mut depth = 0usize;
        let mut index = self.pos;
        while index < self.tokens.len() {
            match &self.tokens[index].kind {
                Tok::Punct('(') => depth += 1,
                Tok::Punct(')') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(index + 1).map(|t| &t.kind),
                            Some(Tok::Op(op)) if op == "=>"
                        );
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            index += 1;
        }
        false
    }

    fn parse_arrow_body(&mut self) -> Result<Vec<Stmt>, JsError> {
        if self.peek_punct('{') {
            self.parse_block_statements()
        } else {
            let expr = self.parse_assignment()?;
            Ok(vec![Stmt::Return(Some(expr))])
        }
    }

    fn parse_async_arrow_or_ident(&mut self) -> Result<Expr, JsError> {
        if self.eat_ident("function") {
            return self.parse_function_expr_parts(true);
        }
        if self.peek_punct('(') && self.is_arrow_paren_ahead() {
            self.advance();
            let params = self.parse_param_list_after_open()?;
            self.expect_op("=>")?;
            let body = self.parse_arrow_body()?;
            return Ok(Expr::Function {
                name: None,
                params,
                body,
                is_async: true,
                is_arrow: true,
            });
        }
        if matches!(self.peek_kind(), Tok::Ident(_)) && self.peek_op_ahead(1, "=>") {
            let name = self.parse_ident()?;
            self.advance();
            let body = self.parse_arrow_body()?;
            return Ok(Expr::Function {
                name: None,
                params: vec![Param {
                    name,
                    default: None,
                    rest: false,
                }],
                body,
                is_async: true,
                is_arrow: true,
            });
        }
        Ok(Expr::Ident("async".to_string()))
    }

    fn peek_op_ahead(&self, offset: usize, wanted: &str) -> bool {
        matches!(self.peek_nth(offset), Tok::Op(op) if op == wanted)
    }

    fn parse_primary(&mut self) -> Result<Expr, JsError> {
        let token = self.peek().clone();
        match token.kind {
            Tok::Number(value) => {
                self.advance();
                Ok(Expr::Number(value))
            }
            Tok::String(text) => {
                self.advance();
                Ok(Expr::String(text))
            }
            Tok::Regex(pattern, flags) => {
                self.advance();
                Ok(Expr::Regex { pattern, flags })
            }
            Tok::Template(parts, raw_exprs) => {
                self.advance();
                let mut exprs = Vec::with_capacity(raw_exprs.len());
                for raw in raw_exprs {
                    if raw.trim().is_empty() {
                        return self.error("empty template expression");
                    }
                    let expr = parse_expression_str(&raw).map_err(|error| {
                        JsError::new(format!(
                            "syntax error in template expression: {}",
                            error.message
                        ))
                    })?;
                    exprs.push(expr);
                }
                Ok(Expr::Template { parts, exprs })
            }
            Tok::Punct('(') => {
                if self.is_arrow_paren_ahead() {
                    self.advance();
                    let params = self.parse_param_list_after_open()?;
                    self.expect_op("=>")?;
                    let body = self.parse_arrow_body()?;
                    return Ok(Expr::Function {
                        name: None,
                        params,
                        body,
                        is_async: false,
                        is_arrow: true,
                    });
                }
                self.advance();
                self.enter()?;
                let expr = self.parse_expression()?;
                self.expect_punct(')')?;
                self.leave();
                Ok(expr)
            }
            Tok::Punct('[') => {
                self.advance();
                self.enter()?;
                let mut items = Vec::new();
                while !self.peek_punct(']') {
                    if self.at_eof() {
                        return self.error("unterminated array literal");
                    }
                    if self.eat_punct(',') {
                        items.push(Expr::Undefined);
                        continue;
                    }
                    if self.eat_op("...") {
                        let expr = self.parse_assignment()?;
                        items.push(Expr::Spread(Box::new(expr)));
                    } else {
                        items.push(self.parse_assignment()?);
                    }
                    if !self.eat_punct(',') {
                        break;
                    }
                }
                self.expect_punct(']')?;
                self.leave();
                Ok(Expr::Array(items))
            }
            Tok::Punct('{') => {
                self.advance();
                self.enter()?;
                let mut entries = Vec::new();
                while !self.peek_punct('}') {
                    if self.at_eof() {
                        return self.error("unterminated object literal");
                    }
                    let mut accessor: Option<&str> = None;
                    if (self.peek_ident_is("get") || self.peek_ident_is("set"))
                        && matches!(
                            self.peek_nth(1),
                            Tok::Ident(_) | Tok::String(_) | Tok::Number(_)
                        )
                    {
                        accessor = Some(if self.peek_ident_is("get") { "get" } else { "set" });
                        self.advance();
                    }
                    let raw_key = match self.peek_kind().clone() {
                        Tok::Ident(name) => {
                            self.advance();
                            name
                        }
                        Tok::String(text) => {
                            self.advance();
                            text
                        }
                        Tok::Number(number) => {
                            self.advance();
                            super::value::number_to_string(number)
                        }
                        _ => return self.error("expected object key"),
                    };
                    let key = match accessor {
                        Some("get") => super::value::accessor_get_key(&raw_key),
                        Some(_) => super::value::accessor_set_key(&raw_key),
                        None => raw_key,
                    };
                    let value = if self.eat_punct('(') {
                        let params = self.parse_param_list_after_open()?;
                        let body = self.parse_block_statements()?;
                        Expr::Function {
                            name: Some(key.clone()),
                            params,
                            body,
                            is_async: false,
                            is_arrow: false,
                        }
                    } else if self.eat_punct(':') {
                        self.parse_assignment()?
                    } else {
                        Expr::Ident(key.clone())
                    };
                    entries.push((key, value));
                    if !self.eat_punct(',') {
                        break;
                    }
                }
                self.expect_punct('}')?;
                self.leave();
                Ok(Expr::Object(entries))
            }
            Tok::Ident(name) => {
                self.advance();
                match name.as_str() {
                    "true" => Ok(Expr::Bool(true)),
                    "false" => Ok(Expr::Bool(false)),
                    "null" => Ok(Expr::Null),
                    "undefined" => Ok(Expr::Undefined),
                    "function" => self.parse_function_expr_parts(false),
                    "async" => self.parse_async_arrow_or_ident(),
                    "class" => {
                        let class_name = if matches!(self.peek_kind(), Tok::Ident(n) if n != "extends")
                        {
                            Some(self.parse_ident()?)
                        } else {
                            None
                        };
                        let (super_class, methods, fields) = self.parse_class_tail()?;
                        Ok(Expr::Class {
                            name: class_name,
                            super_class,
                            methods,
                            fields,
                        })
                    }
                    "super" => {
                        if self.peek_punct('(') {
                            self.advance();
                            let args = self.parse_arguments_after_open()?;
                            return Ok(Expr::SuperCall(args));
                        }
                        let (property, optional) = if self.eat_punct('.') {
                            let name = self.parse_property_name()?;
                            (Expr::String(name), false)
                        } else if self.eat_op("?.") {
                            let name = self.parse_property_name()?;
                            (Expr::String(name), true)
                        } else if self.eat_punct('[') {
                            let expr = self.parse_expression()?;
                            self.expect_punct(']')?;
                            (expr, false)
                        } else {
                            return Ok(Expr::Ident("super".to_string()));
                        };
                        Ok(Expr::SuperMember {
                            property: Box::new(property),
                            optional,
                        })
                    }
                    _ => {
                        if self.eat_op("=>") {
                            let body = self.parse_arrow_body()?;
                            Ok(Expr::Function {
                                name: None,
                                params: vec![Param {
                                    name,
                                    default: None,
                                    rest: false,
                                }],
                                body,
                                is_async: false,
                                is_arrow: true,
                            })
                        } else {
                            Ok(Expr::Ident(name))
                        }
                    }
                }
            }
            _ => self.error("unexpected token in expression"),
        }
    }
}
