//! The source formatter behind `miru fmt`: re-prints a parsed program in a
//! single canonical style.
//!
//! The formatter walks the AST rather than the original text, so it decides
//! every space, indent, and line break itself. Two-space indentation, one
//! statement per line, and inline array, map, and anonymous-function literals
//! give a predictable, idempotent result: formatting already-formatted source
//! leaves it unchanged.
//!
//! Comments are not part of the AST, so they are carried alongside it as
//! [`Trivia`] (gathered by [`crate::lexer::Lexer::tokenize_with_trivia`]) and
//! reattached here. An own-line comment becomes a leading comment on the
//! statement that follows it; a comment sharing a line with code becomes a
//! trailing comment on that statement. A single blank line between sections is
//! preserved.

use std::collections::HashSet;

use crate::ast::{BinaryOp, Expr, ExprKind, LogicalOp, Params, Pattern, Stmt, StmtKind, UnaryOp};

/// A single line comment, remembered so the formatter can put it back.
#[derive(Debug, Clone)]
pub struct Comment {
    /// The 1-based line the comment sits on.
    pub line: usize,
    /// True when the comment is alone on its line (a leading comment), false
    /// when it trails code on the same line.
    pub own_line: bool,
    /// How many braces are open at the `else` that comes next, when that is the
    /// next thing in the source. An `else` has no place of its own in the AST,
    /// so without this a comment above one looks like a comment on the first
    /// statement inside it.
    pub before_else: Option<usize>,
    /// The comment's text, without the leading `//`.
    pub text: String,
}

/// Everything the parser drops but the formatter needs: the comments, and the
/// set of lines that had a blank line immediately above them.
#[derive(Debug, Clone, Default)]
pub struct Trivia {
    pub comments: Vec<Comment>,
    pub blank_before: HashSet<usize>,
}

/// Format a parsed program back into canonical source text. The result always
/// ends with a single newline, unless the program is empty.
pub fn format_program(program: &[Stmt], trivia: &Trivia) -> String {
    let mut printer = Printer {
        out: String::new(),
        comments: &trivia.comments,
        idx: 0,
        blank_before: &trivia.blank_before,
        blanked: HashSet::new(),
        last_blank: false,
        next_line: usize::MAX,
    };
    printer.print_stmts(program, 0);
    printer.flush_remaining(0);
    printer.out
}

/// Carries the growing output and the position within the comment list.
struct Printer<'a> {
    out: String,
    comments: &'a [Comment],
    idx: usize,
    blank_before: &'a HashSet<usize>,
    /// Lines whose leading blank has already been emitted, so a line shared by
    /// several statements (such as `fn f() { return 1 }`) blanks only once.
    blanked: HashSet<usize>,
    last_blank: bool,
    /// The line of the statement or the arm that comes after the one being
    /// printed, at any depth. A comment below it belongs to something later.
    next_line: usize,
}

impl Printer<'_> {
    /// Print a run of statements, each preceded by any leading comments.
    fn print_stmts(&mut self, stmts: &[Stmt], indent: usize) {
        let after = self.next_line;
        for (index, stmt) in stmts.iter().enumerate() {
            self.next_line = stmts.get(index + 1).map_or(after, |next| next.line);
            self.emit_leading(stmt.line, indent);
            self.print_stmt(stmt, indent);
        }
        self.next_line = after;
    }

    /// Print a block that `next` follows before the statement is over: the
    /// block of an `else`, or the next arm of a `match`.
    fn print_block(&mut self, stmts: &[Stmt], next: Option<usize>, indent: usize) {
        let after = self.next_line;
        self.next_line = next.unwrap_or(after);
        self.print_stmts(stmts, indent);
        self.next_line = after;
    }

    fn print_stmt(&mut self, stmt: &Stmt, indent: usize) {
        self.maybe_blank(stmt.line);
        match &stmt.kind {
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let header = format!("if {} {{", fmt_expr(condition));
                let header = self.attach_trailing(stmt.line, header);
                self.push_line(indent, header);
                self.print_block(then_branch, first_line(else_branch), indent + 1);
                self.print_else(else_branch, indent);
            }
            StmtKind::While { condition, body } => {
                let header = format!("while {} {{", fmt_expr(condition));
                let header = self.attach_trailing(stmt.line, header);
                self.push_line(indent, header);
                self.print_stmts(body, indent + 1);
                self.push_line(indent, "}".to_string());
            }
            StmtKind::For {
                name,
                value,
                iterable,
                body,
            } => {
                let header = format!(
                    "for {} in {} {{",
                    fmt_bound(name, value),
                    fmt_expr(iterable)
                );
                let header = self.attach_trailing(stmt.line, header);
                self.push_line(indent, header);
                self.print_stmts(body, indent + 1);
                self.push_line(indent, "}".to_string());
            }
            StmtKind::Match { subject, arms, .. } => {
                let header = format!("match {} {{", fmt_expr(subject));
                let header = self.attach_trailing(stmt.line, header);
                self.push_line(indent, header);
                for (index, arm) in arms.iter().enumerate() {
                    match arm.cases.first() {
                        Some(case) => self.emit_leading(case.line, indent + 1),
                        None => self.emit_before_else(&arm.body, indent + 1),
                    }
                    let head = format!("{} {{", fmt_arm_head(&arm.cases, &arm.guard));
                    self.push_line(indent + 1, head);
                    let next = arms
                        .get(index + 1)
                        .and_then(|next| match next.cases.first() {
                            Some(case) => Some(case.line),
                            None => next.body.first().map(|stmt| stmt.line),
                        });
                    self.print_block(&arm.body, next, indent + 2);
                    self.push_line(indent + 1, "}".to_string());
                }
                self.push_line(indent, "}".to_string());
            }
            StmtKind::Function { name, params, body } => {
                let header = format!("fn {name}({}) {{", fmt_params(params));
                let header = self.attach_trailing(stmt.line, header);
                self.push_line(indent, header);
                self.print_stmts(body, indent + 1);
                self.push_line(indent, "}".to_string());
            }
            // Every other statement fits on a single line.
            _ => {
                let text = stmt_inline(stmt);
                let text = self.attach_trailing(stmt.line, text);
                self.push_line(indent, text);
            }
        }
    }

    /// Print the `else` arm of an `if`, folding `else { if ... }` into the
    /// canonical `else if ...` chain.
    ///
    /// The `else` shares the line of the brace before it, unless there is a
    /// comment to put between the two.
    fn print_else(&mut self, else_branch: &Option<Vec<Stmt>>, indent: usize) {
        // A loop, because each arm of a chain holds the next one: a call for
        // each arm would overflow the stack on a long chain.
        let mut rest = else_branch;
        while let Some(branch) = rest {
            let opening = if self.comments_before_else(branch, indent) > 0 {
                self.push_line(indent, "}".to_string());
                self.emit_before_else(branch, indent);
                "else"
            } else {
                "} else"
            };
            match branch.as_slice() {
                [Stmt {
                    kind:
                        StmtKind::If {
                            condition,
                            then_branch,
                            else_branch,
                        },
                    line,
                }] => {
                    let header = format!("{opening} if {} {{", fmt_expr(condition));
                    let header = self.attach_trailing(*line, header);
                    self.push_line(indent, header);
                    self.print_block(then_branch, first_line(else_branch), indent + 1);
                    rest = else_branch;
                }
                _ => {
                    self.push_line(indent, format!("{opening} {{"));
                    self.print_stmts(branch, indent + 1);
                    rest = &None;
                }
            }
        }
        self.push_line(indent, "}".to_string());
    }

    /// Emit the leading (own-line) comments that come before `before_line`.
    fn emit_leading(&mut self, before_line: usize, indent: usize) {
        while self.idx < self.comments.len() {
            let comment = &self.comments[self.idx];
            if !comment.own_line || comment.line >= before_line {
                break;
            }
            self.emit_next(indent);
        }
    }

    /// Emit the comments that stand before the `else` whose block is `branch`.
    fn emit_before_else(&mut self, branch: &[Stmt], indent: usize) {
        for _ in 0..self.comments_before_else(branch, indent) {
            self.emit_next(indent);
        }
    }

    /// How many of the waiting comments belong above the `else` whose block is
    /// `branch`.
    ///
    /// Up to the last one marked as standing before an `else`, among those that
    /// come before the first statement of the block. A block that is empty sets
    /// no such end, so there only an unbroken run of marked ones counts. It ends
    /// at the next statement, and at a comment whose `else` is further out: each
    /// level of indent is one open brace in the source, or more where
    /// `else { if` became `else if`.
    fn comments_before_else(&self, branch: &[Stmt], indent: usize) -> usize {
        let first = branch.first().map(|stmt| stmt.line);
        let end = first.unwrap_or(self.next_line);
        let waiting = self.comments[self.idx..].iter().take_while(|comment| {
            let here = comment.before_else.is_some_and(|depth| depth >= indent);
            comment.own_line && comment.line < end && (first.is_some() || here)
        });
        waiting
            .enumerate()
            .filter(|(_, comment)| comment.before_else.is_some())
            .last()
            .map_or(0, |(index, _)| index + 1)
    }

    /// Emit the next waiting comment on a line of its own.
    fn emit_next(&mut self, indent: usize) {
        let comment = &self.comments[self.idx];
        self.idx += 1;
        self.maybe_blank(comment.line);
        self.push_line(indent, render_comment(&comment.text));
    }

    /// If a comment trails code on `line`, append it to `text` and consume it.
    fn attach_trailing(&mut self, line: usize, text: String) -> String {
        if let Some(comment) = self.comments.get(self.idx) {
            if !comment.own_line && comment.line == line {
                let rendered = render_comment(&comment.text);
                self.idx += 1;
                return format!("{text}  {rendered}");
            }
        }
        text
    }

    /// Emit any comments left over once every statement has been printed, so no
    /// comment is ever silently dropped.
    fn flush_remaining(&mut self, indent: usize) {
        while self.idx < self.comments.len() {
            self.emit_next(indent);
        }
    }

    /// Emit a single blank line if `line` had one above it in the source and it
    /// has not been blanked already.
    fn maybe_blank(&mut self, line: usize) {
        if self.blank_before.contains(&line) && self.blanked.insert(line) {
            self.push_blank();
        }
    }

    fn push_blank(&mut self) {
        if self.out.is_empty() || self.last_blank {
            return;
        }
        self.out.push('\n');
        self.last_blank = true;
    }

    fn push_line(&mut self, indent: usize, text: String) {
        for _ in 0..indent {
            self.out.push_str("  ");
        }
        self.out.push_str(&text);
        self.out.push('\n');
        self.last_blank = false;
    }
}

/// The line of the first statement in the block of an `else`, if it has one.
fn first_line(else_branch: &Option<Vec<Stmt>>) -> Option<usize> {
    Some(else_branch.as_ref()?.first()?.line)
}

/// Put `//` back in front of a comment's text.
///
/// What a comment says is the author's, and so is the space inside it: code
/// that is commented out keeps its indent, and `///` or a ruled line stays what
/// it was. Only two things are settled here, the space that `//text` is missing
/// and the white space nobody can see at the end.
fn render_comment(text: &str) -> String {
    let content = text.trim_end();
    if content.starts_with(char::is_alphanumeric) {
        format!("// {content}")
    } else {
        format!("//{content}")
    }
}

/// Render a statement as a single line. Block statements are rendered inline,
/// which is what makes anonymous function bodies printable inside expressions.
fn stmt_inline(stmt: &Stmt) -> String {
    match &stmt.kind {
        StmtKind::Import {
            spec,
            alias,
            column: _,
        } => format!("import {} as {alias}", fmt_string(spec)),
        StmtKind::Let { pattern, value } => {
            format!("let {} = {}", fmt_pattern(pattern), fmt_expr(value))
        }
        StmtKind::Assign { target, value } => {
            format!("{} = {}", fmt_statement_start(target), fmt_expr(value))
        }
        StmtKind::CompoundAssign { target, op, value } => {
            // Printed as written rather than expanded to the long form. The
            // formatter reprints a program in canonical style, and `x += 1` is
            // the canonical way to write `x += 1`.
            format!(
                "{} {}= {}",
                fmt_statement_start(target),
                binary_symbol(*op),
                fmt_expr(value)
            )
        }
        StmtKind::Expr(expr) => fmt_statement_start(expr),
        StmtKind::Return(None) => "return".to_string(),
        StmtKind::Return(Some(expr)) => format!("return {}", fmt_expr(expr)),
        StmtKind::Break => "break".to_string(),
        StmtKind::Continue => "continue".to_string(),
        StmtKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            let mut text = format!("if {} {}", fmt_expr(condition), block_inline(then_branch));
            text.push_str(&else_inline(else_branch));
            text
        }
        StmtKind::While { condition, body } => {
            format!("while {} {}", fmt_expr(condition), block_inline(body))
        }
        StmtKind::For {
            name,
            value,
            iterable,
            body,
        } => format!(
            "for {} in {} {}",
            fmt_bound(name, value),
            fmt_expr(iterable),
            block_inline(body)
        ),
        StmtKind::Function { name, params, body } => {
            format!("fn {name}({}) {}", fmt_params(params), block_inline(body))
        }
        StmtKind::Match { subject, arms, .. } => {
            let arms: Vec<String> = arms
                .iter()
                .map(|arm| {
                    format!(
                        "{} {}",
                        fmt_arm_head(&arm.cases, &arm.guard),
                        block_inline(&arm.body)
                    )
                })
                .collect();
            format!("match {} {{ {} }}", fmt_expr(subject), arms.join(" "))
        }
    }
}

/// Render the arms after the first one, with a loop for the reason that
/// `print_else` has one.
fn else_inline(else_branch: &Option<Vec<Stmt>>) -> String {
    let mut text = String::new();
    let mut rest = else_branch;
    while let Some(branch) = rest {
        match branch.as_slice() {
            [Stmt {
                kind:
                    StmtKind::If {
                        condition,
                        then_branch,
                        else_branch,
                    },
                ..
            }] => {
                let body = block_inline(then_branch);
                text.push_str(&format!(" else if {} {body}", fmt_expr(condition)));
                rest = else_branch;
            }
            _ => {
                text.push_str(&format!(" else {}", block_inline(branch)));
                rest = &None;
            }
        }
    }
    text
}

/// Render the head of a match arm: `1`, `1, 2`, `1 if p`, or `else`.
///
/// One function, because the statement form prints it above a block and the
/// value form prints it inline, and they must agree about what an arm looks
/// like.
fn fmt_arm_head(cases: &[Expr], guard: &Option<Expr>) -> String {
    if cases.is_empty() {
        return "else".to_string();
    }
    let listed: Vec<String> = cases.iter().map(fmt_expr).collect();
    match guard {
        Some(guard) => format!("{} if {}", listed.join(", "), fmt_expr(guard)),
        None => listed.join(", "),
    }
}

/// Render a parameter list: `a`, `a, b = 1`, `a, ...rest`.
///
/// The three forms print in the order the parser accepts them, which is the
/// order they were written, so this round trips without deciding anything.
fn fmt_params(params: &Params) -> String {
    let mut parts: Vec<String> = params
        .named
        .iter()
        .map(|param| match &param.default {
            Some(default) => format!("{} = {}", param.name, fmt_expr(default)),
            None => param.name.clone(),
        })
        .collect();
    if let Some(rest) = &params.rest {
        parts.push(format!("...{rest}"));
    }
    parts.join(", ")
}

/// Render a binding target: `x`, or `[x, y]` for one that takes an array
/// apart.
fn fmt_pattern(pattern: &Pattern) -> String {
    match pattern {
        Pattern::Name(name) => name.clone(),
        Pattern::Array(items) => {
            let parts: Vec<String> = items.iter().map(fmt_pattern).collect();
            format!("[{}]", parts.join(", "))
        }
    }
}

/// Render what a `for` loop binds: one pattern, or two separated by a comma.
fn fmt_bound(name: &Pattern, value: &Option<Pattern>) -> String {
    match value {
        Some(value) => format!("{}, {}", fmt_pattern(name), fmt_pattern(value)),
        None => fmt_pattern(name),
    }
}

/// Render a block inline, as `{}` when empty or `{ a; b }` otherwise.
fn block_inline(stmts: &[Stmt]) -> String {
    if stmts.is_empty() {
        "{}".to_string()
    } else {
        let parts: Vec<String> = stmts.iter().map(stmt_inline).collect();
        format!("{{ {} }}", parts.join("; "))
    }
}

/// The binding power of an expression, matching the parser's table. Larger binds
/// tighter. Used to decide when a subexpression needs parentheses.
fn precedence(expr: &Expr) -> u8 {
    match &expr.kind {
        // Atomic: it prints as one literal and never needs parentheses.
        ExprKind::FString(_) => u8::MAX,
        ExprKind::Logical {
            op: LogicalOp::Or, ..
        } => 1,
        ExprKind::Logical {
            op: LogicalOp::And, ..
        } => 2,
        ExprKind::Binary { op, .. } => match op {
            BinaryOp::Equal | BinaryOp::NotEqual => 3,
            BinaryOp::Less | BinaryOp::Greater | BinaryOp::LessEqual | BinaryOp::GreaterEqual => 4,
            BinaryOp::BitOr => 5,
            BinaryOp::BitXor => 6,
            BinaryOp::BitAnd => 7,
            BinaryOp::ShiftLeft | BinaryOp::ShiftRight => 8,
            BinaryOp::Add | BinaryOp::Subtract => 9,
            BinaryOp::Multiply | BinaryOp::Divide | BinaryOp::Modulo => 10,
        },
        // Looser than every operator, `or` included, because `try` takes the
        // whole expression after it. Left at the wildcard's 13 the printer would
        // drop the parentheses in `(try f()) + 1` and reprint it as
        // `try f() + 1`, which parses back as a different tree.
        ExprKind::Try(_) => 0,
        ExprKind::Unary { .. } => 11,
        // Field binds like the other postfix forms. The arm below ends in a
        // wildcard, so a variant missing here silently takes 13 and the printer
        // then drops parentheses it needed. Nothing fails; the output is just
        // wrong.
        ExprKind::Call { .. } | ExprKind::Index { .. } | ExprKind::Field { .. } => 12,
        _ => 13,
    }
}

/// Render a subexpression, wrapping it in parentheses when its binding power is
/// below `min` (so the reprinted form parses back to the same tree).
fn fmt_operand(expr: &Expr, min: u8) -> String {
    if precedence(expr) < min {
        format!("({})", fmt_expr(expr))
    } else {
        fmt_expr(expr)
    }
}

/// Render an expression on a single line.
fn fmt_expr(expr: &Expr) -> String {
    fmt_expr_at(expr, false)
}

/// Render an expression that begins a statement.
///
/// There, `if` and `match` open the statement form, and the parser reads
/// nothing after its last brace. So `(if c { f } else { g })()` needs its
/// parentheses, although an `if` binds as tightly as a literal everywhere else.
/// Without them the call comes back as a statement of its own, which parses.
fn fmt_statement_start(expr: &Expr) -> String {
    fmt_expr_at(expr, true)
}

/// Render an expression, which may begin a statement.
///
/// **The first operand is a loop and not recursion**, as it is in the compiler:
/// a long chain would use one Rust frame for each step. So this goes down to the
/// leftmost operand, and then adds each step on the way back.
///
/// That operand starts the statement whenever the expression around it does.
/// Parentheses added for binding power end this: what is inside them no longer
/// starts anything.
fn fmt_expr_at(expr: &Expr, mut starts_statement: bool) -> String {
    let mut steps = Vec::new();
    let mut first = expr;
    while let Some(operand) = first.first_operand() {
        let wrapped = precedence(operand) < precedence(first);
        starts_statement &= !wrapped;
        steps.push((first, wrapped));
        first = operand;
    }
    let mut out = fmt_first(first, starts_statement);
    for (step, wrapped) in steps.into_iter().rev() {
        if wrapped {
            out = format!("({out})");
        }
        out.push_str(&fmt_step(step));
    }
    out
}

/// Render what an expression adds after its first operand.
fn fmt_step(expr: &Expr) -> String {
    let power = precedence(expr);
    match &expr.kind {
        ExprKind::Field { name, .. } => format!(".{name}"),
        ExprKind::Index { index, .. } => format!("[{}]", fmt_expr(index)),
        ExprKind::Call { arguments, .. } => {
            let args: Vec<String> = arguments.iter().map(fmt_expr).collect();
            format!("({})", args.join(", "))
        }
        ExprKind::Binary { op, right, .. } => {
            format!(" {} {}", binary_symbol(*op), fmt_operand(right, power + 1))
        }
        ExprKind::Logical { op, right, .. } => {
            let symbol = match op {
                LogicalOp::And => "&&",
                LogicalOp::Or => "||",
            };
            format!(" {symbol} {}", fmt_operand(right, power + 1))
        }
        _ => unreachable!("`first_operand` names each kind that has a step"),
    }
}

/// Render an expression that has no first operand.
fn fmt_first(expr: &Expr, starts_statement: bool) -> String {
    match &expr.kind {
        ExprKind::If { .. } | ExprKind::Match { .. } if starts_statement => {
            format!("({})", fmt_expr(expr))
        }
        ExprKind::FString(parts) => {
            let mut out = String::from("f\"");
            for part in parts {
                match part {
                    crate::token::FStringPart::Text(text) => {
                        // Braces are doubled back, and every other character
                        // goes through the same escaping a plain string uses.
                        let escaped = fmt_string(text);
                        let inner = &escaped[1..escaped.len() - 1];
                        out.push_str(&inner.replace('{', "{{").replace('}', "}}"));
                    }
                    crate::token::FStringPart::Name { name, .. } => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
            }
            out.push('"');
            out
        }

        ExprKind::Int(n) => n.to_string(),
        ExprKind::Float(f) => fmt_float(*f),
        ExprKind::Str(s) => fmt_string(s),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Nil => "nil".to_string(),
        ExprKind::Identifier(name) => name.clone(),
        ExprKind::Array(elements) => {
            let parts: Vec<String> = elements.iter().map(fmt_expr).collect();
            format!("[{}]", parts.join(", "))
        }
        ExprKind::Map(entries) => {
            if entries.is_empty() {
                "{}".to_string()
            } else {
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(key, value)| format!("{}: {}", fmt_expr(key), fmt_expr(value)))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
        // Always on one line. An arm is one expression, so there is nothing to
        // break across lines, and the whole point of the form is that the
        // choice fits where the value goes.
        ExprKind::If {
            condition,
            then_value,
            else_value,
        } => {
            // `else { if .. }` folds into `else if ..`, as the statement form
            // folds it in `print_else`. Without this the two forms print a
            // chain two different ways.
            let otherwise = match &else_value.kind {
                ExprKind::If { .. } => fmt_expr(else_value),
                _ => format!("{{ {} }}", fmt_expr(else_value)),
            };
            format!(
                "if {} {{ {} }} else {otherwise}",
                fmt_expr(condition),
                fmt_expr(then_value)
            )
        }
        ExprKind::Try(inner) => format!("try {}", fmt_expr(inner)),
        ExprKind::Unary { op, operand } => {
            let symbol = match op {
                UnaryOp::Negate => "-",
                UnaryOp::Not => "!",
                UnaryOp::BitNot => "~",
            };
            format!("{symbol}{}", fmt_operand(operand, 11))
        }
        ExprKind::Function { params, body } => {
            format!("fn({}) {}", fmt_params(params), block_inline(body))
        }
        ExprKind::Match { subject, arms } => {
            let arms: Vec<String> = arms
                .iter()
                .map(|arm| {
                    format!(
                        "{} {{ {} }}",
                        fmt_arm_head(&arm.cases, &arm.guard),
                        fmt_expr(&arm.body)
                    )
                })
                .collect();
            format!("match {} {{ {} }}", fmt_expr(subject), arms.join(" "))
        }
        ExprKind::Field { .. }
        | ExprKind::Index { .. }
        | ExprKind::Call { .. }
        | ExprKind::Binary { .. }
        | ExprKind::Logical { .. } => unreachable!("`fmt_expr_at` goes to the first operand"),
    }
}

fn binary_symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Subtract => "-",
        BinaryOp::Multiply => "*",
        BinaryOp::Divide => "/",
        BinaryOp::Modulo => "%",
        BinaryOp::Equal => "==",
        BinaryOp::NotEqual => "!=",
        BinaryOp::Less => "<",
        BinaryOp::Greater => ">",
        BinaryOp::LessEqual => "<=",
        BinaryOp::GreaterEqual => ">=",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::ShiftLeft => "<<",
        BinaryOp::ShiftRight => ">>",
    }
}

/// Render a float literal so it always carries a decimal point and reparses to
/// the same value, matching how the runtime prints floats.
fn fmt_float(f: f64) -> String {
    // A literal past the range of a float lexes to infinity, which has no
    // spelling of its own. The shortest power of ten past the range does the
    // same, and `inf.0` would be a field of a variable nobody has.
    if f.is_infinite() {
        return format!("1{}.0", "0".repeat(f64::MAX_10_EXP as usize + 1));
    }
    let text = f.to_string();
    if text.contains(['.', 'e', 'E']) {
        text
    } else {
        format!("{text}.0")
    }
}

/// Render a string literal with quotes and the escapes the lexer understands.
///
/// The same function that decides what a program prints for a string inside an
/// array, because the two answers have to agree. They were two copies of one
/// list until 1.4, and the list was wrong in both.
fn fmt_string(s: &str) -> String {
    crate::value::quoted_string(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(source: &str) -> Vec<Stmt> {
        crate::parse_program(source).expect("source should parse")
    }

    #[test]
    fn a_very_long_else_if_chain_is_printed_without_running_out_of_stack() {
        const ARMS: usize = 200_000;
        let mut chain = program("if a { b }");
        for _ in 1..ARMS {
            let StmtKind::If { condition, .. } = &chain[0].kind else {
                unreachable!("each step builds an `if`");
            };
            let kind = StmtKind::If {
                condition: condition.clone(),
                then_branch: Vec::new(),
                else_branch: Some(chain),
            };
            chain = vec![Stmt::new(kind, 1)];
        }
        let out = format_program(&chain, &Trivia::default());
        assert_eq!(out.matches("} else if a {").count(), ARMS - 1);
        assert!(out.ends_with("} else if a {\n  b\n}\n"));

        // The same chain on one line, as it is in the body of a function that
        // is a value.
        let out = stmt_inline(&chain[0]);
        // Not released, so that this asks the formatter only.
        std::mem::forget(chain);
        assert_eq!(out.matches(" else if a {").count(), ARMS - 1);
        assert!(out.ends_with(" else if a { b }"));
    }

    /// Format comment-free source through a full parse.
    fn fmt(source: &str) -> String {
        format_program(&program(source), &Trivia::default())
    }

    #[test]
    fn try_reprints_with_the_parentheses_it_needs() {
        // Plain, and the reason `try` needs a precedence of its own: it takes
        // the whole expression after it, so it binds looser than every
        // operator including `or`.
        assert_eq!(fmt("let r = try 1/0\n"), "let r = try 1 / 0\n");

        // The case the wildcard would have broken. `try` reached as an operand
        // has to keep its parentheses, or this reprints as `try f() + 1` and
        // parses back with the addition inside the guard instead of outside
        // it: a different program that still runs.
        assert_eq!(fmt("let n = (try f()) + 1\n"), "let n = (try f()) + 1\n");
        assert_eq!(fmt("let b = (try f()) || 2\n"), "let b = (try f()) || 2\n");

        // And formatting is idempotent, which is what says the parentheses it
        // adds are ones it also accepts.
        let once = fmt("let n = (try f()) + 1\n");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn a_control_character_is_spelled_rather_than_written() {
        // The defect this closes: `miru fmt` used to write the character
        // itself, so formatting a file that held one put a byte into the
        // source that no editor shows.
        assert_eq!(fmt("let s = \"\\u{7}\"\n"), "let s = \"\\u{7}\"\n");
        assert_eq!(fmt("let s = \"\\u{1B}\"\n"), "let s = \"\\u{1B}\"\n");
        // `\0` keeps its own spelling rather than becoming `\u{0}`.
        assert_eq!(fmt("let s = \"\\0\"\n"), "let s = \"\\0\"\n");

        // Which makes the formatter a fixed point on its own output, where
        // before it produced a file it could not have written twice the same.
        let once = fmt("let s = \"\\u{1B}\"\n");
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn a_character_that_is_not_ascii_is_written_as_itself() {
        // `\u{...}` is a way to write a character, not a second kind of string.
        // A token carries its value and not the text it came from, so the
        // formatter has nothing to write the escape back from, and writes the
        // character. What has to survive is the value, and it does.
        assert_eq!(fmt("let e = \"\\u{1F600}\"\n"), "let e = \"\u{1F600}\"\n");

        // The result formats to itself, so `miru fmt` is still a fixed point on
        // its own output. This is the same normalizing the formatter already
        // does to a number, where `1.50` comes back as `1.5`.
        let once = fmt("let e = \"\\u{1F600}\"\n");
        assert_eq!(fmt(&once), once);

        // The escapes the formatter does write are unaffected.
        assert_eq!(fmt("let s = \"a\\nb\"\n"), "let s = \"a\\nb\"\n");
    }

    #[test]
    fn prints_arithmetic_with_minimal_parentheses() {
        assert_eq!(fmt("1 + 2 * 3"), "1 + 2 * 3\n");
        assert_eq!(fmt("(1 + 2) * 3"), "(1 + 2) * 3\n");
    }

    #[test]
    fn keeps_parentheses_that_matter_for_associativity() {
        assert_eq!(fmt("1 - (2 - 3)"), "1 - (2 - 3)\n");
        assert_eq!(fmt("1 - 2 - 3"), "1 - 2 - 3\n");
    }

    #[test]
    fn parenthesizes_lower_precedence_operands() {
        assert_eq!(fmt("-(a + b)"), "-(a + b)\n");
        assert_eq!(fmt("!(a && b)"), "!(a && b)\n");
        assert_eq!(fmt("(a + b)[0]"), "(a + b)[0]\n");
    }

    #[test]
    fn field_access_keeps_only_the_parentheses_it_needs() {
        // A field binds like the other postfix forms, so a chain needs no
        // parentheses and a lower-precedence target still does.
        assert_eq!(fmt("(a.b).c"), "a.b.c\n");
        assert_eq!(fmt("a.b()"), "a.b()\n");
        assert_eq!(fmt("a[0].b"), "a[0].b\n");
        assert_eq!(fmt("a.b[0]"), "a.b[0]\n");
        assert_eq!(fmt("(a + b).c"), "(a + b).c\n");
        assert_eq!(fmt("(-a).b"), "(-a).b\n");
        assert_eq!(fmt("-a.b"), "-a.b\n");
    }

    #[test]
    fn an_import_keeps_its_quotes_and_one_space_either_side() {
        assert_eq!(
            fmt("import  \"./a.miru\"  as   a"),
            "import \"./a.miru\" as a\n"
        );
    }

    #[test]
    fn a_float_past_the_range_survives_a_reprint() {
        let source = format!("{}.0", "9".repeat(400));
        let formatted = fmt(&source);
        assert_eq!(program(&formatted), program(&source));
        assert_eq!(fmt(&formatted), formatted);
    }

    #[test]
    fn normalizes_spacing_and_literals() {
        assert_eq!(fmt("let  x=[1,2 , 3]"), "let x = [1, 2, 3]\n");
        assert_eq!(
            fmt("let m = {\"b\":2,\"a\":1}"),
            "let m = {\"b\": 2, \"a\": 1}\n"
        );
        assert_eq!(fmt("print( 1.0 , \"hi\" )"), "print(1.0, \"hi\")\n");
    }

    #[test]
    fn indents_blocks_with_two_spaces() {
        let source = "fn add(a,b){return a+b}";
        assert_eq!(fmt(source), "fn add(a, b) {\n  return a + b\n}\n");
    }

    #[test]
    fn folds_else_if_chains() {
        let source = "if a {\n1\n} else {\nif b {\n2\n} else {\n3\n}\n}";
        assert_eq!(
            fmt(source),
            "if a {\n  1\n} else if b {\n  2\n} else {\n  3\n}\n"
        );
    }

    #[test]
    fn prints_anonymous_functions_inline() {
        assert_eq!(
            fmt("map(xs, fn(x){return x*2})"),
            "map(xs, fn(x) { return x * 2 })\n"
        );
    }

    #[test]
    fn is_idempotent_on_a_range_of_constructs() {
        let sources = [
            "let x = 1 + 2 * 3",
            "fn f(n) {\n  if n < 2 {\n    return n\n  }\n  return f(n - 1)\n}",
            "for i in range(10) {\n  print(i)\n}",
            "for key, value in scores {\n  print(key, value)\n}",
            "let [width, height] = term_size()",
            "let s = if a { 1 } else { 2 }",
            "for [x, y] in cells {\n  print(x)\n}",
            "while a && b || c {\n  x = x + 1\n}",
            "let data = [1, 2, [3, 4], {\"k\": v}]",
            "map(xs, fn(x) { return x * 2 })",
        ];
        for source in sources {
            let once = fmt(source);
            assert_eq!(fmt(&once), once, "not idempotent for: {source}");
        }
    }

    /// Both forms of the loop, printed back the way they were written. A
    /// formatter that dropped the second name would silently rewrite a program
    /// into one that no longer runs, which is worse than not formatting it.
    #[test]
    fn prints_both_forms_of_a_for_loop() {
        assert_eq!(
            fmt("for k,v in m{print(k)}"),
            "for k, v in m {\n  print(k)\n}\n"
        );
        assert_eq!(
            fmt("for x in xs{print(x)}"),
            "for x in xs {\n  print(x)\n}\n"
        );
        // The inline form, which a single-statement body inside a block takes.
        assert_eq!(
            fmt("fn f() { for k, v in m { print(v) } }"),
            "fn f() {\n  for k, v in m {\n    print(v)\n  }\n}\n"
        );
    }

    /// A pattern, printed back as written. A formatter that dropped a bracket
    /// or a name would rewrite a working program into one that binds something
    /// else, which is worse than not formatting it.
    #[test]
    fn prints_a_pattern_back() {
        assert_eq!(fmt("let [x,y]=pair"), "let [x, y] = pair\n");
        assert_eq!(fmt("let [ [a,b] , c ]=v"), "let [[a, b], c] = v\n");
        assert_eq!(fmt("let []=v"), "let [] = v\n");
        // A trailing comma is normalized away, as it is in an array literal.
        assert_eq!(fmt("let [x, y,] = pair"), "let [x, y] = pair\n");
        // A pattern written over several lines comes back on one.
        assert_eq!(fmt("let [\n  x,\n  y,\n] = pair"), "let [x, y] = pair\n");
        assert_eq!(
            fmt("for [x,y] in cells{print(x)}"),
            "for [x, y] in cells {\n  print(x)\n}\n"
        );
        assert_eq!(
            fmt("for i,[x,y] in cells{print(i)}"),
            "for i, [x, y] in cells {\n  print(i)\n}\n"
        );
    }

    /// An `if` used as a value prints on one line, since an arm is one
    /// expression and the whole point of the form is that it fits where the
    /// value goes.
    #[test]
    fn prints_an_if_used_as_a_value() {
        assert_eq!(
            fmt("let s=if n>3{\"big\"}else{\"small\"}"),
            "let s = if n > 3 { \"big\" } else { \"small\" }\n"
        );
        assert_eq!(
            fmt("let s = if a { 1 } else if b { 2 } else { 3 }"),
            "let s = if a { 1 } else if b { 2 } else { 3 }\n"
        );
        // The statement form still prints across lines, and the two do not
        // collide: which one is printed follows which one was parsed.
        assert_eq!(fmt("if a {\n  print(1)\n}"), "if a {\n  print(1)\n}\n");
    }

    #[test]
    fn round_trips_through_the_parser() {
        let sources = [
            "let x = -(a + b) * c",
            "if p {\n  q\n} else if r {\n  s\n}",
            "print(a, b, fn(x) { return x + 1 })",
            "for k, v in m {\n  print(k, v)\n}",
            "let [x, [y, z]] = v",
            "let s = if a { 1 } else if b { 2 } else { 3 }",
            "for i, [x, y] in cells {\n  print(i)\n}",
            // A default is an expression, so it has to be reprinted as one.
            "fn f(a, b = 1 + 2, ...rest) {\n  return b\n}",
            "let g = fn(x = [1, 2], ...more) { return x }",
        ];
        for source in sources {
            let formatted = fmt(source);
            assert_eq!(
                program(&formatted),
                program(source),
                "reprint changed the tree for: {source}"
            );
        }
    }

    #[test]
    fn every_pair_of_operators_survives_a_reprint() {
        // The parser and this file each hold a table of precedence. This finds
        // a difference between the two: a pair they disagree about reprints
        // without parentheses it needed, and parses back as another tree.
        let operators = [
            "||", "&&", "==", "!=", "<", ">", "<=", ">=", "|", "^", "&", "<<", ">>", "+", "-", "*",
            "/", "%",
        ];
        for first in operators {
            for second in operators {
                for source in [
                    format!("a {first} b {second} c"),
                    format!("(a {first} b) {second} c"),
                    format!("a {first} (b {second} c)"),
                    format!("~(a {first} ~b) {second} -c"),
                ] {
                    let formatted = fmt(&source);
                    assert_eq!(
                        program(&formatted),
                        program(&source),
                        "`{source}` reprinted as `{formatted}`"
                    );
                }
            }
        }
        assert_eq!(fmt("(a & b) == 0"), "a & b == 0\n");
        assert_eq!(fmt("a & (b == 0)"), "a & (b == 0)\n");
    }

    #[test]
    fn reattaches_a_leading_comment() {
        // "let y = 2" is on line 3 because of the blank second line.
        let stmts = program("let x = 1\n\nlet y = 2");
        let trivia = Trivia {
            comments: vec![Comment {
                line: 2,
                own_line: true,
                before_else: None,
                text: " a note".to_string(),
            }],
            blank_before: HashSet::new(),
        };
        assert_eq!(
            format_program(&stmts, &trivia),
            "let x = 1\n// a note\nlet y = 2\n"
        );
    }

    #[test]
    fn a_comment_above_an_arm_stays_above_it() {
        for source in [
            "match 1 {\n  // one\n  1 {\n    print(1)\n  }\n\n  // other\n  // still other\n  else {\n    // first\n    print(2)\n  }\n}\n",
            // An arm that holds nothing does not pass its comment on.
            "match 1 {\n  // one\n  1 {\n  }\n  // other\n  else {\n  }\n}\n// after\nprint(3)\n",
            // Nor does an empty `else` take one from the next `else`.
            "match 1 {\n  else {\n  }\n}\n// next\nif a {\n  b\n}\n// c\nelse {\n  d\n}\n",
            "if a {\n  print(1)\n}\n// why\nelse if b {\n  print(2)\n}\n\n// and why\nelse {\n  // first\n  print(3)\n}\n",
        ] {
            assert_eq!(crate::format_source(source).as_deref(), Ok(source));
        }
        // Without a comment the `else` joins the brace, as it always did.
        assert_eq!(
            crate::format_source("if a {\n  b\n}\nelse {\n  // c\n  d\n}\n").as_deref(),
            Ok("if a {\n  b\n} else {\n  // c\n  d\n}\n")
        );
    }

    #[test]
    fn the_text_of_a_comment_is_kept() {
        for (written, printed) in [
            ("/// doc", "/// doc"),
            ("//! in", "//! in"),
            ("//---- x", "//---- x"),
            ("//     let x = 1", "//     let x = 1"),
            ("//\ta\tb", "//\ta\tb"),
            ("// done  ", "// done"),
            ("//missing", "// missing"),
            ("//   ", "//"),
            ("//", "//"),
        ] {
            for source in [
                format!("{written}\nlet y = 2\n"),
                format!("let y = 2  {written}\n"),
            ] {
                assert_eq!(
                    crate::format_source(&source),
                    Ok(source.replace(written, printed))
                );
            }
        }
    }

    #[test]
    fn reattaches_a_trailing_comment() {
        let stmts = program("let x = 1\nlet y = 2");
        let trivia = Trivia {
            comments: vec![Comment {
                line: 1,
                own_line: false,
                before_else: None,
                text: " trailing".to_string(),
            }],
            blank_before: HashSet::new(),
        };
        assert_eq!(
            format_program(&stmts, &trivia),
            "let x = 1  // trailing\nlet y = 2\n"
        );
    }

    #[test]
    fn preserves_a_single_blank_line() {
        let stmts = program("let x = 1\n\nlet y = 2");
        let trivia = Trivia {
            comments: Vec::new(),
            blank_before: HashSet::from([3]),
        };
        assert_eq!(format_program(&stmts, &trivia), "let x = 1\n\nlet y = 2\n");
    }

    #[test]
    fn a_blank_above_a_shared_line_blanks_only_once() {
        // The function header and its body statement are both on line 3, so the
        // blank above line 3 must not repeat inside the body.
        let stmts = program("let x = 1\n\nfn f() { return 2 }");
        let trivia = Trivia {
            comments: Vec::new(),
            blank_before: HashSet::from([3]),
        };
        assert_eq!(
            format_program(&stmts, &trivia),
            "let x = 1\n\nfn f() {\n  return 2\n}\n"
        );
    }

    #[test]
    fn indents_a_comment_inside_a_block() {
        // The comment on line 2 leads the print on line 3, inside the block.
        let stmts = program("if c {\n\n  print(1)\n}");
        let trivia = Trivia {
            comments: vec![Comment {
                line: 2,
                own_line: true,
                before_else: None,
                text: " inside".to_string(),
            }],
            blank_before: HashSet::new(),
        };
        assert_eq!(
            format_program(&stmts, &trivia),
            "if c {\n  // inside\n  print(1)\n}\n"
        );
    }
}
