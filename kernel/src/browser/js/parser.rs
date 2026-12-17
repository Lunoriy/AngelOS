//! Recursive-descent parser for the browser JavaScript subset.

use super::ast::*;
use super::lexer::{tokenize, Tok, Token};
use super::JsError;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_NESTING: usize = 64;

pub fn parse(input: &str) -> Result<Vec<Stmt>, JsError> {
    let tokens = tokenize(input)?;
    let mut parser = Parser { tokens, pos: 0, depth: 0 };
    let mut statements = Vec::new();
    while !parser.at_eof() {
        statements.push(parser.parse_statement()?);
    }
    Ok(statements)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek_kind(&self) -> &Tok {
        &self.peek().kind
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

    fn advance(&mut self) {
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn peek_ident(&self) -> Option<&str> {
        match self.peek_kind() {
            Tok::Ident(name) => Some(name.as_str()),
            _ => None,
        }
    }

    fn eat_ident(&mut self, wanted: &str) -> bool {
        let matched = matches!(self.peek_kind(), Tok::Ident(name) if name == wanted);
        if matched {
            self.advance();
        }
        matched
    }

    fn eat_punct(&mut self, wanted: char) -> bool {
        let matched = matches!(self.peek_kind(), Tok::Punct(ch) if *ch == wanted);
        if matched {
            self.advance();
        }
        matched
    }

    fn expect_punct(&mut self, wanted: char) -> Result<(), JsError> {
        if self.eat_punct(wanted) {
            Ok(())
        } else {
            self.error(&format!("expected '{}'", wanted))
        }
    }

    fn eat_op(&mut self, wanted: &str) -> bool {
        let matched = matches!(self.peek_kind(), Tok::Op(value) if value == wanted);
        if matched {
            self.advance();
        }
        matched
    }

    fn parse_ident(&mut self) -> Result<String, JsError> {
        if let Tok::Ident(name) = self.peek_kind().clone() {
            self.advance();
            Ok(name)
        } else {
            self.error("expected an identifier")
        }
    }

    fn enter(&mut self) -> Result<(), JsError> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return self.error("script is nested too deeply");
        }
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
        if self.eat_punct('{') {
            let mut body = Vec::new();
            while !self.eat_punct('}') {
                if self.at_eof() {
                    return self.error("unterminated block");
                }
                body.push(self.parse_statement()?);
            }
            return Ok(Stmt::Block(body));
        }
        if self.eat_ident("var") {
            return self.parse_var_decl(VarKind::Var, true);
        }
        if self.eat_ident("let") {
            return self.parse_var_decl(VarKind::Let, true);
        }
        if self.eat_ident("const") {
            return self.parse_var_decl(VarKind::Const, true);
        }
        if self.eat_ident("function") {
            return self.parse_function_decl();
        }
        if self.eat_ident("class") {
            let name = self.parse_ident()?;
            let methods = self.parse_class_methods()?;
            return Ok(Stmt::ClassDecl { name, methods });
        }
        if self.eat_ident("switch") {
            return self.parse_switch();
        }
        if self.eat_ident("try") {
            let try_block = self.parse_block_statements()?;
            if !self.eat_ident("catch") {
                return self.error("expected catch after try block");
            }
            let catch_name = if self.eat_punct('(') {
                let name = self.parse_ident()?;
                self.expect_punct(')')?;
                Some(name)
            } else {
                None
            };
            let catch_block = self.parse_block_statements()?;
            return Ok(Stmt::TryCatch {
                try_block,
                catch_name,
                catch_block,
            });
        }
        if self.eat_ident("throw") {
            let expr = self.parse_expression()?;
            self.eat_punct(';');
            return Ok(Stmt::Throw(expr));
        }
        if self.eat_ident("if") {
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
        if self.eat_ident("while") {
            self.expect_punct('(')?;
            let cond = self.parse_expression()?;
            self.expect_punct(')')?;
            let body = Box::new(self.parse_statement()?);
            return Ok(Stmt::While { cond, body });
        }
        if self.eat_ident("for") {
            return self.parse_for();
        }
        if self.eat_ident("return") {
            let value = if self.eat_punct(';')
                || self.at_eof()
                || matches!(self.peek_kind(), Tok::Punct('}'))
            {
                None
            } else {
                let expr = self.parse_expression()?;
                self.eat_punct(';');
                Some(expr)
            };
            return Ok(Stmt::Return(value));
        }
        if self.eat_ident("break") {
            self.eat_punct(';');
            return Ok(Stmt::Break);
        }
        if self.eat_ident("continue") {
            self.eat_punct(';');
            return Ok(Stmt::Continue);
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

    fn parse_function_params(&mut self) -> Result<Vec<String>, JsError> {
        self.expect_punct('(')?;
        let mut params = Vec::new();
        if !self.eat_punct(')') {
            loop {
                params.push(self.parse_ident()?);
                if self.eat_punct(')') {
                    break;
                }
                self.expect_punct(',')?;
                if self.eat_punct(')') {
                    break;
                }
            }
        }
        Ok(params)
    }

    fn parse_function_body(&mut self) -> Result<Vec<Stmt>, JsError> {
        self.expect_punct('{')?;
        let mut body = Vec::new();
        while !self.eat_punct('}') {
            if self.at_eof() {
                return self.error("unterminated function body");
            }
            body.push(self.parse_statement()?);
        }
        Ok(body)
    }

    fn parse_function_decl(&mut self) -> Result<Stmt, JsError> {
        let name = self.parse_ident()?;
        let params = self.parse_function_params()?;
        let body = self.parse_function_body()?;
        Ok(Stmt::FunctionDecl { name, params, body })
    }

    fn parse_block_statements(&mut self) -> Result<Vec<Stmt>, JsError> {
        self.expect_punct('{')?;
        let mut body = Vec::new();
        while !self.eat_punct('}') {
            if self.at_eof() {
                return self.error("unterminated block");
            }
            body.push(self.parse_statement()?);
        }
        Ok(body)
    }

    fn parse_class_methods(&mut self) -> Result<Vec<ClassMethod>, JsError> {
        self.expect_punct('{')?;
        let mut methods = Vec::new();
        while !self.eat_punct('}') {
            if self.at_eof() {
                return self.error("unterminated class body");
            }
            if self.eat_punct(';') {
                continue;
            }
            let name = self.parse_ident()?;
            let params = self.parse_function_params()?;
            let body = self.parse_function_body()?;
            methods.push(ClassMethod { name, params, body });
        }
        Ok(methods)
    }

    fn parse_switch(&mut self) -> Result<Stmt, JsError> {
        self.expect_punct('(')?;
        let discriminant = self.parse_expression()?;
        self.expect_punct(')')?;
        self.expect_punct('{')?;
        let mut cases = Vec::new();
        while !self.eat_punct('}') {
            if self.at_eof() {
                return self.error("unterminated switch");
            }
            let test = if self.eat_ident("case") {
                let expr = self.parse_expression()?;
                self.expect_punct(':')?;
                Some(expr)
            } else if self.eat_ident("default") {
                self.expect_punct(':')?;
                None
            } else {
                return self.error("expected case or default");
            };
            let mut body = Vec::new();
            loop {
                if self.at_eof()
                    || matches!(self.peek_kind(), Tok::Punct('}'))
                    || self.peek_ident() == Some("case")
                    || self.peek_ident() == Some("default")
                {
                    break;
                }
                body.push(self.parse_statement()?);
            }
            cases.push(SwitchCase { test, body });
        }
        Ok(Stmt::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_for(&mut self) -> Result<Stmt, JsError> {
        self.expect_punct('(')?;
        let init = if self.eat_punct(';') {
            None
        } else if self.peek_ident() == Some("var")
            || self.peek_ident() == Some("let")
            || self.peek_ident() == Some("const")
        {
            let kind = if self.eat_ident("const") {
                VarKind::Const
            } else if self.eat_ident("let") {
                VarKind::Let
            } else {
                self.eat_ident("var");
                VarKind::Var
            };
            let decl = self.parse_var_decl_after_kind(kind)?;
            self.expect_punct(';')?;
            Some(Box::new(decl))
        } else {
            let expr = self.parse_expression()?;
            self.expect_punct(';')?;
            Some(Box::new(Stmt::Expr(expr)))
        };
        let cond = if self.eat_punct(';') {
            None
        } else {
            let expr = self.parse_expression()?;
            self.expect_punct(';')?;
            Some(expr)
        };
        let update = if self.eat_punct(')') {
            None
        } else {
            let expr = self.parse_expression()?;
            self.expect_punct(')')?;
            Some(expr)
        };
        let body = Box::new(self.parse_statement()?);
        Ok(Stmt::For {
            init,
            cond,
            update,
            body,
        })
    }

    fn parse_var_decl_after_kind(&mut self, kind: VarKind) -> Result<Stmt, JsError> {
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
        Ok(Stmt::VarDecl { kind, decls })
    }

    fn parse_expression(&mut self) -> Result<Expr, JsError> {
        self.enter()?;
        let result = self.parse_assignment();
        self.leave();
        result
    }

    fn parse_assignment(&mut self) -> Result<Expr, JsError> {
        self.enter()?;
        let result = self.parse_assignment_inner();
        self.leave();
        result
    }

    fn parse_assignment_inner(&mut self) -> Result<Expr, JsError> {
        let left = self.parse_conditional()?;
        let op = if self.eat_op("=") {
            Some(AssignOp::Set)
        } else if self.eat_op("+=") {
            Some(AssignOp::Add)
        } else if self.eat_op("-=") {
            Some(AssignOp::Sub)
        } else if self.eat_op("*=") {
            Some(AssignOp::Mul)
        } else if self.eat_op("/=") {
            Some(AssignOp::Div)
        } else if self.eat_op("%=") {
            Some(AssignOp::Mod)
        } else {
            None
        };
        if let Some(op) = op {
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
        while self.eat_op("||") {
            let right = self.parse_logical_and()?;
            left = Expr::Logical {
                op: LogicalOp::Or,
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
            let op = if self.eat_op("<=") {
                BinOp::Le
            } else if self.eat_op(">=") {
                BinOp::Ge
            } else if self.eat_op("<") {
                BinOp::Lt
            } else if self.eat_op(">") {
                BinOp::Gt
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
        let prefix_delta = if self.eat_op("++") {
            Some(1.0)
        } else if self.eat_op("--") {
            Some(-1.0)
        } else {
            None
        };
        if let Some(delta) = prefix_delta {
            let target = self.parse_unary()?;
            if !matches!(target, Expr::Ident(_) | Expr::Member { .. }) {
                return self.error("invalid update target");
            }
            return Ok(Expr::Update {
                target: Box::new(target),
                delta,
                prefix: true,
            });
        }
        self.parse_postfix()
    }

    fn parse_arguments(&mut self) -> Result<Vec<Expr>, JsError> {
        let mut args = Vec::new();
        if !self.eat_punct(')') {
            loop {
                args.push(self.parse_assignment()?);
                if self.eat_punct(')') {
                    break;
                }
                self.expect_punct(',')?;
                if self.eat_punct(')') {
                    break;
                }
            }
        }
        Ok(args)
    }

    fn parse_postfix(&mut self) -> Result<Expr, JsError> {
        let mut expr = if self.eat_ident("new") {
            let mut callee = self.parse_primary()?;
            loop {
                if self.eat_punct('.') {
                    let name = self.parse_ident()?;
                    callee = Expr::Member {
                        object: Box::new(callee),
                        property: Box::new(Expr::String(name)),
                    };
                } else if self.eat_punct('[') {
                    let property = self.parse_expression()?;
                    self.expect_punct(']')?;
                    callee = Expr::Member {
                        object: Box::new(callee),
                        property: Box::new(property),
                    };
                } else {
                    break;
                }
            }
            let args = if self.eat_punct('(') {
                self.parse_arguments()?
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
        loop {
            if self.eat_punct('.') {
                let name = self.parse_ident()?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: Box::new(Expr::String(name)),
                };
            } else if self.eat_punct('[') {
                let property = self.parse_expression()?;
                self.expect_punct(']')?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    property: Box::new(property),
                };
            } else if self.eat_punct('(') {
                let args = self.parse_arguments()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                };
            } else if self.eat_op("++") {
                if !matches!(expr, Expr::Ident(_) | Expr::Member { .. }) {
                    return self.error("invalid update target");
                }
                expr = Expr::Update {
                    target: Box::new(expr),
                    delta: 1.0,
                    prefix: false,
                };
            } else if self.eat_op("--") {
                if !matches!(expr, Expr::Ident(_) | Expr::Member { .. }) {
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

    fn parse_primary(&mut self) -> Result<Expr, JsError> {
        if let Tok::Number(value) = self.peek_kind().clone() {
            self.advance();
            return Ok(Expr::Number(value));
        }
        if let Tok::String(value) = self.peek_kind().clone() {
            self.advance();
            return Ok(Expr::String(value));
        }
        if self.eat_punct('(') {
            let expr = self.parse_expression()?;
            self.expect_punct(')')?;
            return Ok(expr);
        }
        if self.eat_punct('[') {
            let mut items = Vec::new();
            if !self.eat_punct(']') {
                loop {
                    if self.eat_punct(']') {
                        break;
                    }
                    items.push(self.parse_assignment()?);
                    if self.eat_punct(']') {
                        break;
                    }
                    self.expect_punct(',')?;
                }
            }
            return Ok(Expr::Array(items));
        }
        if self.eat_punct('{') {
            let mut entries = Vec::new();
            if !self.eat_punct('}') {
                loop {
                    if self.eat_punct('}') {
                        break;
                    }
                    let key = match self.peek_kind().clone() {
                        Tok::Ident(name) => {
                            self.advance();
                            name
                        }
                        Tok::String(name) => {
                            self.advance();
                            name
                        }
                        Tok::Number(value) => {
                            self.advance();
                            super::value::number_to_string(value)
                        }
                        _ => return self.error("expected an object key"),
                    };
                    let value = if matches!(self.peek_kind(), Tok::Punct('(')) {
                        let params = self.parse_function_params()?;
                        let body = self.parse_function_body()?;
                        Expr::Function {
                            name: Some(key.clone()),
                            params,
                            body,
                        }
                    } else {
                        self.expect_punct(':')?;
                        self.parse_assignment()?
                    };
                    entries.push((key, value));
                    if self.eat_punct('}') {
                        break;
                    }
                    self.expect_punct(',')?;
                }
            }
            return Ok(Expr::Object(entries));
        }
        if self.eat_ident("true") {
            return Ok(Expr::Bool(true));
        }
        if self.eat_ident("false") {
            return Ok(Expr::Bool(false));
        }
        if self.eat_ident("null") {
            return Ok(Expr::Null);
        }
        if self.eat_ident("undefined") {
            return Ok(Expr::Undefined);
        }
        if self.eat_ident("function") {
            let name = if matches!(self.peek_kind(), Tok::Ident(_)) {
                Some(self.parse_ident()?)
            } else {
                None
            };
            let params = self.parse_function_params()?;
            let body = self.parse_function_body()?;
            return Ok(Expr::Function { name, params, body });
        }
        if self.eat_ident("class") {
            let name = if matches!(self.peek_kind(), Tok::Ident(_)) {
                Some(self.parse_ident()?)
            } else {
                None
            };
            let methods = self.parse_class_methods()?;
            return Ok(Expr::Class { name, methods });
        }
        if let Tok::Ident(name) = self.peek_kind().clone() {
            self.advance();
            return Ok(Expr::Ident(name));
        }
        self.error("expected an expression")
    }
}
