//! `miru migrate`: what version 2.0 changes about a program, and the half of
//! that a tool can change for you.
//!
//! **Why this ships in the last 1.x rather than in 2.0.** Version 2.0 reserves
//! sixteen words that are ordinary identifiers today. A program that calls a
//! variable `match` is a syntax error under the 2.0 grammar, so the 2.0 binary
//! cannot read the file it is supposed to fix. Only a 1.x parser can, which
//! makes this the last thing the 1.x line is for.
//!
//! **What it will and will not do.** It renames, because a rename is decidable:
//! a name is a name, and the tool can see every place it is written. It refuses
//! to touch a call whose *meaning* changes, because deciding those needs to
//! know what a value will be at run time. Those come back as notes with a line
//! number, for a person to read.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::{Expr, ExprKind, Pattern, Stmt, StmtKind, UnaryOp};
use crate::lexer::{Lexer, BYTE_ORDER_MARK};
use crate::token::{FStringPart, Token, TokenKind};
use crate::MiruError;

/// The words version 2 reserves, which this tool renames.
///
/// One list, in [`crate::token`], because the lexer refuses these and this tool
/// renames them and they have to be the same sixteen. Two copies is how a word
/// gets reserved that the off-ramp does not cover, and that is the one failure
/// this tool cannot recover from: the file it would have fixed no longer lexes.
pub use crate::token::RESERVED_WORDS as RESERVED_IN_2;

/// One name the tool renamed, and every line it was written on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    pub from: String,
    pub to: String,
    pub lines: Vec<usize>,
}

/// One place whose meaning changes in 2.0 and that no tool should rewrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub line: usize,
    pub message: String,
}

/// What migrating a program would do to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    /// The program with every rename applied. Equal to the input when there was
    /// nothing to rename.
    pub source: String,
    pub renames: Vec<Rename>,
    pub notes: Vec<Note>,
}

impl Migration {
    /// Whether 2.0 changes nothing about this program.
    pub fn is_empty(&self) -> bool {
        self.renames.is_empty() && self.notes.is_empty()
    }
}

/// Work out what 2.0 changes about `source`.
///
/// Fails only when the program does not lex or parse, because a file that is
/// not a program has nothing to migrate.
pub fn migrate(source: &str) -> Result<Migration, MiruError> {
    let program = match parse_1x(source) {
        Ok(program) => program,
        // `match x { .. }` is not a version 1 program, and complaining about it
        // in version 1 terms would call a program that runs broken. A file that
        // version 2 reads is one that somebody has migrated or never had to.
        Err(_) if crate::parse_program(source).is_ok() => {
            return Ok(Migration {
                source: source.to_string(),
                renames: Vec::new(),
                notes: Vec::new(),
            });
        }
        Err(error) => return Err(error),
    };
    let (renamed, renames, unsure) = rename_reserved(source)?;
    let mut notes = notes_for(&program);
    notes.extend(unsure);
    notes.sort_by_key(|note| note.line);
    Ok(Migration {
        source: renamed,
        renames,
        notes,
    })
}

/// Parse a program the way version 1 read it.
///
/// From the version 1 tokens rather than through `crate::parse_program`, which
/// lexes with the version 2 rules. The program being migrated is the one those
/// rules refuse, and a note has to point at a line in the file the author has.
fn parse_1x(source: &str) -> Result<Vec<Stmt>, MiruError> {
    let (tokens, _) = Lexer::tokenize_1x_with_spans(source)?;
    crate::parser::Parser::parse(tokens).map_err(|errors| {
        errors
            .into_iter()
            .next()
            .expect("a failed parse has at least one error")
    })
}

/// Where one identifier is written, in characters from the start of the file.
struct Occurrence {
    start: usize,
    len: usize,
    word: String,
    line: usize,
    role: Role,
}

/// What a reserved word is doing where it is written, which decides what it
/// becomes.
enum Role {
    /// A name this file binds, so every use of it can move together.
    Name,
    /// A field of a map, after the dot at this offset. The key is data: it is
    /// written in a string, or came out of a file, and a rename here would look
    /// for a key that nobody stored. `m["match"]` reads the same key.
    Field { dot: usize },
    /// A field of an imported module, which names a definition in another file.
    /// That file is migrated too, and its definition gets the underscore.
    Imported,
}

/// Rewrite every identifier that 2.0 reserves, and say what was rewritten.
///
/// **This works from token spans rather than from the AST.** Reprinting the AST
/// is what `miru fmt` does, and it would reformat the whole file, burying two
/// renamed words in a diff that touches every line. A person has to review this
/// change, so the change has to be reviewable: nothing moves except the names
/// that had to.
fn rename_reserved(source: &str) -> Result<(String, Vec<Rename>, Vec<Note>), MiruError> {
    let (tokens, spans) = Lexer::tokenize_1x_with_spans(source)?;
    let chars: Vec<char> = source.chars().collect();
    let line_starts = line_starts(&chars);

    // Every name the file already uses, so a rename cannot land on one of them.
    let mut taken: HashSet<String> = HashSet::new();
    let mut occurrences: Vec<Occurrence> = Vec::new();
    let mut notes: Vec<Note> = Vec::new();
    let aliases = import_aliases(&tokens);
    let variables = bound_names(&tokens);

    for (index, token) in tokens.iter().enumerate() {
        match &token.kind {
            TokenKind::Ident(name) => {
                taken.insert(name.clone());
                if is_reserved(name) {
                    let Some((start, len)) = spans.tokens.get(index).copied() else {
                        continue;
                    };
                    let role = match index.checked_sub(1).map(|before| &tokens[before].kind) {
                        Some(TokenKind::Dot) => match module_before(&tokens, index - 1) {
                            Some(alias) if aliases.contains(alias) => {
                                if variables.contains(alias) {
                                    notes.push(shared_alias_note(token.line, alias, name));
                                }
                                Role::Imported
                            }
                            _ => Role::Field {
                                dot: spans.tokens[index - 1].0,
                            },
                        },
                        _ => Role::Name,
                    };
                    occurrences.push(Occurrence {
                        start,
                        len,
                        word: name.clone(),
                        line: token.line,
                        role,
                    });
                }
            }
            // A name inside `f"..."` is not a token of its own, so its span is
            // not in the table. It carries its own line and column for the sake
            // of error carets, and that is enough to find it here.
            TokenKind::FString(parts) => {
                for part in parts {
                    let FStringPart::Name { name, line, column } = part else {
                        continue;
                    };
                    taken.insert(name.clone());
                    if is_reserved(name) {
                        occurrences.push(Occurrence {
                            start: line_starts[line - 1] + column - 1,
                            len: name.chars().count(),
                            word: name.clone(),
                            line: *line,
                            role: Role::Name,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    let replacements = choose_replacements(&occurrences, &mut taken);
    let renamed = apply(chars, &occurrences, &replacements);
    Ok((renamed, summarise(&occurrences, &replacements), notes))
}

/// The names this file gives to what it imports.
fn import_aliases(tokens: &[Token]) -> HashSet<&str> {
    // `as` has no other use, so the name after it is always one of these.
    tokens
        .windows(2)
        .filter(|pair| pair[0].kind == TokenKind::As)
        .filter_map(|pair| name_of(&pair[1]))
        .collect()
}

/// The name on its own before the dot at `dot`, if that is what is there. In
/// `a.b.match` the thing before the last dot is a field and not a name.
fn module_before(tokens: &[Token], dot: usize) -> Option<&str> {
    let name = name_of(tokens.get(dot.checked_sub(1)?)?)?;
    let after_a_dot = dot >= 2 && tokens[dot - 2].kind == TokenKind::Dot;
    (!after_a_dot).then_some(name)
}

fn name_of(token: &Token) -> Option<&str> {
    match &token.kind {
        TokenKind::Ident(name) => Some(name),
        _ => None,
    }
}

/// Every name a `let`, a `for`, or a parameter list binds, at any depth.
///
/// Read from the tokens, because the three forms are short and a walk of the
/// tree would have to visit every kind of expression to find the functions
/// inside it. An `import` is left out: this answers whether a name means
/// something besides the module.
fn bound_names(tokens: &[Token]) -> HashSet<&str> {
    let mut bound = HashSet::new();
    for (index, token) in tokens.iter().enumerate() {
        let rest = &tokens[index + 1..];
        let end = match token.kind {
            TokenKind::Let => TokenKind::Assign,
            TokenKind::For => TokenKind::In,
            TokenKind::Fn => {
                bound.extend(parameters(rest));
                continue;
            }
            _ => continue,
        };
        bound.extend(
            rest.iter()
                .take_while(|token| token.kind != end)
                .filter_map(name_of),
        );
    }
    bound
}

/// The names bound by what follows `fn`: its own, if it has one, and its
/// parameters. A default is an expression, and a name inside it is a use.
fn parameters(after_fn: &[Token]) -> Vec<&str> {
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut binds = true;
    for token in after_fn {
        match &token.kind {
            TokenKind::Ident(name) if binds => {
                names.push(name.as_str());
                binds = false;
            }
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                depth += 1;
                binds = depth == 1;
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            TokenKind::Comma if depth == 1 => binds = true,
            TokenKind::Ellipsis => {}
            _ => binds = false,
        }
    }
    names
}

fn shared_alias_note(line: usize, alias: &str, word: &str) -> Note {
    Note {
        line,
        message: format!(
            "'{alias}' is an import and also a variable in this file, and '{alias}.{word}' \
             became '{alias}.{word}_' as an import needs. If '{alias}' is a map here, write \
             {alias}[\"{word}\"]"
        ),
    }
}

fn is_reserved(name: &str) -> bool {
    RESERVED_IN_2.contains(&name)
}

/// The character offset each line starts at, indexed from zero. A column does
/// not count a byte order mark, so the first line starts after one.
fn line_starts(chars: &[char]) -> Vec<usize> {
    let mut starts = vec![usize::from(chars.first() == Some(&BYTE_ORDER_MARK))];
    for (index, c) in chars.iter().enumerate() {
        if *c == '\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// Pick a new name for each reserved word the file uses.
///
/// A trailing underscore, and another for as long as the result is a name the
/// file already has. `match_` cannot itself be reserved, because no reserved
/// word ends in an underscore, so this always terminates on the first candidate
/// nothing has taken. Each choice is added to `taken` so two renames in one file
/// cannot arrive at the same name.
fn choose_replacements(
    occurrences: &[Occurrence],
    taken: &mut HashSet<String>,
) -> HashMap<String, String> {
    let mut replacements: HashMap<String, String> = HashMap::new();
    for occurrence in occurrences {
        if !matches!(occurrence.role, Role::Name) || replacements.contains_key(&occurrence.word) {
            continue;
        }
        let mut candidate = format!("{}_", occurrence.word);
        while taken.contains(&candidate) {
            candidate.push('_');
        }
        taken.insert(candidate.clone());
        replacements.insert(occurrence.word.clone(), candidate);
    }
    replacements
}

/// What one occurrence becomes.
fn written_as(occurrence: &Occurrence, replacements: &HashMap<String, String>) -> String {
    match occurrence.role {
        Role::Name => replacements[&occurrence.word].clone(),
        Role::Field { .. } => format!("[\"{}\"]", occurrence.word),
        // What the other file chooses unless it has that name already, which
        // this file cannot see.
        Role::Imported => format!("{}_", occurrence.word),
    }
}

/// Splice every rename into the source, working backwards so that an edit never
/// moves the offset of one that has not been made yet.
fn apply(
    chars: Vec<char>,
    occurrences: &[Occurrence],
    replacements: &HashMap<String, String>,
) -> String {
    let mut out = chars;
    let mut order: Vec<&Occurrence> = occurrences.iter().collect();
    order.sort_by_key(|occurrence| std::cmp::Reverse(occurrence.start));
    for occurrence in order {
        let to = written_as(occurrence, replacements);
        let name = occurrence.start..occurrence.start + occurrence.len;
        match occurrence.role {
            // The bracket goes where the dot was and the key where the name
            // was, so a line break or a comment between the two stays.
            Role::Field { dot } => {
                out.splice(name, to[1..].chars());
                out[dot] = '[';
            }
            _ => {
                out.splice(name, to.chars());
            }
        }
    }
    out.into_iter().collect()
}

/// One entry per word and what it became, holding the lines it appeared on,
/// without repeats and in order.
fn summarise(occurrences: &[Occurrence], replacements: &HashMap<String, String>) -> Vec<Rename> {
    let mut lines: BTreeMap<(String, String), BTreeSet<usize>> = BTreeMap::new();
    for occurrence in occurrences {
        let from = match occurrence.role {
            Role::Field { .. } => format!(".{}", occurrence.word),
            _ => occurrence.word.clone(),
        };
        let to = written_as(occurrence, replacements);
        lines.entry((from, to)).or_default().insert(occurrence.line);
    }
    lines
        .into_iter()
        .map(|((from, to), lines)| Rename {
            from,
            to,
            lines: lines.into_iter().collect(),
        })
        .collect()
}

/// The call sites 2.0 gives a different meaning, which a person has to look at.
///
/// Only two builtins are involved, and both were measured rather than reasoned
/// about: `slice` with a negative bound clamps it to 0 today and will count from
/// the end, and `index_of` and `find` return `-1` today and will return `nil`.
/// Everything else about negative indexing is an error today, so no working
/// program can be relying on it.
fn notes_for(program: &[Stmt]) -> Vec<Note> {
    // A file that defines its own `slice` is not calling the builtin, so it is
    // not affected and should not be told that it is.
    let mut bound: HashSet<String> = HashSet::new();
    for stmt in program {
        bound_in_stmt(stmt, &mut bound);
    }
    let mut notes = Vec::new();
    for stmt in program {
        notes_in_stmt(stmt, &bound, &mut notes);
    }
    notes.sort_by_key(|note| note.line);
    notes
}

/// The arms of an `if` with its whole `else if` chain, each with its condition.
/// The last `else` has none.
///
/// Each arm holds the next one in the tree, so a walk that calls itself for
/// each arm would overflow the stack on a long chain.
fn arms_of(stmt: &Stmt) -> Vec<(Option<&Expr>, &[Stmt])> {
    let mut arms = Vec::new();
    let mut next = Some(stmt);
    while let Some(Stmt {
        kind:
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            },
        ..
    }) = next
    {
        arms.push((Some(condition), then_branch.as_slice()));
        next = match else_branch.as_deref() {
            Some([only]) if matches!(only.kind, StmtKind::If { .. }) => Some(only),
            Some(body) => {
                arms.push((None, body));
                None
            }
            None => None,
        };
    }
    arms
}

/// Every name this statement introduces, at any depth.
fn bound_in_stmt(stmt: &Stmt, into: &mut HashSet<String>) {
    match &stmt.kind {
        StmtKind::Let { pattern, .. } => bound_in_pattern(pattern, into),
        StmtKind::For {
            name, value, body, ..
        } => {
            bound_in_pattern(name, into);
            if let Some(value) = value {
                bound_in_pattern(value, into);
            }
            for stmt in body {
                bound_in_stmt(stmt, into);
            }
        }
        StmtKind::Function { name, params, body } => {
            into.insert(name.clone());
            into.extend(params.names().map(str::to_string));
            for stmt in body {
                bound_in_stmt(stmt, into);
            }
        }
        StmtKind::Import { alias, .. } => {
            into.insert(alias.clone());
        }
        StmtKind::Match { arms, .. } => {
            for arm in arms {
                for stmt in &arm.body {
                    bound_in_stmt(stmt, into);
                }
            }
        }
        StmtKind::If { .. } => {
            for (_, body) in arms_of(stmt) {
                for stmt in body {
                    bound_in_stmt(stmt, into);
                }
            }
        }
        StmtKind::While { body, .. } => {
            for stmt in body {
                bound_in_stmt(stmt, into);
            }
        }
        _ => {}
    }
}

fn bound_in_pattern(pattern: &Pattern, into: &mut HashSet<String>) {
    for name in pattern.names() {
        into.insert(name.to_string());
    }
}

fn notes_in_stmt(stmt: &Stmt, bound: &HashSet<String>, notes: &mut Vec<Note>) {
    match &stmt.kind {
        StmtKind::Let { value, .. } | StmtKind::Expr(value) => notes_in_expr(value, bound, notes),
        StmtKind::Return(value) => {
            if let Some(value) = value {
                notes_in_expr(value, bound, notes);
            }
        }
        StmtKind::Assign { target, value } | StmtKind::CompoundAssign { target, value, .. } => {
            notes_in_expr(target, bound, notes);
            notes_in_expr(value, bound, notes);
        }
        StmtKind::If { .. } => {
            for (condition, body) in arms_of(stmt) {
                if let Some(condition) = condition {
                    notes_in_expr(condition, bound, notes);
                }
                for stmt in body {
                    notes_in_stmt(stmt, bound, notes);
                }
            }
        }
        StmtKind::While { condition, body } => {
            notes_in_expr(condition, bound, notes);
            for stmt in body {
                notes_in_stmt(stmt, bound, notes);
            }
        }
        StmtKind::For { iterable, body, .. } => {
            notes_in_expr(iterable, bound, notes);
            for stmt in body {
                notes_in_stmt(stmt, bound, notes);
            }
        }
        StmtKind::Function { body, .. } => {
            for stmt in body {
                notes_in_stmt(stmt, bound, notes);
            }
        }
        StmtKind::Match { subject, arms, .. } => {
            notes_in_expr(subject, bound, notes);
            for arm in arms {
                for case in &arm.cases {
                    notes_in_expr(case, bound, notes);
                }
                if let Some(guard) = &arm.guard {
                    notes_in_expr(guard, bound, notes);
                }
                for stmt in &arm.body {
                    notes_in_stmt(stmt, bound, notes);
                }
            }
        }
        StmtKind::Import { .. } | StmtKind::Break | StmtKind::Continue => {}
    }
}

/// Look at each call in an expression, from the outside in.
///
/// The first operand is a loop and not recursion, because a long chain would
/// use one Rust frame for each step.
fn notes_in_expr(expr: &Expr, bound: &HashSet<String>, notes: &mut Vec<Note>) {
    let mut steps = Vec::new();
    let mut first = expr;
    while let Some(operand) = first.first_operand() {
        if let ExprKind::Call { callee, arguments } = &first.kind {
            if let ExprKind::Identifier(name) = &callee.kind {
                if !bound.contains(name) {
                    if let Some(message) = call_note(name, arguments) {
                        notes.push(Note {
                            line: expr.line,
                            message,
                        });
                    }
                }
            }
        }
        steps.push(first);
        first = operand;
    }
    notes_in_first(first, bound, notes);
    for step in steps.into_iter().rev() {
        match &step.kind {
            ExprKind::Call { arguments, .. } => {
                for argument in arguments {
                    notes_in_expr(argument, bound, notes);
                }
            }
            ExprKind::Index { index: right, .. }
            | ExprKind::Binary { right, .. }
            | ExprKind::Logical { right, .. } => notes_in_expr(right, bound, notes),
            // A field has a name and nothing to look at.
            _ => {}
        }
    }
}

/// Look at an expression that has no first operand.
fn notes_in_first(expr: &Expr, bound: &HashSet<String>, notes: &mut Vec<Note>) {
    match &expr.kind {
        ExprKind::Array(items) => {
            for item in items {
                notes_in_expr(item, bound, notes);
            }
        }
        ExprKind::Map(pairs) => {
            for (key, value) in pairs {
                notes_in_expr(key, bound, notes);
                notes_in_expr(value, bound, notes);
            }
        }
        ExprKind::Unary { operand, .. } => notes_in_expr(operand, bound, notes),
        ExprKind::Try(inner) => notes_in_expr(inner, bound, notes),
        ExprKind::If {
            condition,
            then_value,
            else_value,
        } => {
            notes_in_expr(condition, bound, notes);
            notes_in_expr(then_value, bound, notes);
            notes_in_expr(else_value, bound, notes);
        }
        ExprKind::Function { body, .. } => {
            for stmt in body {
                notes_in_stmt(stmt, bound, notes);
            }
        }
        ExprKind::Match { subject, arms } => {
            notes_in_expr(subject, bound, notes);
            for arm in arms {
                for case in &arm.cases {
                    notes_in_expr(case, bound, notes);
                }
                if let Some(guard) = &arm.guard {
                    notes_in_expr(guard, bound, notes);
                }
                notes_in_expr(&arm.body, bound, notes);
            }
        }
        ExprKind::FString(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Bool(_)
        | ExprKind::Nil
        | ExprKind::Identifier(_) => {}
        ExprKind::Call { .. }
        | ExprKind::Index { .. }
        | ExprKind::Field { .. }
        | ExprKind::Binary { .. }
        | ExprKind::Logical { .. } => unreachable!("`notes_in_expr` goes to the first operand"),
    }
}

/// What to say about a call to `name`, or nothing when 2.0 leaves it alone.
fn call_note(name: &str, arguments: &[Expr]) -> Option<String> {
    match name {
        "slice" => {
            let bounds = arguments.iter().skip(1);
            if bounds.clone().any(is_negative_literal) {
                Some(
                    "slice has a negative bound here: today it clamps to 0, in 2.0 it counts \
                     from the end"
                        .to_string(),
                )
            } else if bounds.clone().any(|bound| !is_non_negative_literal(bound)) {
                Some(
                    "slice: if a bound here can be negative, today it clamps to 0 and in 2.0 \
                     it counts from the end"
                        .to_string(),
                )
            } else {
                None
            }
        }
        "index_of" | "find" => Some(format!(
            "{name} gives nil rather than -1 when it finds nothing in 2.0, so a comparison \
             against -1 stops matching"
        )),
        _ => None,
    }
}

fn is_negative_literal(expr: &Expr) -> bool {
    matches!(
        &expr.kind,
        ExprKind::Unary {
            op: UnaryOp::Negate,
            operand,
        } if matches!(operand.kind, ExprKind::Int(_) | ExprKind::Float(_))
    )
}

fn is_non_negative_literal(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Int(_) | ExprKind::Float(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str) -> Migration {
        migrate(source).expect("the program parses")
    }

    #[test]
    fn a_very_long_else_if_chain_is_searched_without_running_out_of_stack() {
        const ARMS: usize = 200_000;
        let parse = |source| crate::parse_program(source).expect("the program parses");
        let mut chain = parse("if a { let last = 1 } else { slice(b, -2, 3) }");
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
        let mut bound = HashSet::new();
        bound_in_stmt(&chain[0], &mut bound);
        let arms = arms_of(&chain[0]).len();
        let notes = notes_for(&chain);
        // Not released, so that this asks the migration only.
        std::mem::forget(chain);
        assert!(bound.contains("last"));
        assert_eq!(arms, ARMS + 1);
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn a_program_that_needs_nothing_is_left_alone() {
        let source = "let total = 0\nfor i in range(3) {\n  total += i\n}\nprint(total)\n";
        let migration = run(source);
        assert!(migration.is_empty());
        assert_eq!(migration.source, source);
    }

    #[test]
    fn a_reserved_word_is_renamed_everywhere_it_is_written() {
        let migration = run("let match = 1\nprint(match + match)\n");
        assert_eq!(migration.source, "let match_ = 1\nprint(match_ + match_)\n");
        assert_eq!(
            migration.renames,
            vec![Rename {
                from: "match".to_string(),
                to: "match_".to_string(),
                lines: vec![1, 2],
            }]
        );
    }

    #[test]
    fn a_rename_does_not_land_on_a_name_the_file_already_has() {
        let migration = run("let match_ = 1\nlet match = 2\nprint(match_ + match)\n");
        assert_eq!(
            migration.source,
            "let match_ = 1\nlet match__ = 2\nprint(match_ + match__)\n"
        );
    }

    #[test]
    fn only_the_names_change_and_nothing_is_reformatted() {
        // The point of working from spans rather than reprinting the AST. The
        // odd spacing, the comment, and the blank line all survive, so the diff
        // a person reviews is the rename and nothing else.
        let source = "// a note\nlet   loop = 1\n\n\n  print( loop )\n";
        let migration = run(source);
        assert_eq!(
            migration.source,
            "// a note\nlet   loop_ = 1\n\n\n  print( loop_ )\n"
        );
    }

    #[test]
    fn a_name_inside_an_f_string_is_renamed_too() {
        // An f-string is one token, so the name inside it has no span of its
        // own. Missing it would leave a file that renames the declaration and
        // not the use, which is worse than not renaming at all.
        let migration = run("let case = 2\nprint(f\"it is {case} now\")\n");
        assert_eq!(
            migration.source,
            "let case_ = 2\nprint(f\"it is {case_} now\")\n"
        );
    }

    #[test]
    fn a_reserved_word_inside_a_string_is_not_a_name() {
        let source = "let m = {\"match\": 1}\nprint(m[\"match\"])\n";
        let migration = run(source);
        assert_eq!(migration.source, source);
        assert!(migration.renames.is_empty());
    }

    #[test]
    fn a_map_key_read_as_a_field_keeps_its_name() {
        let source =
            "let m = {\"match\": 1, \"use\": 2}\nprint(m.match)\nm.use = 5\nprint(m[\"use\"])\n";
        let migration = run(source);
        assert_eq!(
            migration.source,
            "let m = {\"match\": 1, \"use\": 2}\nprint(m[\"match\"])\nm[\"use\"] = 5\nprint(m[\"use\"])\n"
        );
        assert_eq!(
            crate::run_capture(&migration.source).as_deref(),
            Ok("1\n5\n")
        );
        assert_eq!(migration.renames[0].from, ".match");
        assert_eq!(migration.renames[0].to, "[\"match\"]");
        assert!(migration.notes.is_empty());
    }

    #[test]
    fn a_field_and_a_variable_of_one_name_are_told_apart() {
        let migration = run("let match = {\"match\": {\"use\": 3}}\nprint(match.match.use)\n");
        assert_eq!(
            migration.source,
            "let match_ = {\"match\": {\"use\": 3}}\nprint(match_[\"match\"][\"use\"])\n"
        );
        assert_eq!(crate::run_capture(&migration.source).as_deref(), Ok("3\n"));
    }

    #[test]
    fn what_stands_between_the_dot_and_the_field_stays() {
        assert_eq!(
            run("print((m. // why\n  match))\n").source,
            "print((m[ // why\n  \"match\"]))\n"
        );
    }

    #[test]
    fn a_field_of_an_import_is_renamed_as_the_module_is() {
        // The module's own `match` becomes `match_` when that file is migrated.
        // A `match_` in this file does not change what the other file chose.
        let migration = run(
            "import \"./a.miru\" as a\nlet match_ = 1\nlet match = 2\nprint(a.match(1))\nprint(a.b.match)\n",
        );
        assert_eq!(
            migration.source,
            "import \"./a.miru\" as a\nlet match_ = 1\nlet match__ = 2\nprint(a.match_(1))\nprint(a.b[\"match\"])\n"
        );
        assert!(migration.notes.is_empty());
    }

    #[test]
    fn an_import_that_shares_its_name_with_a_variable_gets_a_note() {
        for binding in [
            "let a = {}",
            "let [b, [a]] = c",
            "for i, a in c { }",
            "fn a() { }",
            "fn f(b = [1, 2], ...a) { }",
            "map(c, fn(a) { return 1 })",
        ] {
            let migration = run(&format!("import \"./a.miru\" as a\na.match()\n{binding}\n"));
            assert!(migration.source.contains("a.match_()"));
            assert_eq!(migration.notes.len(), 1, "{binding}");
            assert_eq!(migration.notes[0].line, 2);
            assert!(migration.notes[0].message.contains("a[\"match\"]"));
        }
        // A use of the module, also in a default, is not another binding.
        let migration = run(
            "import \"./a.miru\" as a\nfn f(b = a.match(), c = [a, a]) { return a }\nlet d = a\n",
        );
        assert!(migration.notes.is_empty(), "{:?}", migration.notes);
    }

    #[test]
    fn every_reserved_word_is_recognised() {
        for word in RESERVED_IN_2 {
            let migration = run(&format!("let {word} = 1\n"));
            assert_eq!(
                migration.source,
                format!("let {word}_ = 1\n"),
                "{word} was not renamed"
            );
        }
    }

    #[test]
    fn type_is_left_alone_because_it_is_still_a_builtin() {
        let source = "print(type(1))\n";
        assert_eq!(run(source).source, source);
    }

    #[test]
    fn a_negative_slice_bound_is_reported_rather_than_rewritten() {
        let migration = run("let a = [1, 2, 3]\nprint(slice(a, -2, 3))\n");
        assert_eq!(
            migration.source,
            "let a = [1, 2, 3]\nprint(slice(a, -2, 3))\n"
        );
        assert_eq!(migration.notes.len(), 1);
        assert_eq!(migration.notes[0].line, 2);
        assert!(migration.notes[0].message.contains("counts from the end"));
    }

    #[test]
    fn a_slice_bound_that_might_be_negative_is_reported_as_a_maybe() {
        let migration = run("fn f(a, n) {\n  return slice(a, n, 3)\n}\n");
        assert_eq!(migration.notes.len(), 1);
        assert!(migration.notes[0].message.contains("can be negative"));
    }

    #[test]
    fn a_slice_with_literal_bounds_is_not_reported() {
        let migration = run("let a = [1, 2, 3]\nprint(slice(a, 0, 2))\n");
        assert!(migration.notes.is_empty());
    }

    #[test]
    fn index_of_and_find_are_reported_wherever_they_are_called() {
        let migration =
            run("let a = [1]\nif index_of(a, 9) == -1 {\n  print(find(\"ab\", \"z\"))\n}\n");
        assert_eq!(migration.notes.len(), 2);
        assert_eq!(migration.notes[0].line, 2);
        assert!(migration.notes[0].message.starts_with("index_of gives nil"));
        assert_eq!(migration.notes[1].line, 3);
        assert!(migration.notes[1].message.starts_with("find gives nil"));
    }

    #[test]
    fn a_file_that_defines_its_own_slice_is_not_told_about_the_builtin() {
        let migration = run("fn slice(a, i) {\n  return a\n}\nprint(slice([1], -1))\n");
        assert!(
            migration.notes.is_empty(),
            "reported the builtin for a call that does not reach it: {:?}",
            migration.notes
        );
    }

    #[test]
    fn a_version_2_program_has_nothing_to_change() {
        for source in [
            "match x { 1 { print(1) } else { } }\n",
            "let a = match (x) { 1 { m.b } else { slice(a, -1, 2) } }\n",
        ] {
            let migration = run(source);
            assert!(migration.is_empty());
            assert_eq!(migration.source, source);
        }
    }

    #[test]
    fn a_program_that_does_not_parse_says_so() {
        assert!(migrate("let = 1\n").is_err());
        // Wrong in both versions, so the version 1 reading is the one to show.
        let error = migrate("let loop = 1\nlet = 2\n").unwrap_err();
        assert_eq!(error.line, 2);
    }
}
