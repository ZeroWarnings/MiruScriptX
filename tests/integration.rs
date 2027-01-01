//! End-to-end tests that run the compiled `miru` binary on the example
//! programs and check their output and exit codes.

use std::process::Command;

fn miru() -> Command {
    Command::new(env!("CARGO_BIN_EXE_miru"))
}

fn run_example(name: &str) -> String {
    let output = miru()
        .arg("run")
        .arg(format!("examples/{name}"))
        .output()
        .expect("failed to launch the miru binary");
    assert!(
        output.status.success(),
        "running {name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("output should be valid utf-8")
}

fn run_eval(option: &str, source: &str) -> std::process::Output {
    miru()
        .arg(option)
        .arg(source)
        .output()
        .expect("failed to launch miru")
}

#[test]
fn eval_option_runs_a_program_without_a_file() {
    for option in ["-e", "--eval"] {
        let output = run_eval(option, "print(6 * 7)");
        assert!(output.status.success(), "stderr was {:?}", output.stderr);
        assert_eq!(output.stdout, b"42\n");
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn eval_option_reports_errors_without_inventing_a_file() {
    let output = run_eval("-e", "print(missing)");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("undefined variable 'missing'"),
        "stderr was {stderr}"
    );
    assert!(
        !stderr.contains(".miru"),
        "inline programs have no file: {stderr}"
    );
}

#[test]
fn eval_option_rejects_missing_program_and_imports() {
    let missing = miru().arg("-e").output().expect("failed to launch miru");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("the '-e' command needs a program"));

    let import = run_eval("-e", "import \"./module.miru\" as module");
    assert!(!import.status.success());
    assert!(String::from_utf8_lossy(&import.stderr)
        .contains("cannot import: this program was not loaded from a file"));
}

/// Write a set of `(name, source)` files into a fresh directory and run the
/// first through the binary, returning `(stdout, stderr)`.
///
/// Imports resolve against real paths, so these need real files. A directory
/// per test keeps them from colliding when the suite runs in parallel.
fn run_module_set(dir: &str, files: &[(&str, &str)]) -> (String, String) {
    let root = std::env::temp_dir().join(format!("miru_modules_{dir}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sub")).expect("create temp dir");
    for (name, source) in files {
        std::fs::write(root.join(name), source).expect("write module");
    }
    let output = miru()
        .arg("run")
        .arg(root.join(files[0].0))
        .output()
        .expect("failed to launch the miru binary");
    let _ = std::fs::remove_dir_all(&root);
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn an_import_binds_a_module_and_each_file_keeps_its_own_names() {
    // `total` is defined in both files. Before v0.8 that was impossible to
    // write, because every name shared one table.
    let (out, err) = run_module_set(
        "basic",
        &[
            (
                "main.miru",
                "import \"./math.miru\" as math\nlet total = 1\nprint(math.add(2, 3))\nprint(math.total)\nprint(total)\n",
            ),
            (
                "math.miru",
                "let total = 100\nfn add(a, b) {\n  return a + b\n}\n",
            ),
        ],
    );
    assert_eq!(err, "", "stderr was: {err}");
    assert_eq!(out, "5\n100\n1\n");
}

#[test]
fn a_module_imported_twice_runs_once() {
    // Reached through two different files, and by two spellings of one path, so
    // this checks the cache and the canonicalising together. A module with a
    // side effect running twice is the failure nobody can explain later.
    let (out, err) = run_module_set(
        "diamond",
        &[
            (
                "diamond.miru",
                "import \"./a.miru\" as a\nimport \"./b.miru\" as b\nprint(a.via + b.via)\n",
            ),
            ("a.miru", "import \"./shared.miru\" as s\nlet via = s.n\n"),
            (
                "b.miru",
                "import \"./sub/../shared.miru\" as s\nlet via = s.n\n",
            ),
            ("shared.miru", "print(\"shared ran\")\nlet n = 7\n"),
        ],
    );
    assert_eq!(err, "", "stderr was: {err}");
    assert_eq!(out, "shared ran\n14\n");
}

#[test]
fn an_import_cycle_reports_its_chain() {
    let (_, err) = run_module_set(
        "cycle",
        &[
            ("x.miru", "import \"./y.miru\" as y\nlet a = 1\n"),
            ("y.miru", "import \"./x.miru\" as x\nlet b = 2\n"),
        ],
    );
    assert!(
        err.contains("import cycle: ./y.miru -> ./x.miru -> ./y.miru"),
        "stderr was: {err}"
    );
}

#[test]
fn a_module_error_names_the_module_and_not_the_importing_file() {
    // Three deep, so the file named has to be the one the error is actually in
    // rather than the one at the top of the chain. And no caret: the position
    // belongs to c3.miru, and what the binary holds is a3.miru's text.
    let (_, err) = run_module_set(
        "nested",
        &[
            ("a3.miru", "import \"./b3.miru\" as b\n"),
            ("b3.miru", "import \"./c3.miru\" as c\n"),
            ("c3.miru", "let z = nope\n"),
        ],
    );
    assert!(
        err.contains("error (./c3.miru, line 1, column 9): undefined variable 'nope'"),
        "stderr was: {err}"
    );
    assert!(
        !err.contains('^'),
        "drew a caret on the wrong source: {err}"
    );
}

#[test]
fn a_runtime_error_inside_a_module_names_it_and_draws_no_caret() {
    // v0.8 got this right for errors raised while a module *loads*. An error
    // raised later, when a function the module defined is finally called, was
    // still reported against the importing file: the position belonged to the
    // module and the source did not, so the caret landed on whatever happened
    // to be on that line. Here that would be `let x = 1`, which is innocent.
    let (_, err) = run_module_set(
        "runtime_in_module",
        &[
            (
                "main.miru",
                "import \"./m.miru\" as m\nlet x = 1\nlet y = 2\nprint(m.boom(4))\n",
            ),
            ("m.miru", "fn boom(n) {\n  return n / 0\n}\n"),
        ],
    );
    assert!(
        err.contains("error (./m.miru, line 2, column 12): division by zero"),
        "stderr was: {err}"
    );
    assert!(
        !err.contains("let x = 1"),
        "drew a caret on the importing file: {err}"
    );
    // The trace still works across the boundary.
    assert!(
        err.contains("in boom, called from line 4"),
        "stderr was: {err}"
    );
}

#[test]
fn a_caught_error_from_a_module_knows_which_file_it_came_from() {
    let (out, err) = run_module_set(
        "caught_from_module",
        &[
            (
                "main.miru",
                "import \"./m.miru\" as m\nlet r = try m.boom(4)\nprint(r.file)\nprint(r.line)\n",
            ),
            ("m.miru", "fn boom(n) {\n  return n / 0\n}\n"),
        ],
    );
    assert_eq!(err, "", "stderr was: {err}");
    assert_eq!(out, "./m.miru\n2\n");
}

#[test]
fn shadowing_a_builtin_in_one_file_does_not_reach_into_another() {
    // The failure this replaced: `let print = 1` in main.miru wrote over the
    // builtin's slot, builtin slots are shared by every module, and so the
    // module's own `print` call raised "a int is not callable" -- pointing at
    // a line in a file that had done nothing wrong.
    let (out, err) = run_module_set(
        "shadow_builtin",
        &[
            (
                "main.miru",
                "import \"./lib.miru\" as lib\nlet print = 1\nlib.greet(\"world\")\n",
            ),
            (
                "lib.miru",
                "fn greet(name) {\n  print(\"hello \" + name)\n  return 1\n}\n",
            ),
        ],
    );
    assert_eq!(err, "", "stderr was: {err}");
    assert_eq!(out, "hello world\n");
}

#[test]
fn assigning_to_a_builtin_name_cannot_reach_into_another_file() {
    // The half `let` shadowing did not cover. A bare assignment resolved to the
    // builtin's slot, and builtin slots are shared by every module, so this
    // still broke `print` inside the imported file.
    let (_, err) = run_module_set(
        "assign_builtin",
        &[
            (
                "main.miru",
                "import \"./lib.miru\" as lib\nprint = 1\nlib.greet(\"world\")\n",
            ),
            (
                "lib.miru",
                "fn greet(name) {\n  print(\"hello \" + name)\n  return 1\n}\n",
            ),
        ],
    );
    assert!(
        err.contains("cannot assign to undefined variable 'print'"),
        "stderr was: {err}"
    );
}

#[test]
fn an_import_alias_that_is_a_builtin_name_cannot_reach_into_another_file() {
    // The third of the three ways to introduce a name, and the one v1.0 missed
    // when it fixed `let` and assignment. `resolve_imports` asked for the alias
    // slot with `slot_for`, which falls through to the builtins, so binding the
    // module wrote over the builtin's slot and every other file lost `print`.
    //
    // Section 7.6 of the specification: "A module that declares the name of a
    // builtin changes that name for itself only."
    let (out, err) = run_module_set(
        "alias_builtin",
        &[
            (
                "main.miru",
                "import \"./lib.miru\" as lib\nimport \"./m.miru\" as print\nlib.greet(\"world\")\nlib.show(print.n)\n",
            ),
            (
                "lib.miru",
                "fn greet(name) {\n  print(\"hello \" + name)\n  return 1\n}\nfn show(v) {\n  print(v)\n  return 1\n}\n",
            ),
            ("m.miru", "let n = 7\n"),
        ],
    );
    assert_eq!(err, "", "stderr was: {err}");
    // The first line is lib keeping the builtin. The second is main keeping the
    // module it asked for, which is the half a fix could break by overshooting.
    assert_eq!(out, "hello world\n7\n");
}

#[test]
fn a_missing_module_says_so_rather_than_failing_to_canonicalise() {
    let (_, err) = run_module_set("missing", &[("m.miru", "import \"./nope.miru\" as n\n")]);
    assert!(
        err.contains("cannot import './nope.miru': no such file"),
        "stderr was: {err}"
    );
}

#[test]
fn greet_example_output() {
    assert_eq!(run_example("greet.miru"), "Hello, Aiko!\nHello, Ken!\n");
}

#[test]
fn fib_example_output() {
    assert_eq!(run_example("fib.miru"), "0\n1\n1\n2\n3\n5\n8\n13\n21\n34\n");
}

#[test]
fn fizzbuzz_example_output() {
    let expected = "1\n2\nFizz\n4\nBuzz\nFizz\n7\n8\nFizz\nBuzz\n11\nFizz\n13\n14\nFizzBuzz\n";
    assert_eq!(run_example("fizzbuzz.miru"), expected);
}

#[test]
fn contacts_example_output() {
    let expected =
        "names:\n  Aiko: 555-0100\n  Ken: 555-0199\n  Mai: 555-0177\nKen is 555-0199\nentries: 3\n";
    assert_eq!(run_example("contacts.miru"), expected);
}

#[test]
fn transform_example_output() {
    let expected =
        "doubled: [2, 4, 6, 8, 10, 12]\nevens: [2, 4, 6]\nsum: 21\nsum of odd squares: 35\n";
    assert_eq!(run_example("transform.miru"), expected);
}

#[test]
fn recover_example_output() {
    // The row that fails is the second of four, and the two after it still run.
    // A program that stopped at the first failure would print one line.
    let expected = "average: 6\nskipping a row: division by zero\naverage: 15\naverage: 7\nrows handled: 3 of 4\n";
    assert_eq!(run_example("recover.miru"), expected);
}

/// The arrow-key example, driven through a pipe.
///
/// **This is the only end-to-end test `read_key` has**, and it works because
/// standard input that is not a terminal needs no raw mode: there is nothing
/// buffering a line, so the bytes are read as they are. Raw mode itself, the
/// `termios` and console calls, has no automated test on any platform.
///
/// The bytes below are what a terminal sends: `ESC [ C` for right, `ESC [ D`
/// for left. Sending them through a pipe exercises the same decoder a real
/// keypress goes through.
#[test]
fn keys_example_moves_with_the_arrow_keys() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/keys.miru")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"\x1b[C\x1b[C\x1b[Dq")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "Left and right arrows move it. q quits.\n\
         ..........#.........\n\
         ...........#........\n\
         ............#.......\n\
         ...........#........\n\
         stopped at 11\n"
    );
}

/// Life runs its generations and the glider ends where the rules put it.
///
/// No input at all, so this is the simplest end-to-end proof that `clear` and
/// `sleep` work through the real binary. The board is fixed rather than read
/// from `term_size`, which is what lets it run with its output in a pipe.
#[test]
fn life_example_walks_the_glider() {
    let output = miru()
        .arg("run")
        .arg("examples/life.miru")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to launch the miru binary");

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");

    // A glider walks one cell down and one right every four generations. After
    // twenty-four it has moved six of each, from the top left corner it started
    // in, and this is what that looks like.
    assert!(
        text.ends_with(
            "....................\n\
             ....................\n\
             ....................\n\
             ....................\n\
             ....................\n\
             ....................\n\
             ......#.............\n\
             .......##...........\n\
             ......##............\n\
             ....................\n\
             ....................\n\
             ....................\n\
             generation 23\n"
        ),
        "the last frame was:\n{}",
        text.lines().rev().take(14).collect::<Vec<_>>().join("\n")
    );
}

/// **No escape sequence reaches a pipe.**
///
/// `clear` draws on a terminal and does nothing to a file. Were it to write
/// through `Output` instead, or to skip the check, this output would be full of
/// `\x1b[2J` and every golden test of every drawing program would be too.
#[test]
fn a_drawing_example_puts_no_control_codes_in_a_pipe() {
    let output = miru()
        .arg("run")
        .arg("examples/life.miru")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to launch the miru binary");

    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");
    assert!(
        !text.contains('\x1b'),
        "an escape sequence reached the pipe"
    );
}

/// **The end of the program puts no escape sequence in a pipe either.**
///
/// The host shows the cursor again when a program that hid it ends. It did
/// that without a check, so a file got the sequence after the last line.
#[test]
fn hiding_the_cursor_puts_no_control_codes_in_a_pipe() {
    let output = run_eval("-e", "hide_cursor()\nprint(\"x\")");
    assert_eq!(output.stdout, b"x\n");
}

/// Colour puts nothing in a pipe, during the program or at its end. A wrong
/// name is an error there too, so a test that uses a pipe finds the mistake.
#[test]
fn colour_puts_no_control_codes_in_a_pipe() {
    let output = run_eval(
        "-e",
        "set_colour(\"red\")\nset_background(\"blue\")\nprint(\"x\")\nreset_colour()\nset_colour(\"red\")",
    );
    assert_eq!(output.stdout, b"x\n");
    assert!(output.status.success());

    assert!(!run_eval("-e", "set_colour(\"purple\")").status.success());
}

/// Run a program with a real terminal as its output and its errors.
///
/// Gives what the terminal received. The two streams share the terminal, so
/// the order of the bytes is the order that a person sees.
#[cfg(unix)]
fn run_on_a_terminal(source: &str) -> String {
    use std::io::Read;

    let terminal = nix::pty::openpty(None, None).expect("a pseudo terminal");
    let error_side = terminal.slave.try_clone().expect("a second handle");
    let mut child = miru()
        .arg("-e")
        .arg(source)
        .stdin(std::process::Stdio::null())
        .stdout(terminal.slave)
        .stderr(error_side)
        .spawn()
        .expect("failed to launch the miru binary");

    // The end of the program closes the terminal. Linux reports that as an
    // error and macOS as the end of the file.
    let mut seen = Vec::new();
    let mut master = std::fs::File::from(terminal.master);
    let mut buffer = [0u8; 1024];
    while let Ok(count) = master.read(&mut buffer) {
        if count == 0 {
            break;
        }
        seen.extend_from_slice(&buffer[..count]);
    }
    child.wait().expect("the program ends");
    String::from_utf8(seen).expect("utf-8")
}

/// **The terminal gets its colours back, for each way a program can end.**
///
/// For an error, the colours come back before the report, or the report is in
/// the colour that the program left.
#[cfg(unix)]
#[test]
fn the_terminal_gets_its_colours_back() {
    let draw = "set_colour(\"red\")\nset_background(\"bright_blue\")\nprint(\"hot\")\n";
    let drawn = "\x1b[31m\x1b[104mhot\r\n";
    let reset = "\x1b[39;49m";

    assert_eq!(run_on_a_terminal(draw), format!("{drawn}{reset}"));
    assert_eq!(
        run_on_a_terminal(&format!("{draw}exit(3)")),
        format!("{drawn}{reset}")
    );

    let failed = run_on_a_terminal(&format!("{draw}print(1 / 0)"));
    assert!(
        failed.starts_with(&format!("{drawn}{reset}miru: ")),
        "the terminal received {failed:?}"
    );

    // A program that already did it gets no second one.
    assert_eq!(
        run_on_a_terminal(&format!("{draw}reset_colour()")),
        format!("{drawn}{reset}")
    );
    // A program with no colour gets none at all.
    assert_eq!(run_on_a_terminal("print(\"plain\")"), "plain\r\n");
}

/// Send a signal to a program that hid the cursor and set a colour.
///
/// Gives what the terminal received, and the status. The program starts with
/// `action` for the signal, and not with what this test inherited: a shell
/// gives a background job an ignored SIGINT, and the answer would depend on
/// how somebody started the tests.
#[cfg(unix)]
fn signal_a_drawing(
    signal: nix::sys::signal::Signal,
    action: nix::sys::signal::SigHandler,
) -> (String, std::process::ExitStatus) {
    use nix::sys::signal::{kill, sigaction, SaFlags, SigAction, SigSet};
    use std::io::Read;
    use std::os::unix::process::CommandExt;

    let action = SigAction::new(action, SaFlags::empty(), SigSet::empty());
    let terminal = nix::pty::openpty(None, None).expect("a pseudo terminal");
    let mut command = miru();
    command
        .arg("-e")
        .arg("hide_cursor()\nset_colour(\"red\")\nprint(\"hot\")\nsleep(2000)")
        .stdin(std::process::Stdio::null())
        .stdout(terminal.slave);
    // SAFETY: `sigaction` is safe between the fork and the exec.
    unsafe {
        command.pre_exec(move || {
            sigaction(signal, &action)?;
            Ok(())
        });
    }
    let mut child = command.spawn().expect("failed to launch the miru binary");
    // The command holds a handle on the terminal, which would keep it open.
    drop(command);

    let mut seen = Vec::new();
    let mut master = std::fs::File::from(terminal.master);
    let mut buffer = [0u8; 1024];
    let mut sent = false;
    while let Ok(count) = master.read(&mut buffer) {
        if count == 0 {
            break;
        }
        seen.extend_from_slice(&buffer[..count]);
        if !sent && seen.ends_with(b"hot\r\n") {
            let process = nix::unistd::Pid::from_raw(child.id() as i32);
            kill(process, signal).expect("the signal goes out");
            sent = true;
        }
    }
    let status = child.wait().expect("the program ends");
    (String::from_utf8(seen).expect("utf-8"), status)
}

/// **A signal that ends the program gives the terminal back too.**
///
/// Nothing unwinds when a signal ends a process, so no `Drop` runs. The status
/// still says that the signal ended it, because a shell stops a script on
/// that.
#[cfg(unix)]
#[test]
fn a_signal_gives_the_terminal_back() {
    use nix::sys::signal::{SigHandler, Signal};
    use std::os::unix::process::ExitStatusExt;

    for signal in [
        Signal::SIGINT,
        Signal::SIGQUIT,
        Signal::SIGTERM,
        Signal::SIGHUP,
    ] {
        let (seen, status) = signal_a_drawing(signal, SigHandler::SigDfl);
        assert_eq!(
            seen, "\x1b[?25l\x1b[31mhot\r\n\x1b[39;49m\x1b[?25h",
            "after {signal}"
        );
        assert_eq!(status.signal(), Some(signal as i32), "after {signal}");
    }
}

/// A program that `nohup` started goes on after its terminal closes. The
/// handler that gives the terminal back must not take that away.
#[cfg(unix)]
#[test]
fn a_signal_that_is_ignored_stays_ignored() {
    use nix::sys::signal::{SigHandler, Signal};

    let (_, status) = signal_a_drawing(Signal::SIGHUP, SigHandler::SigIgn);
    assert!(status.success(), "the program ended with {status}");
}

/// Snake takes one key per tick, and ends when the keys run out.
///
/// Three arrow keys means three ticks, then the fourth read finds the end of
/// input and stops the game. That is `key_ready` being true at end of input;
/// were it false, this would hang rather than fail, which is why the assertion
/// below is on what was drawn rather than only on the exit code.
#[test]
fn snake_example_turns_once_per_tick() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/snake.miru")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    // Right, right, down.
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"\x1b[C\x1b[C\x1b[B")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");

    // Three ticks: two east, then one south. The head is below the body's
    // right-hand end, which is what turning down looks like.
    assert!(
        text.contains("................##....*.......\n.................#............"),
        "the snake did not turn down; the last frame was:\n{}",
        text.lines().rev().take(17).collect::<Vec<_>>().join("\n")
    );
    assert!(
        text.ends_with("game over, score 0\n"),
        "ended with: {text:?}"
    );
}

/// Quitting works, and the cursor is put back on the way out.
#[test]
fn snake_example_stops_on_q() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/snake.miru")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"q")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");
    assert!(
        text.ends_with("game over, score 0\n"),
        "ended with: {text:?}"
    );
}

/// **The one test that proves what 1.8 is for: the world moves with nobody
/// pressing anything.**
///
/// Standard input is a pipe that stays open and stays silent, which is the
/// closest a test can get to a person sitting still at a terminal. `key_ready`
/// answers false, the read is never made, and the ball keeps going.
///
/// Built on `read_key` alone this would draw its first frame and then stop dead
/// inside the read until something arrived, which is exactly the shape every
/// game had before this release.
///
/// The bound is loose on purpose. A loaded machine draws fewer frames in a
/// second, and the claim being tested is "more than one", not any particular
/// number. What matters is that it is not one.
#[test]
fn pong_keeps_moving_while_nothing_is_pressed() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/pong.miru")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");

    // Held open and silent, then closed, which ends the game.
    let mut stdin = child.stdin.take().expect("child stdin");
    std::thread::sleep(std::time::Duration::from_millis(700));
    stdin.flush().expect("flush child stdin");
    drop(stdin);

    let output = child.wait_with_output().expect("wait for miru");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");

    let frames = text
        .lines()
        .filter(|line| line.starts_with("score "))
        .count();
    assert!(
        frames > 1,
        "the ball drew {frames} frame(s) in 700ms with nothing pressed; \
         it should keep moving on its own"
    );
    assert!(
        text.ends_with("game over, score 0\n"),
        "ended with: {text:?}"
    );
}

/// Tetris turns a piece, and a quarter turn needs no trigonometry.
///
/// The seed argument makes the piece order the same on every machine, so this
/// knows the first piece is the T. Rotating maps the cell at `(x, y)` to
/// `(box - 1 - y, x)`, which turns a T pointing up into one pointing right,
/// and that is the whole of the arithmetic. The language has no `sin` and no
/// `cos`, and on a grid it needs neither.
///
/// The leading key is one the game ignores, and it is there to buy a frame.
/// The loop draws *after* it has handled a key, so the piece as it arrives is
/// never printed unless something harmless is pressed first.
///
/// Gravity is off, as it is in the line-clearing test below and for the reason
/// given there. Two keys are too few for a tick to reach this one on a pipe
/// that behaves, but "behaves" is the assumption that broke, so it does not
/// rely on it.
#[test]
fn tetris_example_turns_a_piece() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/tetris.miru")
        .arg("1")
        .arg("100000")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"x\x1b[A")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");

    // Pointing up, which is how it arrives.
    assert!(
        text.contains(
            "| . . . .[] . . . . .|\n\
             | . . .[][][] . . . .|\n"
        ),
        "the T did not arrive pointing up; the first frame was:\n{}",
        text.lines().take(4).collect::<Vec<_>>().join("\n")
    );
    // Pointing right, one quarter turn later.
    assert!(
        text.contains(
            "| . . . .[] . . . . .|\n\
             | . . . .[][] . . . .|\n\
             | . . . .[] . . . . .|\n"
        ),
        "the T did not turn; the last frame was:\n{}",
        text.lines().rev().take(21).collect::<Vec<_>>().join("\n")
    );
}

/// **A full row disappears, and the rows above it come down.**
///
/// This is the one mechanic no other example has. It exercises the array
/// concatenation 1.8 added: `sweep` keeps the rows with a gap, builds as many
/// empty rows as went away, and joins the two with `+`.
///
/// The seed fixes the piece order, exactly as `guess.miru` and `dice.miru` fix
/// theirs, and the second argument turns gravity off so only the keys move
/// anything.
///
/// **This test was removed once and is back because #53 is fixed.** Its
/// fifteen keys are thirty-seven bytes, and `read_key` fills its buffer
/// sixteen at a time, so two read boundaries land inside escape sequences.
/// Windows had no follow-up read to complete them, decoded the strays as
/// Escape, and quit the game in the middle of its input. It is deliberately
/// the longest key sequence in the suite: nothing else here crosses the
/// buffer, so nothing else would notice that regressing.
#[test]
fn tetris_example_clears_a_line() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/tetris.miru")
        .arg("1")
        .arg("100000")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    // Drop, three right and drop, two left and drop, then turn, five left,
    // and drop. The fourth piece completes the bottom row.
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b" \x1b[C\x1b[C\x1b[C \x1b[D\x1b[D \x1b[A\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D ")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");

    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("output should be valid utf-8");

    // What is left after the full row went: three rows, not four, and the
    // two cells that had been sitting on top of the cleared one have come
    // down a row.
    assert!(
        text.contains(
            "|[] . . . . . . . . .|\n\
             |[] . . . . . . . . .|\n\
             |[][][] .[] . . . . .|\n\
             +--------------------+\n"
        ),
        "the rows above the cleared one did not come down; the last frame was:\n{}",
        text.lines().rev().take(21).collect::<Vec<_>>().join("\n")
    );
    assert!(
        text.ends_with("lines 1\n"),
        "expected exactly one line cleared, ended with: {:?}",
        text.lines().last()
    );
}

/// `key_ready` through the real binary, against a real pipe.
///
/// The unit tests use a scripted keyboard, which cannot exercise `poll` on unix
/// or `PeekConsoleInputW` on windows. This is the only test that reaches the
/// platform code, so it is the one that would catch a `key_ready` which said
/// "no" forever, the shape of failure that makes every game freeze.
///
/// The loop is bounded so that a wrong answer fails the suite by giving the
/// wrong count rather than by hanging it.
///
/// **The bound is a deadline and not a number of turns, and that is a fix
/// rather than a preference.** Counting turns was racy: three turns of a busy
/// loop take microseconds, the write below is not ordered against them, and a
/// child that got there first reported nothing and failed. It passed almost
/// always and failed on Linux CI often enough to be worse than a plain
/// failure.
///
/// A deadline keeps the property the bound was there for. A `key_ready` that
/// answered "no" forever would spin for five seconds and then report nothing,
/// which fails the assertion below, it still cannot hang the suite.
#[test]
fn key_ready_reports_a_pipe_as_readable_and_the_loop_drains_it() {
    use std::io::Write;

    let program = "let seen = 0\nlet stop = false\nlet deadline = now() + 5000\n\
                   while !stop && now() < deadline {\n  \
                     while key_ready() {\n    \
                       let k = read_key()\n    \
                       if k == nil {\n      stop = true\n      break\n    }\n    \
                       seen = seen + 1\n  }\n}\n\
                   print(seen, stop)";

    let mut child = miru()
        .arg("-e")
        .arg(program)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"abcd")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");

    assert!(output.status.success());
    // Four keys, all taken in the first frame, and then the closed pipe read as
    // ready so the `nil` arrived and stopped the loop.
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "4 true\n"
    );
}

/// A closed input is *ready*, which is the property a game depends on.
///
/// Were end of input reported as "not ready", this program would run its three
/// frames and report `false`, and a real game would go round forever with no
/// way to learn that its input had gone.
#[test]
fn key_ready_is_true_at_end_of_input_rather_than_false() {
    let output = miru()
        .arg("-e")
        .arg("print(key_ready())")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to launch the miru binary");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "true\n"
    );
}

/// With nothing piped in, the loop ends at the first `nil` rather than spinning.
#[test]
fn keys_example_ends_at_end_of_input() {
    let output = miru()
        .arg("run")
        .arg("examples/keys.miru")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to launch the miru binary");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "Left and right arrows move it. q quits.\n\
         ..........#.........\n\
         stopped at 10\n"
    );
}

/// The dice example draws the same shape every run, because it seeds the
/// generator. Ten thousand rolls of two dice peak at 7, which is the point of
/// the program, so the test asserts the whole histogram rather than a total.
#[test]
fn dice_example_output() {
    let expected = "two dice, 10000 rolls\n\
         2 ##### 262\n\
         3 ########## 542\n\
         4 ################ 804\n\
         5 ###################### 1113\n\
         6 ########################### 1359\n\
         7 ################################ 1622\n\
         8 ############################ 1439\n\
         9 ###################### 1148\n\
         10 ################# 852\n\
         11 ########### 557\n\
         12 ###### 302\n";
    assert_eq!(run_example("dice.miru"), expected);
}

/// The word counter reads a file, so its test is the one that proves a path
/// resolves against the working directory. `run_example` launches the binary
/// from the repository root, which is where the example's own comment says to
/// run it from.
#[test]
fn words_example_output() {
    let expected = "different words: 23\nmost common, at 7 each:\n  the\n";
    assert_eq!(run_example("words.miru"), expected);
}

/// Run from anywhere else, it says so and stops with 1 rather than failing
/// inside `read_file` with a message about a path the reader did not write.
#[test]
fn words_example_says_where_to_run_it_from() {
    let output = miru()
        .arg("run")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/words.miru"))
        .current_dir(std::env::temp_dir())
        .output()
        .expect("failed to launch the miru binary");

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "no file at examples/words.txt\nrun this from the repository root\n"
    );
}

#[test]
fn shop_example_output() {
    let expected = "notebook x 2\npen x 5\nsubtotal: 1300\ntax: 8 percent\ntotal: 1404\n";
    assert_eq!(run_example("shop.miru"), expected);
}

#[test]
fn the_prices_module_run_on_its_own_is_an_ordinary_program() {
    // A module is not a special kind of file. It defines things and prints
    // nothing, and running it directly has to work like any other program.
    assert_eq!(run_example("prices.miru"), "");
}

#[test]
fn a_module_resolves_against_the_importing_file_not_the_working_directory() {
    // The same example, launched from a directory with no examples/ in it.
    // `import "./prices.miru"` has to mean the file beside shop.miru rather
    // than one beside the shell.
    let program = std::fs::canonicalize("examples/shop.miru").expect("the example is there");
    let output = miru()
        .arg("run")
        .arg(program)
        .current_dir(std::env::temp_dir())
        .output()
        .expect("failed to launch the miru binary");
    assert!(
        output.status.success(),
        "running from elsewhere failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("total: 1404"),
        "stdout was: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn greeter_example_reads_stdin() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/greeter.miru")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"Aiko\n")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "What is your name? Hello, Aiko!\n"
    );
}

/// The guessing game plays out the same way every time, because it seeds the
/// generator with a literal. That is the whole reason an example can use chance
/// and still be asserted against exact output.
///
/// The guesses below are a binary search for 52, which is what `seed(2026)`
/// gives for `random_int(1, 100)` in this release. A change of generator moves
/// the secret and fails this test, which is correct: the example's own comment
/// says the seed decides the game.
#[test]
fn guess_example_plays_a_seeded_game() {
    use std::io::Write;

    let mut child = miru()
        .arg("run")
        .arg("examples/guess.miru")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"50\nnope\n75\n60\n52\n")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "I am thinking of a number from 1 to 100.\n\
         Your guess: Higher.\n\
         Your guess: That is not a number.\n\
         Your guess: Lower.\n\
         Your guess: Lower.\n\
         Your guess: That is it, in 4 guesses.\n"
    );
}

/// With nothing on standard input the game says the answer and stops, rather
/// than looping forever on a `nil` it did not check for.
#[test]
fn guess_example_ends_at_end_of_input() {
    let output = miru()
        .arg("run")
        .arg("examples/guess.miru")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to launch the miru binary");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("output should be valid utf-8"),
        "I am thinking of a number from 1 to 100.\n\
         Your guess: The number was 52\n"
    );
}

#[test]
fn the_retired_vm_flag_is_still_accepted() {
    // v0.4 offered --vm to opt into the bytecode engine. It is now the only
    // engine, but a command written back then should not fail.
    let output = miru()
        .arg("run")
        .arg("--vm")
        .arg("examples/greet.miru")
        .output()
        .expect("runs");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("utf-8"),
        "Hello, Aiko!\nHello, Ken!\n"
    );
}

#[test]
fn fmt_prints_formatted_source_to_stdout() {
    let output = miru()
        .arg("fmt")
        .arg("examples/fib.miru")
        .output()
        .expect("runs");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    // Canonical spacing: the recursive call is reprinted with single spaces.
    assert!(
        stdout.contains("return fib(n - 1) + fib(n - 2)"),
        "stdout was: {stdout}"
    );
    // Printing to stdout must leave the file itself untouched.
    let on_disk = std::fs::read_to_string("examples/fib.miru").expect("read example");
    assert!(on_disk.contains("fib.miru"));
}

#[test]
fn fmt_write_rewrites_the_file_and_is_idempotent() {
    let path = std::env::temp_dir().join("miru_integration_fmt.miru");
    std::fs::write(&path, "let  x=[1,2,3]\nprint(  x )\n").expect("write temp file");

    let first = miru()
        .arg("fmt")
        .arg("-w")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(first.status.success());
    let after_first = std::fs::read_to_string(&path).expect("read back");
    assert_eq!(after_first, "let x = [1, 2, 3]\nprint(x)\n");

    // Formatting an already-formatted file changes nothing.
    let second = miru()
        .arg("fmt")
        .arg("--write")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(second.status.success());
    let after_second = std::fs::read_to_string(&path).expect("read back");
    let _ = std::fs::remove_file(&path);
    assert_eq!(after_first, after_second);
}

#[test]
fn a_program_that_holds_a_unicode_escape_runs_and_formats() {
    // The whole path for `\u{...}`, end to end: it runs, it formats, and what
    // it prints is the same before and after. The escape is a way to write a
    // character, so formatting writes the character and the spelling is not
    // what survives. The value is.
    let path = std::env::temp_dir().join("miru_integration_unicode.miru");
    std::fs::write(&path, "let e = \"\\u{1F600}\"\nprint(e)\nprint(len(e))\n").expect("write");

    let before = miru().arg("run").arg(&path).output().expect("runs");
    assert!(before.status.success());
    assert_eq!(
        String::from_utf8(before.stdout).expect("utf-8"),
        "\u{1F600}\n1\n"
    );

    let first = miru()
        .arg("fmt")
        .arg("-w")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(first.status.success());
    let after_first = std::fs::read_to_string(&path).expect("read back");
    assert!(
        after_first.contains("let e = \"\u{1F600}\""),
        "file was: {after_first}"
    );

    // Formatting again changes nothing, and running the formatted file prints
    // what the original printed.
    let second = miru()
        .arg("fmt")
        .arg("-w")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(second.status.success());
    assert_eq!(after_first, std::fs::read_to_string(&path).expect("read"));

    let after = miru().arg("run").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);
    assert!(after.status.success());
    assert_eq!(
        String::from_utf8(after.stdout).expect("utf-8"),
        "\u{1F600}\n1\n"
    );
}

#[test]
fn fmt_never_writes_a_control_character_into_the_source() {
    // The defect this closes, checked on the bytes rather than on the text.
    // `miru fmt` used to write the character itself, so a file holding one
    // came back holding a byte no editor shows and a copy and paste loses.
    let path = std::env::temp_dir().join("miru_integration_control.miru");
    std::fs::write(
        &path,
        "let bell = \"\\u{7}\"\nlet nul = \"\\0\"\nprint(len(bell) + len(nul))\n",
    )
    .expect("write temp file");

    let first = miru()
        .arg("fmt")
        .arg("-w")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(first.status.success());

    let bytes = std::fs::read(&path).expect("read back");
    let stray: Vec<u8> = bytes
        .iter()
        .copied()
        .filter(|b| (*b < 0x20 && *b != b'\n') || *b == 0x7F)
        .collect();
    assert!(
        stray.is_empty(),
        "the formatted file holds control bytes {stray:?}: {}",
        String::from_utf8_lossy(&bytes)
    );

    // Formatting again changes nothing, which says the escapes it writes are
    // ones it also reads back.
    let after_first = std::fs::read_to_string(&path).expect("read back");
    let second = miru()
        .arg("fmt")
        .arg("-w")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(second.status.success());
    assert_eq!(after_first, std::fs::read_to_string(&path).expect("read"));

    // And the program still does what it did, so nothing was lost on the way.
    let run = miru().arg("run").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);
    assert!(run.status.success());
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "2\n");
}

#[test]
fn fmt_reports_a_syntax_error_and_fails() {
    let path = std::env::temp_dir().join("miru_integration_fmt_bad.miru");
    std::fs::write(&path, "let = 1\n").expect("write temp file");
    let output = miru().arg("fmt").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8");
    assert!(stderr.contains("miru:"), "stderr was: {stderr}");
}

/// An empty directory of its own, so a test can see every file left in it.
#[cfg(unix)]
fn empty_directory(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("miru-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("the directory is made");
    path
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_leaves_the_source_file_as_it_was() {
    // A limit on the size of a file stands in for a full disk: both let the
    // write start and stop it before the end.
    let directory = empty_directory("failed-write");
    for (command, source) in [
        ("fmt", "let   x = 1\n".repeat(8000)),
        ("migrate", "let match = 1\n".repeat(8000)),
    ] {
        let path = directory.join(format!("{command}.miru"));
        std::fs::write(&path, &source).expect("the source is written");
        let output = Command::new("sh")
            .arg("-c")
            .arg("trap '' XFSZ; ulimit -f 8; exec \"$0\" \"$1\" -w \"$2\"")
            .arg(env!("CARGO_BIN_EXE_miru"))
            .arg(command)
            .arg(&path)
            .output()
            .expect("runs");
        assert!(!output.status.success(), "{command} -w says that it worked");
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.contains("cannot write"), "{errors}");
        let after = std::fs::read_to_string(&path).expect("the source is there");
        assert!(after == source, "{command} -w changed the source");
        std::fs::remove_file(&path).expect("the source is removed");
    }
    let left = std::fs::read_dir(&directory).expect("it is there").count();
    assert_eq!(left, 0, "a temporary file was left behind");
    std::fs::remove_dir(&directory).expect("the directory is removed");
}

#[cfg(unix)]
#[test]
fn fmt_write_keeps_a_symbolic_link_and_the_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let directory = empty_directory("link");
    let real = directory.join("real.miru");
    let link = directory.join("link.miru");
    std::fs::write(&real, "let   x = 1\n").expect("the source is written");
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o751)).expect("is set");
    std::os::unix::fs::symlink("real.miru", &link).expect("the link is made");

    let output = miru()
        .args(["fmt", "-w"])
        .arg(&link)
        .output()
        .expect("runs");
    assert!(output.status.success());

    let kind = std::fs::symlink_metadata(&link).expect("the link is there");
    assert!(kind.file_type().is_symlink(), "the link became a file");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "let x = 1\n");
    let mode = std::fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o751, "the permissions changed");
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
    std::fs::remove_dir_all(&directory).expect("the directory is removed");
}

/// **A file that no other file can replace is still formatted.**
///
/// A new file cannot take the place of one that may be written and not deleted,
/// and it cannot have a group that the person is not in. Either way the file
/// keeps its name, its group, and its place on the disk. Only macOS lets a
/// person without special rights make these two files.
#[cfg(target_os = "macos")]
#[test]
fn fmt_write_works_on_a_file_that_cannot_be_replaced() {
    use std::os::unix::fs::MetadataExt;

    let directory = empty_directory("irreplaceable");
    let kept = directory.join("kept.miru");
    std::fs::write(&kept, "let   x = 1\n").expect("the source is written");
    let access = |change: &str| {
        let status = Command::new("chmod")
            .args([change, "everyone deny delete"])
            .arg(&kept)
            .status();
        assert!(status.expect("chmod runs").success());
    };
    access("+a");

    // A file gets the group of the directory it is made in, and keeps it when
    // it moves. This one comes from a directory of the group `wheel`.
    let shared = directory.join("shared.miru");
    let made = std::path::PathBuf::from(format!("/tmp/miru-shared-{}.miru", std::process::id()));
    std::fs::write(&made, "let   x = 1\n").expect("the source is written");
    std::fs::rename(&made, &shared).expect("the source is moved");

    for path in [&kept, &shared] {
        let before = std::fs::metadata(path).expect("it is there");
        let output = miru().args(["fmt", "-w"]).arg(path).output().expect("runs");
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{}: {errors}", path.display());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "let x = 1\n");
        let after = std::fs::metadata(path).expect("it is there");
        assert_eq!(after.gid(), before.gid(), "{}", path.display());
        assert_eq!(after.mode(), before.mode(), "{}", path.display());
    }
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
    access("-a");
    std::fs::remove_dir_all(&directory).expect("the directory is removed");
}

#[cfg(unix)]
#[test]
fn fmt_write_still_refuses_a_file_that_is_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let directory = empty_directory("read-only");
    let path = directory.join("locked.miru");
    std::fs::write(&path, "let   x = 1\n").expect("the source is written");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).expect("is set");
    // Root writes a read-only file, so there is nothing to refuse.
    if std::fs::OpenOptions::new().write(true).open(&path).is_err() {
        let output = miru()
            .args(["fmt", "-w"])
            .arg(&path)
            .output()
            .expect("runs");
        assert!(!output.status.success());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "let   x = 1\n");
    }

    // The other way round: a file that is writable in a directory that is not.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("is set");
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o555)).expect("is set");
    let output = miru()
        .args(["fmt", "-w"])
        .arg(&path)
        .output()
        .expect("runs");
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).expect("is set");
    assert!(output.status.success());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "let x = 1\n");
    std::fs::remove_dir_all(&directory).expect("the directory is removed");
}

#[test]
fn migrate_reports_without_touching_the_file() {
    let path = std::env::temp_dir().join("miru_integration_migrate_report.miru");
    let source = "let match = 1\nprint(match)\n";
    std::fs::write(&path, source).expect("write temp file");

    let output = miru().arg("migrate").arg(&path).output().expect("runs");
    let on_disk = std::fs::read_to_string(&path).expect("read back");
    let _ = std::fs::remove_file(&path);

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("match -> match_"), "stdout was: {stdout}");
    assert!(stdout.contains("lines 1, 2"), "stdout was: {stdout}");
    // Reporting must never write. `-w` is the whole difference.
    assert_eq!(on_disk, source);
}

#[test]
fn migrate_write_renames_and_the_program_still_runs() {
    let path = std::env::temp_dir().join("miru_integration_migrate_write.miru");
    std::fs::write(
        &path,
        "let match = [1, 2]\nlet loop = 3\nprint(f\"{match} {loop}\")\n",
    )
    .expect("write temp file");

    let migrate = miru()
        .arg("migrate")
        .arg("-w")
        .arg(&path)
        .output()
        .expect("runs");
    assert!(migrate.status.success());

    let after = std::fs::read_to_string(&path).expect("read back");
    assert_eq!(
        after,
        "let match_ = [1, 2]\nlet loop_ = 3\nprint(f\"{match_} {loop_}\")\n"
    );

    let run = miru().arg("run").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);
    assert!(run.status.success());
    assert_eq!(
        String::from_utf8(run.stdout).expect("utf-8"),
        "[1, 2] 3\n",
        "the migrated program does not do what the original did"
    );
}

#[test]
fn migrate_says_so_when_a_program_needs_nothing() {
    let output = miru()
        .arg("migrate")
        .arg("examples/fib.miru")
        .output()
        .expect("runs");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("nothing to change"), "stdout was: {stdout}");
}

#[test]
fn migrate_leaves_every_example_running_exactly_as_it_did() {
    // The corpus that matters. A synthetic test proves the tool does what it
    // was written to do; this proves it does nothing to programs that were
    // already fine, over every program this project ships. The games read the
    // keyboard, so only the ones that run to completion on their own are run.
    let quiet = ["fib.miru", "greet.miru", "keys.miru", "life.miru"];
    let mut checked = 0;
    for entry in std::fs::read_dir("examples").expect("read the examples directory") {
        let source_path = entry.expect("an entry").path();
        if source_path.extension().and_then(|e| e.to_str()) != Some("miru") {
            continue;
        }
        let name = source_path
            .file_name()
            .and_then(|n| n.to_str())
            .expect("a name")
            .to_string();

        let copy = std::env::temp_dir().join(format!("miru_migrated_{name}"));
        std::fs::copy(&source_path, &copy).expect("copy the example");
        let migrate = miru()
            .arg("migrate")
            .arg("-w")
            .arg(&copy)
            .output()
            .expect("runs");
        assert!(
            migrate.status.success(),
            "migrate failed on {name}: {}",
            String::from_utf8_lossy(&migrate.stderr)
        );

        // Whatever it reported, the file it leaves behind has to be a program.
        let parses = miru().arg("disasm").arg(&copy).output().expect("runs");
        assert!(
            parses.status.success(),
            "the migrated {name} no longer compiles: {}",
            String::from_utf8_lossy(&parses.stderr)
        );

        if quiet.contains(&name.as_str()) {
            let before = miru().arg("run").arg(&source_path).output().expect("runs");
            let after = miru().arg("run").arg(&copy).output().expect("runs");
            assert_eq!(
                before.stdout, after.stdout,
                "{name} prints something different after migrating"
            );
        }

        let _ = std::fs::remove_file(&copy);
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} examples were checked");
}

#[test]
fn disasm_prints_bytecode_for_a_program() {
    let output = miru()
        .arg("disasm")
        .arg("examples/greet.miru")
        .output()
        .expect("runs");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");

    // The top-level script, then each function nested inside it.
    assert!(stdout.contains("== script =="), "stdout was:\n{stdout}");
    assert!(stdout.contains("== fn greet =="), "stdout was:\n{stdout}");
    // Instructions carry the source line they came from.
    assert!(stdout.contains("CLOSURE"), "stdout was:\n{stdout}");
    assert!(stdout.contains("GET_LOCAL"), "stdout was:\n{stdout}");
    // A constant shows the value it holds, not just its index.
    assert!(stdout.contains("(\"Hello, \")"), "stdout was:\n{stdout}");
}

#[test]
fn disasm_reports_a_syntax_error_and_fails() {
    let path = std::env::temp_dir().join("miru_integration_disasm_bad.miru");
    std::fs::write(&path, "let = 1\n").expect("write temp file");
    let output = miru().arg("disasm").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8");
    assert!(stderr.contains("miru:"), "stderr was: {stderr}");
}

#[test]
fn version_flag_prints_version() {
    let output = miru().arg("--version").output().expect("runs");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.starts_with("miru "));
}

#[test]
fn missing_file_fails_with_nonzero_exit() {
    let output = miru()
        .arg("run")
        .arg("examples/does_not_exist.miru")
        .output()
        .expect("runs");
    assert!(!output.status.success());
}

/// A file with four separate mistakes reports four errors in one run, which is
/// the whole point of issue #10: fixing them takes one run rather than four.
///
/// The exit code is still 1, and the program still does not run: recovery is
/// for the report, not for carrying on with a tree that has holes in it.
#[test]
fn every_syntax_error_in_a_file_is_reported() {
    let dir = std::env::temp_dir().join("miru-many-errors-test");
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    let path = dir.join("broken.miru");
    std::fs::write(
        &path,
        "let = 1\nlet ok = 2\nlet y = 3 +\nlet fine = 4\nprint(ok]\nlet last = 5\nfn = 9\n",
    )
    .expect("write the program");

    let output = miru()
        .arg("run")
        .arg(&path)
        .output()
        .expect("failed to launch miru");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr.matches("miru: error").count(),
        4,
        "stderr was:\n{stderr}"
    );
    // Each keeps its own source line and caret, which section 2.5 of the
    // guarantee promises for the shape of a report.
    assert!(stderr.contains("    let = 1\n"), "stderr was:\n{stderr}");
    assert!(stderr.contains('^'), "stderr was:\n{stderr}");
    // And a count, so the reader knows the list is complete rather than cut
    // off by their terminal.
    assert!(stderr.contains("miru: 4 errors"), "stderr was:\n{stderr}");
    // Nothing ran.
    assert!(output.stdout.is_empty(), "the program should not have run");
    std::fs::remove_dir_all(&dir).ok();
}

/// One mistake still reports exactly one error, with no count line. The common
/// case must not get noisier to make the rare one better.
#[test]
fn one_syntax_error_still_reports_one() {
    let output = run_eval("-e", "let = 1");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.matches("miru: error").count(), 1);
    assert!(!stderr.contains("errors"), "stderr was:\n{stderr}");
}

#[test]
fn runtime_error_reports_line_and_fails() {
    let path = std::env::temp_dir().join("miru_integration_bad.miru");
    std::fs::write(&path, "let a = 1\nprint(b)\n").expect("write temp file");
    let output = miru().arg("run").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8");
    assert!(stderr.contains("line 2"), "stderr was: {stderr}");
    assert!(
        stderr.contains("undefined variable 'b'"),
        "stderr was: {stderr}"
    );
}

#[test]
fn a_runtime_error_underlines_the_token_it_blames() {
    let path = std::env::temp_dir().join("miru_integration_underline.miru");
    std::fs::write(&path, "let total = 1\nprint(missing)\n").expect("write temp file");
    let output = miru().arg("run").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8");
    // Seven carets for `missing`, indented to sit underneath it. Asserting the
    // source line and the underline together is what would catch an underline
    // of the right width in the wrong place, which checking only the run of
    // carets would let through.
    assert!(
        stderr.contains("\n    print(missing)\n          ^^^^^^^\n"),
        "stderr was:\n{stderr}"
    );
}

#[test]
fn a_runtime_error_prints_the_call_path() {
    let path = std::env::temp_dir().join("miru_integration_trace.miru");
    std::fs::write(
        &path,
        "fn add(a) {\n  return a + 1\n}\nfn total() {\n  return add(nil)\n}\ntotal()\n",
    )
    .expect("write temp file");
    let output = miru().arg("run").arg(&path).output().expect("runs");
    let _ = std::fs::remove_file(&path);

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8");
    // The caret still marks where it broke.
    assert!(
        stderr.contains("line 2, column 12"),
        "stderr was:\n{stderr}"
    );
    // And the trace says how it was reached, innermost first.
    let add = stderr
        .find("in add, called from line 5")
        .unwrap_or_else(|| panic!("no add frame in:\n{stderr}"));
    let total = stderr
        .find("in total, called from line 7")
        .unwrap_or_else(|| panic!("no total frame in:\n{stderr}"));
    assert!(add < total, "frames out of order in:\n{stderr}");
}

/// A directory of its own, so a test that writes cannot disturb another.
fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("miru-files-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the temporary directory is creatable");
    dir
}

/// Reading and writing work through the binary, which is the only thing that
/// grants a file system.
///
/// These belong here rather than in `tests/golden.rs` because a golden test
/// runs through `eval_source`, which deliberately grants nothing. That split is
/// the design: golden tests pin the refusal, and these pin the real thing.
#[test]
fn a_program_reads_and_writes_files() {
    let dir = scratch("roundtrip");
    let data = dir.join("data.txt");
    std::fs::write(&data, "hello from a file\n").expect("writable");

    let program = dir.join("prog.miru");
    std::fs::write(
        &program,
        "let text = read_file(\"data.txt\")\n\
         print(trim(text))\n\
         write_file(\"out.txt\", upper(trim(text)))\n\
         print(read_file(\"out.txt\"))\n\
         print(file_exists(\"out.txt\"))\n\
         print(file_exists(\"absent.txt\"))\n",
    )
    .expect("writable");

    // Run from inside the directory, because a relative path resolves against
    // the working directory. That is the rule this test exists to pin.
    let output = miru()
        .arg("run")
        .arg("prog.miru")
        .current_dir(&dir)
        .output()
        .expect("failed to launch miru");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr was: {err}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "hello from a file\nHELLO FROM A FILE\ntrue\nfalse\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A path resolves against the working directory, not against the script.
///
/// This is the one rule that differs from `import`, so it gets a test of its
/// own rather than riding along inside another. The script sits in one
/// directory and the data in another, and the program finds the data only if
/// the working directory is what counts.
#[test]
fn a_file_path_resolves_against_the_working_directory_not_the_script() {
    let dir = scratch("cwd");
    let scripts = dir.join("scripts");
    std::fs::create_dir_all(&scripts).expect("creatable");

    // The data sits beside nothing: it is in `dir`, and the script is in
    // `dir/scripts`. A script-relative rule would look in `dir/scripts` and
    // fail.
    std::fs::write(dir.join("data.txt"), "found").expect("writable");
    std::fs::write(
        scripts.join("tool.miru"),
        "print(read_file(\"data.txt\"))\n",
    )
    .expect("writable");

    let output = miru()
        .arg("run")
        .arg("scripts/tool.miru")
        .current_dir(&dir)
        .output()
        .expect("failed to launch miru");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr was: {err}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "found\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A missing file is an ordinary error: it names the path, points a caret at
/// the call, and `try` can catch it.
#[test]
fn reading_a_missing_file_is_a_catchable_error() {
    let output = run_eval("-e", "print(read_file(\"definitely-not-here.txt\"))");
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("cannot read 'definitely-not-here.txt'"),
        "stderr was: {err}"
    );
    assert!(err.contains('^'), "the caret is missing: {err}");

    let caught = run_eval(
        "-e",
        "let r = try read_file(\"definitely-not-here.txt\")\nprint(is_error(r))",
    );
    assert!(caught.status.success());
    assert_eq!(caught.stdout, b"true\n");
}

/// Everything after the file path belongs to the program.
#[test]
fn a_program_sees_the_arguments_it_was_given() {
    let dir = scratch("args");
    std::fs::write(
        dir.join("tool.miru"),
        "let a = args()\nprint(len(a))\nprint(join(a, \"|\"))\n",
    )
    .expect("writable");

    let output = miru()
        .arg("run")
        .arg("tool.miru")
        // The second of these looks like an option. It is not one: it is after
        // the path, so it belongs to the program, and `miru` must not try to
        // interpret it.
        .args(["alpha", "--verbose", "beta"])
        .current_dir(&dir)
        .output()
        .expect("failed to launch miru");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr was: {err}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "3\nalpha|--verbose|beta\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_given_no_arguments_sees_an_empty_array() {
    let output = run_eval("-e", "print(len(args()))");
    assert!(output.status.success(), "stderr was {:?}", output.stderr);
    assert_eq!(output.stdout, b"0\n");
}

#[test]
fn the_eval_option_passes_its_trailing_arguments_to_the_program() {
    let output = miru()
        .arg("-e")
        .arg("print(join(args(), \",\"))")
        .args(["one", "two"])
        .output()
        .expect("failed to launch miru");
    assert!(output.status.success(), "stderr was {:?}", output.stderr);
    assert_eq!(output.stdout, b"one,two\n");
}

/// An option before the path is still `miru`'s, and an unknown one is refused.
#[test]
fn an_unknown_option_before_the_path_is_still_refused() {
    let output = miru()
        .arg("run")
        .arg("--nonsense")
        .arg("whatever.miru")
        .output()
        .expect("failed to launch miru");
    assert!(!output.status.success());
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("unknown option '--nonsense'"), "stderr: {err}");
}

/// An exit code is a property of the process, so these need the real binary.
/// `run_capture` cannot see one and neither can a golden test.
#[test]
fn exit_sets_the_process_exit_code() {
    for code in [0, 1, 2, 42, 255] {
        let output = run_eval("-e", &format!("exit({code})"));
        assert_eq!(
            output.status.code(),
            Some(code),
            "exit({code}) gave {:?}",
            output.status
        );
    }
}

/// A program that never asks still ends with 0, and one that fails still ends
/// with 1. Those two were the whole set before `exit` existed, and the
/// guarantee says they keep their meanings.
#[test]
fn the_two_original_exit_codes_still_mean_what_they_meant() {
    assert_eq!(run_eval("-e", "print(1)").status.code(), Some(0));
    assert_eq!(run_eval("-e", "undefined_name").status.code(), Some(1));
}

/// Stopping must not throw away what the program already said.
///
/// An exit leaves the dispatch loop as an error, and the error path did not
/// flush before this release, so a program that printed and then exited lost
/// its output. That is the same defect 1.1 fixed for an abort.
#[test]
fn output_survives_an_exit() {
    let output = run_eval("-e", "print(\"kept\")\nexit(3)");
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "kept\n");
}

/// The two streams are two streams, checked where it actually matters: at the
/// file descriptors a shell would redirect.
#[test]
fn eprint_goes_to_standard_error_and_print_to_standard_output() {
    let output = run_eval("-e", "print(\"result\")\neprint(\"diagnostic\")");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "result\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "diagnostic\n");
}

/// `miru run` carries a code the same way `miru -e` does. Two entry points,
/// one behaviour, and nothing in between them that could differ.
#[test]
fn a_file_carries_an_exit_code_too() {
    let dir = std::env::temp_dir().join("miru-exit-code-test");
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    let path = dir.join("stop.miru");
    std::fs::write(&path, "print(\"working\")\nexit(9)\n").expect("write the program");

    let output = miru()
        .arg("run")
        .arg(&path)
        .output()
        .expect("failed to launch miru");

    assert_eq!(output.status.code(), Some(9));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "working\n");
    std::fs::remove_dir_all(&dir).ok();
}

/// `miru` gives a program a clock, so `now` answers rather than refusing.
///
/// The bound is the only assertion a test of a real clock can make. It is the
/// millisecond value of 2025-06-15, which is before this test was written and
/// after every machine that could plausibly run it was built, so the test says
/// the number came from a clock and not from a zero.
#[test]
fn the_binary_gives_a_program_a_clock() {
    let output = run_eval("-e", "print(now() > 1750000000000)");
    assert!(output.status.success(), "stderr was {:?}", output.stderr);
    assert_eq!(output.stdout, b"true\n");
}

/// The clock is a whole capability rather than one builtin, so the two entry
/// points that run a program both supply it. A `run` that had no clock would be
/// a difference between `miru run` and `miru -e` that nothing else has.
#[test]
fn running_a_file_gives_a_clock_too() {
    let dir = std::env::temp_dir().join("miru-clock-test");
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    let path = dir.join("when.miru");
    std::fs::write(&path, "print(type(now()))\n").expect("write the program");

    let output = miru()
        .arg("run")
        .arg(&path)
        .output()
        .expect("failed to launch miru");

    assert!(output.status.success(), "stderr was {:?}", output.stderr);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "int\n");
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn a_part_of_the_install_script_does_not_run() {
    use std::io::Write;
    use std::process::Stdio;

    // `curl ... | sh` gives the shell a part when the connection breaks. The
    // shell only reads here (`-n`), so nothing is installed if this fails.
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/install.sh");
    let script = std::fs::read_to_string(script).expect("the script is in the repository");
    let accepts = |part: &str| {
        let mut child = Command::new("sh")
            .arg("-n")
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("runs");
        // A shell that has seen enough closes the pipe, which is not a failure.
        let _ = child
            .stdin
            .take()
            .expect("it is a pipe")
            .write_all(part.as_bytes());
        child.wait().expect("ends").success()
    };
    assert!(accepts(&script), "the whole script is not correct");

    // The comments at the top do nothing, and the steps start with the first
    // line that is not one of them.
    let steps = script
        .split_inclusive('\n')
        .take_while(|line| line.starts_with('#') || line.trim().is_empty())
        .map(str::len)
        .sum::<usize>();
    let cuts = script[steps..]
        .match_indices('\n')
        .map(|(at, _)| steps + at)
        .filter(|at| at + 1 < script.len());
    let mut tested = 0;
    for cut in cuts {
        tested += 1;
        assert!(
            !accepts(&script[..cut]),
            "the script is accepted when it ends after:\n{}",
            &script[script[..cut].rfind('\n').unwrap_or(0)..cut]
        );
    }
    assert!(tested > 50, "only {tested} places to cut were found");
}

/// Run `miru` with a standard output that nothing reads, as `| head -1` leaves
/// it once `head` has what it wants.
///
/// The program gets ten seconds. One that does not see the closed output can
/// have no end, and the test must fail then and not wait.
#[cfg(unix)]
fn run_into_a_closed_pipe(args: &[&str]) -> std::process::Output {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use std::process::Stdio;

    // Not a pipe whose reader is dropped. On macOS, a program that another
    // test starts at that moment can hold a copy of the reader, and the pipe
    // is then still open. A shutdown closes the socket for each copy.
    let (_reader, writer) = UnixStream::pair().expect("a pair of sockets");
    writer
        .shutdown(std::net::Shutdown::Write)
        .expect("the output closes");
    let mut child = miru()
        .args(args)
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().expect("the status").is_none() {
        if std::time::Instant::now() > end {
            child.kill().expect("the program stops");
            child.wait().expect("the program ends");
            panic!("{args:?} did not stop when its output closed");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    child.wait_with_output().expect("the output")
}

/// **A program stops when nothing reads its output any more.**
///
/// There is no message, because the person who closed the pipe did it on
/// purpose. The code is not zero, because the program did not do all its work.
#[cfg(unix)]
#[test]
fn a_program_stops_when_its_output_closes() {
    for source in [
        "while true { print(1) }",
        // `try` cannot hide it, or this loop would have no end either.
        "while true { let r = try print(1) }",
        // `exit(0)` comes after work that nobody received.
        "print(1)\nexit(0)",
        // The text of `input` is output too. It has no newline, so only the
        // last flush can find the fault.
        "input(\"name: \")",
    ] {
        let output = run_into_a_closed_pipe(&["-e", source]);
        assert_eq!(output.status.code(), Some(1), "for {source:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "",
            "for {source:?}"
        );
    }
}

/// The commands that only write text stop the same way a program does.
#[cfg(unix)]
#[test]
fn a_command_stops_quietly_when_its_output_closes() {
    for args in [
        &["--help"][..],
        &["--version"],
        &["fmt", "examples/fib.miru"],
        &["disasm", "examples/fib.miru"],
        &["migrate", "examples/fib.miru"],
        &["repl"],
    ] {
        let output = run_into_a_closed_pipe(args);
        assert_eq!(output.status.code(), Some(1), "for {args:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "for {args:?}");
    }
}

/// Run a session on these lines, with nowhere to keep a history.
fn run_session(lines: &str) -> std::process::Output {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = miru()
        .arg("repl")
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(lines.as_bytes())
        .expect("write to child stdin");
    child.wait_with_output().expect("wait for miru")
}

/// `exit` in a session means the same as in a program.
#[test]
fn exit_ends_a_session_with_its_code() {
    for (source, code) in [
        ("exit(3)", 3),
        ("exit(0)", 0),
        ("fn stop() { let r = try exit(4) }\nstop()", 4),
    ] {
        let output = run_session(&format!("print(\"before\")\n{source}\nprint(\"after\")\n"));
        let out = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(code), "for {source:?}");
        assert!(out.ends_with("before\n"), "the session wrote {out:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    }
}

/// A call that was refused stopped nothing, so the session goes on.
#[test]
fn a_session_goes_on_after_an_exit_that_was_refused() {
    let output = run_session("exit(256)\nprint(\"after\")\n");
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).ends_with("after\n"));
}

/// Run a program with `keys` in a pipe that stays open, as a terminal does.
///
/// A closed pipe is always ready, so a program that lost the rest of its keys
/// would still read on, and the test would not see the loss.
fn run_with_keys(source: &str, keys: &[u8]) -> String {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = miru()
        .args(["-e", source])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    let mut input = child.stdin.take().expect("child stdin");
    input.write_all(keys).expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");
    drop(input);
    String::from_utf8(output.stdout).expect("utf-8")
}

/// **Each key of a burst arrives, one time and in order.**
///
/// A person who holds an arrow key sends this, and so does a slow program that
/// gets to its keys late. A key that is cut in two reads as Escape, which most
/// games take to mean quit.
#[test]
fn keys_that_arrive_together_are_all_read() {
    let count = "let first = read_key()\nlet n = 1\nlet same = true\n\
                 while key_ready() {\n  same = same && read_key() == first\n  n = n + 1\n}\n\
                 print(first, n, same)";
    assert_eq!(run_with_keys(count, &b"a".repeat(26)), "a 26 true\n");
    assert_eq!(
        run_with_keys(count, &b"\x1b[A".repeat(1000)),
        "up 1000 true\n"
    );
}

/// Keys and lines come from one stream, so a program can read both and lose
/// nothing between them.
#[test]
fn a_program_can_read_keys_and_lines() {
    assert_eq!(
        run_with_keys(
            "print(read_key())\nprint(input())\nprint(input())\nprint(key_ready(), read_key())",
            b"yhello\r\nw\xc3\xb6rld\nx"
        ),
        "y\nhello\nwörld\ntrue x\n"
    );
}

/// What is left in front of the end of the input is a line. After it, there is
/// nothing.
#[test]
fn a_line_after_a_key_can_end_with_the_input() {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = miru()
        .args(["-e", "print(read_key())\nprint(input())\nprint(input())"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to launch the miru binary");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(b"yhello")
        .expect("write to child stdin");
    let output = child.wait_with_output().expect("wait for miru");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "y\nhello\nnil\n");
}

/// Start a program with a real terminal as its input and its output.
#[cfg(unix)]
fn start_on_a_terminal(source: &str) -> (std::process::Child, std::fs::File) {
    let terminal = nix::pty::openpty(None, None).expect("a pseudo terminal");
    let input = terminal.slave.try_clone().expect("a second handle");
    let child = miru()
        .args(["-e", source])
        .stdin(input)
        .stdout(terminal.slave)
        .spawn()
        .expect("failed to launch the miru binary");
    (child, std::fs::File::from(terminal.master))
}

/// Read from a terminal until it shows `text`, or until the program ends.
#[cfg(unix)]
fn read_until(terminal: &mut std::fs::File, text: &str) -> String {
    use std::io::Read;

    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(text.as_bytes()) && terminal.read(&mut byte).is_ok_and(|n| n == 1) {
        seen.push(byte[0]);
    }
    String::from_utf8(seen).expect("utf-8")
}

/// **A prompt is there before the person answers it.**
///
/// A prompt does not end its line, and standard output holds a line until it
/// ends. So the terminal showed the question only after the answer.
#[cfg(unix)]
#[test]
fn a_prompt_shows_before_the_line_is_typed() {
    use std::io::Write;

    let (mut child, mut terminal) =
        start_on_a_terminal("let name = input(\"Name: \")\nprint(\"hello\", name)");
    let mut waits = [nix::poll::PollFd::new(
        std::os::fd::AsFd::as_fd(&terminal),
        nix::poll::PollFlags::POLLIN,
    )];
    // Long enough for a slow machine, and nothing waits for it when it passes.
    let shown = nix::poll::poll(&mut waits, 10_000u16).expect("the terminal answers");
    terminal.write_all(b"Ada\n").expect("the line goes out");
    let seen = read_until(&mut terminal, "hello Ada\r\n");
    assert!(child.wait().expect("the program ends").success());
    assert_eq!(shown, 1, "nothing was shown before the answer");
    assert!(seen.starts_with("Name: "), "the terminal showed {seen:?}");
}

/// **`input` after `read_key` shows what the person types.**
///
/// `read_key` turns that off, and with it the backspace key. A line needs both.
/// The key after the line needs them off again.
#[cfg(unix)]
#[test]
fn a_line_after_a_key_is_typed_as_any_other_line() {
    use std::io::Write;

    let (mut child, mut terminal) = start_on_a_terminal(
        "print(\"key\")\nread_key()\nprint(\"line\")\nprint(\"got\", input())\nread_key()\nprint(\"end\")",
    );
    read_until(&mut terminal, "key\r\n");
    terminal.write_all(b"k").expect("the key goes out");
    read_until(&mut terminal, "line\r\n");
    terminal
        .write_all(b"hellp\x7fo\n")
        .expect("the line goes out");
    let seen = read_until(&mut terminal, "got hello\r\n");
    assert!(seen.starts_with("hellp"), "the terminal showed {seen:?}");
    assert!(
        seen.ends_with("got hello\r\n"),
        "the terminal showed {seen:?}"
    );
    // One key, and no Enter behind it.
    terminal.write_all(b"q").expect("the key goes out");
    assert!(read_until(&mut terminal, "end\r\n").ends_with("end\r\n"));
    assert!(child.wait().expect("the program ends").success());
}

/// **A signal that ends a program which waits for a key gives the line back.**
///
/// A shell on a terminal that `read_key` changed shows nothing of what a person
/// types. The output here is a pipe, so the program never touched the screen,
/// and nothing that belongs on a screen may go into the pipe.
#[cfg(unix)]
#[test]
fn a_signal_during_a_key_gives_the_terminal_back() {
    use nix::sys::signal::{kill, sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};
    use nix::sys::termios::{tcgetattr, LocalFlags};
    use std::io::Read;
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    let changed = LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG;
    for signal in [
        Signal::SIGINT,
        Signal::SIGQUIT,
        Signal::SIGTERM,
        Signal::SIGHUP,
    ] {
        let terminal = nix::pty::openpty(None, None).expect("a pseudo terminal");
        let mut command = miru();
        command
            .args(["-e", "key_ready()\nprint(\"ready\")\nread_key()"])
            .stdin(terminal.slave.try_clone().expect("a second handle"))
            .stdout(std::process::Stdio::piped());
        let action = SigAction::new(SigHandler::SigDfl, SaFlags::empty(), SigSet::empty());
        // SAFETY: `sigaction` is safe between the fork and the exec.
        unsafe {
            command.pre_exec(move || {
                sigaction(signal, &action)?;
                Ok(())
            });
        }
        let mut child = command.spawn().expect("failed to launch the miru binary");
        let mut output = child.stdout.take().expect("child stdout");
        let mut seen = [0u8; 6];
        output.read_exact(&mut seen).expect("the program starts");

        let flags = |when: &str| tcgetattr(&terminal.slave).expect(when).local_flags;
        assert!(
            !flags("while it waits").intersects(changed),
            "the program did not change the terminal"
        );
        kill(nix::unistd::Pid::from_raw(child.id() as i32), signal).expect("the signal goes out");
        let status = child.wait().expect("the program ends");
        let mut rest = Vec::new();
        output.read_to_end(&mut rest).expect("the rest");

        assert_eq!(status.signal(), Some(signal as i32), "after {signal}");
        assert!(
            flags("after it ends").contains(changed),
            "after {signal} the terminal still has {:?}",
            flags("after it ends")
        );
        assert_eq!(rest, b"", "after {signal}");
    }
}
