//! Holds `miru fmt` to its promise: a formatted program is the same program.
//!
//! The formatter decides for itself where a parenthesis is needed, from rules
//! that repeat what the parser does. When the two disagree the output can still
//! parse, as another program, and nothing reports it. So this file compares the
//! syntax tree before and after for programs that a generator writes, rather
//! than for the shapes somebody thought of.

/// A small deterministic generator. `SplitMix64`, as in `never_aborts.rs`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.below(options.len())]
    }
}

/// An expression, in parentheses about half of the time.
///
/// The parentheses are random rather than correct. Without them the text often
/// means something else than the generator had in mind, and that is fine: what
/// it means is the parser's answer, and that answer is what must survive.
fn operand(rng: &mut Rng, depth: usize) -> String {
    let text = expression(rng, depth);
    if rng.below(2) == 0 {
        format!("({text})")
    } else {
        text
    }
}

fn expression(rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        return rng
            .pick(&[
                "1",
                "0",
                "2.5",
                "\"s\"",
                "f\"{x}!\"",
                "true",
                "nil",
                "x",
                "xs",
                "m",
                "f",
                "g",
                "[]",
                "{}",
            ])
            .to_string();
    }
    let depth = depth - 1;
    match rng.below(13) {
        0 | 1 => {
            let op = rng.pick(&[
                "||", "&&", "==", "!=", "<", ">", "<=", ">=", "|", "^", "&", "<<", ">>", "+", "-",
                "*", "/", "%",
            ]);
            format!("{} {op} {}", operand(rng, depth), operand(rng, depth))
        }
        2 => format!("{}{}", rng.pick(&["-", "!", "~"]), operand(rng, depth)),
        3 => format!("try {}", operand(rng, depth)),
        4 => format!("{}[{}]", operand(rng, depth), expression(rng, depth)),
        5 => format!("{}.name", operand(rng, depth)),
        // Calls reach `f`, `g`, and a function literal. None of those calls
        // another by name, so a generated program always ends.
        6 => format!("{}({})", rng.pick(&["f", "g"]), expression(rng, depth)),
        7 => format!(
            "(if {} {{ f }} else {{ g }})({})",
            expression(rng, depth),
            expression(rng, depth)
        ),
        8 => format!("fn(y) {{ {} }}({})", body(rng, depth), operand(rng, depth)),
        9 => {
            let chained = if rng.below(3) == 0 {
                format!(
                    " else if {} {{ {} }}",
                    expression(rng, depth),
                    expression(rng, depth)
                )
            } else {
                String::new()
            };
            format!(
                "if {} {{ {} }}{chained} else {{ {} }}",
                expression(rng, depth),
                expression(rng, depth),
                expression(rng, depth)
            )
        }
        10 => format!(
            "match {} {{ {}, {} {{ {} }} {} if {} {{ {} }} else {{ {} }} }}",
            expression(rng, depth),
            operand(rng, depth),
            operand(rng, depth),
            expression(rng, depth),
            operand(rng, depth),
            operand(rng, depth),
            expression(rng, depth),
            expression(rng, depth)
        ),
        11 => format!("[{}, {}]", expression(rng, depth), expression(rng, depth)),
        _ => format!("{{\"name\": {}}}", expression(rng, depth)),
    }
}

/// Statements on one line, as the body of a function literal holds them.
fn body(rng: &mut Rng, depth: usize) -> String {
    let parts: Vec<String> = (0..1 + rng.below(2))
        .map(|_| statement(rng, depth))
        .collect();
    parts.join("; ")
}

fn statement(rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        return operand(rng, 0);
    }
    let less = depth - 1;
    match rng.below(12) {
        0..=3 => operand(rng, depth),
        4 => format!("print({})", expression(rng, less)),
        5 => format!("let x = {}", expression(rng, less)),
        6 => format!(
            "{}[{}] {} {}",
            operand(rng, less),
            expression(rng, less),
            rng.pick(&["=", "+=", "*="]),
            expression(rng, less)
        ),
        7 => format!("if {} {{ {} }}", expression(rng, less), body(rng, less)),
        8 => format!(
            "if {} {{ {} }} else {{ {} }}",
            expression(rng, less),
            body(rng, less),
            body(rng, less)
        ),
        9 => format!(
            "match {} {{ {} {{ {} }} else {{ {} }} }}",
            expression(rng, less),
            operand(rng, less),
            body(rng, less),
            body(rng, less)
        ),
        10 => format!("for y in [1, 2] {{ {} }}", body(rng, less)),
        _ => format!(
            "fn h(a = {}) {{ {} }}",
            expression(rng, less),
            body(rng, less)
        ),
    }
}

fn program(rng: &mut Rng) -> String {
    let mut source = String::from(
        "fn f(a) { print(\"f\"); return a }\nfn g(a) { print(\"g\"); return [f, a] }\n\
         let x = 1\nlet xs = [f, 2, [3]]\nlet m = {\"name\": g}\n",
    );
    for _ in 0..1 + rng.below(4) {
        let depth = 1 + rng.below(4);
        source.push_str(&statement(rng, depth));
        source.push('\n');
    }
    source
}

/// The syntax tree as text, without the positions, which the formatter is free
/// to change.
fn tree(source: &str) -> Result<String, String> {
    let program = miruscriptx::parse_program(source).map_err(|error| error.message)?;
    let text = format!("{program:?}");
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = ["line: ", "column: "]
        .iter()
        .filter_map(|label| rest.find(label).map(|at| at + label.len()))
        .min()
    {
        out.push_str(&rest[..at]);
        rest = rest[at..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out.push_str(rest);
    Ok(out)
}

/// What a program prints, or the words it fails with.
fn outcome(source: &str) -> Result<String, String> {
    miruscriptx::run_capture(source).map_err(|error| error.message)
}

#[test]
fn a_formatted_program_has_the_same_tree_and_the_same_result() {
    // Fixed, so a failure is reproducible. Change it to widen the search.
    const SEED: u64 = 0x5C21_9700_0002_BEEF;
    const PROGRAMS: usize = 4000;
    let mut rng = Rng(SEED);
    let mut parsed = 0;
    for _ in 0..PROGRAMS {
        let source = program(&mut rng);
        let Ok(before) = tree(&source) else {
            continue; // the random parentheses did not make a program
        };
        parsed += 1;
        let formatted = miruscriptx::format_source(&source).expect("it parsed");
        assert!(
            tree(&formatted).as_ref() == Ok(&before),
            "the tree changed for:\n{source}\nwhich became:\n{formatted}"
        );
        assert_eq!(
            outcome(&formatted),
            outcome(&source),
            "the result changed for:\n{source}\nwhich became:\n{formatted}"
        );
        assert_eq!(
            miruscriptx::format_source(&formatted).as_deref(),
            Ok(formatted.as_str()),
            "a second format changed:\n{formatted}"
        );
    }
    assert!(
        parsed > PROGRAMS / 2,
        "only {parsed} of {PROGRAMS} generated programs parsed, so this tests little"
    );
}

#[test]
fn a_choice_that_starts_a_statement_keeps_its_parentheses() {
    // At the start of a statement `if` and `match` open the statement form, and
    // nothing can follow its last brace. The second and the third line used to
    // come back as two statements each, which parse, and the call was gone.
    for source in [
        "(if true { f } else { nil })()\n",
        "(if true { [7] } else { [8] })[0]\n",
        "(if true { f } else { g })(x)\n",
        "(match 1 { 1 { f } else { nil } })(\"called\")\n",
        "(match 1 { else { 2 } }) + 1 * 2\n",
        "(if true { a } else { b }).c[0] = 1\n",
        "(if true { a } else { b })[0] += 1\n",
        "(if true { 1 } else { 2 })\n",
        "let f = fn() { (if true { f } else { g })(1); return 2 }\n",
    ] {
        assert_eq!(miruscriptx::format_source(source).as_deref(), Ok(source));
    }
    // Anywhere else the word can only mean the value form, and the parentheses
    // are dropped as they always were.
    assert_eq!(
        miruscriptx::format_source("let y = (if a { f } else { g })(x)\n").as_deref(),
        Ok("let y = if a { f } else { g }(x)\n")
    );
}

#[test]
fn a_comment_between_two_lines_survives_a_format() {
    const SEED: u64 = 0x5C21_9700_0003_BEEF;
    let mut rng = Rng(SEED);
    let mut tested = 0;
    for _ in 0..1000 {
        let Ok(program) = miruscriptx::format_source(&program(&mut rng)) else {
            continue;
        };
        tested += 1;
        let mut source = String::new();
        let mut comments = Vec::new();
        for line in program.lines() {
            if rng.below(4) == 0 {
                comments.push(format!("// comment {}", comments.len()));
                source.push_str(&format!("{}\n", comments[comments.len() - 1]));
            }
            source.push_str(line);
            source.push('\n');
        }
        let formatted = miruscriptx::format_source(&source).expect("it parsed");
        // Every one of them, in order, and nothing else is different.
        let kept: Vec<&str> = formatted
            .lines()
            .map(str::trim_start)
            .filter(|line| line.starts_with("// comment"))
            .collect();
        assert_eq!(kept, comments, "for:\n{source}\nwhich became:\n{formatted}");
        assert_eq!(tree(&formatted), tree(&program));
        assert_eq!(
            miruscriptx::format_source(&formatted).as_deref(),
            Ok(formatted.as_str()),
            "a second format changed:\n{formatted}"
        );
    }
    assert!(tested > 500, "only {tested} generated programs parsed");
}

/// An `else` with nothing in it has no line of its own in the tree. So a comment
/// above the next `else` must say which of the two it stands before.
#[test]
fn a_comment_above_an_else_does_not_go_into_an_empty_one() {
    for source in [
        "if a {\n  if b {\n    print(1)\n  } else {\n  }\n}\n// why\nelse {\n  print(2)\n}\n",
        "if a {\n  match b {\n    1 {\n    }\n    else {\n    }\n  }\n}\n// why\nelse {\n}\n",
        "match a {\n  1 {\n    if b {\n    } else {\n    }\n  }\n  // why\n  else {\n  }\n}\n",
        // The same depth, and another statement.
        "if a {\n} else {\n}\nif b {\n}\n// why\nelse {\n}\n",
        "if a {\n  if b {\n  } else {\n  }\n}\nif c {\n  if d {\n  }\n  // why\n  else {\n  }\n}\n",
        "if a {\n  if b {\n  } else {\n  }\n} else {\n  if c {\n  }\n  // why\n  else {\n  }\n  print(1)\n}\n",
        "match a {\n  1 {\n    if b {\n    } else {\n    }\n  }\n  2 {\n    if c {\n    }\n    // why\n    else {\n    }\n  }\n}\n",
    ] {
        assert_eq!(
            miruscriptx::format_source(source).as_deref(),
            Ok(source),
            "changed:\n{source}"
        );
    }
}

/// A chain of operators, calls, or keys nests to the left, one level for each
/// step, and each function starts a new count. So the tree of this program is
/// far taller than the limit on one expression.
#[test]
fn a_long_chain_in_each_of_many_nested_functions_is_formatted_and_migrated() {
    for step in [" + 1", "[0]", ".key", "(slice(a, -1))", " || 1"] {
        let source = (0..20).fold(String::from("a"), |inner, _| {
            format!("fn() {{ return {inner} }}(){}", step.repeat(4500))
        });
        let source = format!("let f = {source}\n");
        // The stack that `miru` gives itself.
        let (formatted, migration) = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn({
                let source = source.clone();
                move || {
                    (
                        miruscriptx::format_source(&source).expect("it formats"),
                        miruscriptx::migrate::migrate(&source).expect("it migrates"),
                    )
                }
            })
            .expect("the thread starts")
            .join()
            .expect("the thread ends");
        assert!(formatted == source, "{step:?} changed");
        let calls = source.matches("slice").count();
        assert_eq!(migration.notes.len(), calls, "the notes for {step:?}");
    }
}
