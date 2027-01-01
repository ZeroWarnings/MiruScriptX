//! The `miru` command line interface: run a file or start the REPL.

mod keyboard;
mod repl;
mod screen;

use std::process::ExitCode;

const USAGE: &str = "\
Usage:
  miru run <file.miru>      Run a MiruScriptX program from a file
  miru -e <program>         Evaluate a program supplied on the command line
  miru --eval <program>     Evaluate a program supplied on the command line
  miru fmt <file.miru>      Format a program and print it to standard output
  miru fmt -w <file.miru>   Format a program and rewrite the file in place
  miru migrate <file.miru>  Report what version 2.0 changes about a program
  miru migrate -w <file>    Rename what it can, and report the rest
  miru disasm <file.miru>   Show the bytecode a program compiles to
  miru                      Start the interactive REPL
  miru repl                 Start the interactive REPL
  miru --version            Print the version and exit
  miru --help               Show this help and exit";

/// The stack the interpreter runs on.
///
/// The interpreter walks its own structures by recursion. The parser descends
/// through nested source, and the compiler, the formatter, and the destructor
/// each walk the tree it built. So how deeply a program may nest is decided by
/// how much stack this program has, and the default is not the same everywhere:
/// a main thread usually gets 8 MiB, a spawned thread 2 MiB, and neither number
/// is promised.
///
/// Choosing the stack here turns that around. The limit in [`miruscriptx::
/// parser::Parser::MAX_NESTING`] is then set from a figure this program
/// controls, rather than inherited from whatever the operating system happened
/// to hand out. A language should not have a different grammar on a thread.
const STACK_SIZE: usize = 64 * 1024 * 1024;

fn main() -> ExitCode {
    match std::thread::Builder::new()
        .name("miru".to_string())
        .stack_size(STACK_SIZE)
        .spawn(dispatch)
    {
        Ok(handle) => match handle.join() {
            Ok(code) => code,
            // The thread panicked. Its message has already gone to stderr
            // through the default hook, so there is nothing to add here.
            Err(_) => ExitCode::FAILURE,
        },
        // A system that refuses to start a thread can still run a program, with
        // whatever stack the main thread has. Less room is a better answer than
        // not running at all.
        Err(_) => dispatch(),
    }
}

fn dispatch() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        None => repl::run(),
        Some((command, rest)) => match command.as_str() {
            "run" => run_file(rest),
            "-e" | "--eval" => eval_source(rest),
            "fmt" => fmt_file(rest),
            "migrate" => migrate_file(rest),
            "disasm" => disasm_file(rest),
            "repl" => {
                if rest.is_empty() {
                    repl::run()
                } else {
                    usage_error("the 'repl' command takes no arguments")
                }
            }
            "--version" | "-v" => write_out(&format!("miru {}\n", miruscriptx::VERSION)),
            "--help" | "-h" => write_out(&format!(
                "MiruScriptX {}\n\n{USAGE}\n",
                miruscriptx::VERSION
            )),
            other => usage_error(&format!("unknown command '{other}'")),
        },
    }
}

/// Write what a command produced, and give back the code for it.
///
/// `print!` stops the process with a panic when nothing reads the output. That
/// is the ordinary end of `miru fmt big.miru | head`, so it stops with no
/// message here, as it does for a program in [`report`].
fn write_out(text: &str) -> ExitCode {
    use std::io::Write;

    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::BrokenPipe {
                eprintln!("miru: cannot write the output: {err}");
            }
            ExitCode::FAILURE
        }
    }
}

/// The real file system, which only this program hands out.
///
/// The library grants nothing by default, so a program run through
/// `miruscriptx` as a crate, or in the playground, cannot touch a file unless
/// its host says so. This is that host saying so.
///
/// A relative path resolves against the working directory, which is what
/// `std::fs` already does and what every other command line tool does.
/// `import` is the exception rather than this: a module is part of the program
/// and is found beside it, while a data file is wherever the person running the
/// program is standing. Section 8 of the specification states both rules
/// together, because meeting the second one by surprise is the way to be
/// confused by it.
struct RealSystem {
    /// What the program was given, which is everything after its own path.
    arguments: Vec<String>,
}

impl miruscriptx::value::System for RealSystem {
    fn read_file(&mut self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|err| format!("cannot read '{path}': {err}"))
    }

    fn write_file(&mut self, path: &str, contents: &str) -> Result<(), String> {
        std::fs::write(path, contents).map_err(|err| format!("cannot write '{path}': {err}"))
    }

    fn file_exists(&mut self, path: &str) -> bool {
        std::path::Path::new(path).is_file()
    }

    fn arguments(&self) -> Vec<String> {
        self.arguments.clone()
    }
}

/// The clock `miru` gives a program, which `now` reads.
///
/// `SystemTime` rather than `Instant`, because a program that asks for the time
/// wants the time and not an interval from an unnamed origin. The conversion
/// cannot lose a millisecond that matters: `as i64` from the `u128` of
/// milliseconds since the epoch is exact until the year 292278994.
///
/// A clock before the epoch gives an error rather than a negative number. It
/// means the host is set to a date in the 1960s, which a program cannot do
/// anything sensible with, and saying so is better than handing back a time
/// that arithmetic will quietly turn into nonsense.
struct RealClock;

impl miruscriptx::value::Clock for RealClock {
    fn now_millis(&mut self) -> Result<i64, String> {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as i64)
            .map_err(|_| "the host's clock is set before 1970".to_string())
    }

    /// The whole thread, because the whole program is this one thread. There is
    /// nothing else waiting to run, so there is nothing to yield to.
    fn sleep_millis(&mut self, millis: u64) -> Result<(), String> {
        std::thread::sleep(std::time::Duration::from_millis(millis));
        Ok(())
    }
}

/// Everything `miru` gives a program: the file system it was asked for, plus
/// the clock, the keyboard, and the screen, which are the same for every run.
fn host(system: Box<RealSystem>) -> miruscriptx::Host {
    let (keyboard, input) = keyboard::open();
    miruscriptx::Host {
        system,
        clock: Box::new(RealClock),
        keyboard: Box::new(keyboard),
        input: Some(Box::new(input)),
        screen: Box::new(screen::RealScreen::new()),
    }
}

fn eval_source(args: &[String]) -> ExitCode {
    let Some((source, rest)) = args.split_first() else {
        return usage_error("the '-e' command needs a program");
    };
    // As with `run`, everything after the program is the program's own.
    let system = Box::new(RealSystem {
        arguments: rest.to_vec(),
    });

    match miruscriptx::run_source(source, Box::new(std::io::stdout()), host(system)) {
        // `ExitCode` rather than `std::process::exit`, so the code still
        // travels back through the join from the interpreter's own thread and
        // every destructor on the way still runs. The cast is exact: `exit`
        // refuses anything outside 0 through 255.
        Ok(code) => ExitCode::from(code as u8),
        Err(errors) => report(&errors, source),
    }
}

/// Print every error a run produced, and give back the failing code.
///
/// One error prints exactly as it always did. Several print the same way, one
/// after another, with a count at the end so the reader knows the list is
/// complete rather than cut off by their terminal. Only a syntax error can be
/// more than one: a run stops at the first thing that goes wrong.
///
/// A closed output prints nothing. `| head -1` closes it when it has its line,
/// and that is not a fault of anybody. The code still says that the program did
/// not do all its work.
fn report(errors: &[miruscriptx::MiruError], source: &str) -> ExitCode {
    if errors.iter().any(closed_output) {
        return ExitCode::FAILURE;
    }
    for error in errors {
        eprintln!("miru: {}", error.render(source));
    }
    if errors.len() > 1 {
        eprintln!("miru: {} errors", errors.len());
    }
    ExitCode::FAILURE
}

/// Whether an error says that nothing reads the output any more.
fn closed_output(error: &miruscriptx::MiruError) -> bool {
    error.output == Some(std::io::ErrorKind::BrokenPipe)
}

fn run_file(args: &[String]) -> ExitCode {
    // Everything up to the file path belongs to `miru`. Everything after it
    // belongs to the program, verbatim, including anything that looks like an
    // option: `miru run tool.miru --verbose` gives `--verbose` to `tool.miru`.
    // That is the usual convention, and without it a program could never be
    // given a flag of its own.
    //
    // Refusing an unknown option is therefore only possible before the path is
    // seen. After it there is nothing to refuse, because nothing after it is
    // addressed to `miru`.
    let mut path: Option<&str> = None;
    let mut arguments: Vec<String> = Vec::new();
    for arg in args {
        if path.is_some() {
            arguments.push(arg.clone());
            continue;
        }
        match arg.as_str() {
            // Accepted and ignored: v0.4 offered --vm to opt into the bytecode
            // engine, which is now the only one, so commands written then keep
            // working rather than failing on an unknown option.
            "--vm" => {}
            other if other.starts_with("--") => {
                return usage_error(&format!("unknown option '{other}' for 'run'"));
            }
            other => path = Some(other),
        }
    }

    let Some(path) = path else {
        return usage_error("the 'run' command needs a file path");
    };

    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("miru: cannot read '{path}': {err}");
            return ExitCode::FAILURE;
        }
    };

    let out = Box::new(std::io::stdout());
    let system = Box::new(RealSystem { arguments });
    match miruscriptx::run_source_from(&source, Some(std::path::Path::new(path)), out, host(system))
    {
        Ok(code) => ExitCode::from(code as u8),
        Err(errors) => report(&errors, &source),
    }
}

fn fmt_file(args: &[String]) -> ExitCode {
    let mut write = false;
    let mut path: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--write" | "-w" => write = true,
            other if other.starts_with('-') => {
                return usage_error(&format!("unknown option '{other}' for 'fmt'"));
            }
            other => {
                if path.is_some() {
                    return usage_error("the 'fmt' command takes a single file path");
                }
                path = Some(other);
            }
        }
    }

    let Some(path) = path else {
        return usage_error("the 'fmt' command needs a file path");
    };

    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("miru: cannot read '{path}': {err}");
            return ExitCode::FAILURE;
        }
    };

    let formatted = match miruscriptx::format_source(&source) {
        Ok(formatted) => formatted,
        Err(err) => {
            eprintln!("miru: {}", err.render(&source));
            return ExitCode::FAILURE;
        }
    };

    if write {
        // A file that is in the standard form already is left alone.
        if formatted == source {
            return ExitCode::SUCCESS;
        }
        match replace_file(path, &formatted) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("miru: cannot write '{path}': {err}");
                ExitCode::FAILURE
            }
        }
    } else {
        write_out(&formatted)
    }
}

/// Put `contents` in place of a source file, all of it or none of it.
///
/// `std::fs::write` empties the file before it writes, so a full disk leaves
/// nothing of a program that existed nowhere else. This writes a second file
/// beside the first and renames it over the original once it is complete.
///
/// The path is resolved first, so a symbolic link stays a link and the file it
/// names is the one that changes. The original is opened for writing and then
/// left alone, because a rename never asks whether the file it replaces may be
/// written, and `-w` on a read-only file has to stay an error.
fn replace_file(path: &str, contents: &str) -> std::io::Result<()> {
    let target = std::fs::canonicalize(path)?;
    let original = std::fs::OpenOptions::new().write(true).open(&target)?;
    let metadata = original.metadata()?;
    drop(original);
    // A device or a pipe has no contents to lose, and a rename would put a
    // plain file where it was.
    if !metadata.is_file() {
        return std::fs::write(&target, contents);
    }

    let directory = target.parent().unwrap_or(std::path::Path::new("."));
    let result = create_beside(directory).and_then(|(temporary, file)| {
        let replaced =
            fill(file, contents, &metadata).and_then(|()| std::fs::rename(&temporary, &target));
        if replaced.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        replaced
    });
    match result {
        // A file can be writable where no other file can take its place: the
        // directory is not writable, the file belongs to somebody else, or it
        // is mounted by itself, as in a container. Writing in place is then the
        // only way there is, and refusing would stop a command that works. A
        // full disk is neither of these errors.
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy
            ) =>
        {
            std::fs::write(&target, contents)
        }
        other => other,
    }
}

/// Create a new, empty file in `directory` under a name nothing has.
fn create_beside(
    directory: &std::path::Path,
) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // Closed to everybody else until the permissions of the original are on it,
    // so a private program is never readable on the way.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let mut attempt = 0;
    loop {
        let name = format!(".miru-{}-{attempt}.tmp", std::process::id());
        let path = directory.join(name);
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            // Left behind by a run that was killed. Never reuse it: the next
            // number is free or the one after that is.
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Write `contents` to the disk, and give the file what the original had.
fn fill(
    mut file: std::fs::File,
    contents: &str,
    original: &std::fs::Metadata,
) -> std::io::Result<()> {
    use std::io::Write;
    file.write_all(contents.as_bytes())?;
    // The owner first, because changing it can clear permission bits. Only
    // root can give a file away, and a person can give it only to a group they
    // are in. A refusal stops this: in a directory that people share, the new
    // file would belong to the wrong person, and the right one could lose it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let made = file.metadata()?;
        if (made.uid(), made.gid()) != (original.uid(), original.gid()) {
            std::os::unix::fs::fchown(&file, Some(original.uid()), Some(original.gid()))?;
        }
    }
    file.set_permissions(original.permissions())?;
    // Before the rename, so a loss of power cannot leave the new name on a file
    // whose contents never arrived.
    file.sync_all()
}

/// `miru migrate`, the off-ramp to version 2.0.
///
/// Reports by default and rewrites only with `-w`, the same way `fmt` does.
/// The report is the part that matters: a rename is something the tool can
/// finish, and the notes are the part it deliberately will not touch.
fn migrate_file(args: &[String]) -> ExitCode {
    use std::fmt::Write;

    let mut write = false;
    let mut path: Option<&str> = None;
    for arg in args {
        match arg.as_str() {
            "--write" | "-w" => write = true,
            other if other.starts_with('-') => {
                return usage_error(&format!("unknown option '{other}' for 'migrate'"));
            }
            other => {
                if path.is_some() {
                    return usage_error("the 'migrate' command takes a single file path");
                }
                path = Some(other);
            }
        }
    }

    let Some(path) = path else {
        return usage_error("the 'migrate' command needs a file path");
    };

    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("miru: cannot read '{path}': {err}");
            return ExitCode::FAILURE;
        }
    };

    let migration = match miruscriptx::migrate::migrate(&source) {
        Ok(migration) => migration,
        Err(err) => {
            eprintln!("miru: {}", err.render(&source));
            return ExitCode::FAILURE;
        }
    };

    if migration.is_empty() {
        return write_out(&format!("{path}: nothing to change for version 2.0\n"));
    }

    // Collected first, so that the whole report goes out in one place.
    let mut text = String::new();
    if !migration.renames.is_empty() {
        let count = migration.renames.len();
        if write {
            if let Err(err) = replace_file(path, &migration.source) {
                eprintln!("miru: cannot write '{path}': {err}");
                return ExitCode::FAILURE;
            }
            let _ = writeln!(text, "{path}: renamed {}", plural(count, "name", "names"));
        } else {
            let _ = writeln!(
                text,
                "{path}: {} version 2.0 reserves. Run 'miru migrate -w {path}' to rename them.",
                plural(count, "name that", "names that")
            );
        }
        for rename in &migration.renames {
            let _ = writeln!(
                text,
                "  {} -> {}   {}",
                rename.from,
                rename.to,
                lines_phrase(&rename.lines)
            );
        }
    }

    if !migration.notes.is_empty() {
        if !migration.renames.is_empty() {
            text.push('\n');
        }
        let _ = writeln!(
            text,
            "{path}: {} version 2.0 gives a different meaning. No tool can decide these.",
            plural(migration.notes.len(), "place where", "places where")
        );
        for note in &migration.notes {
            let _ = writeln!(text, "  line {}: {}", note.line, note.message);
        }
    }

    write_out(&text)
}

/// "1 name" or "3 names", with the caller supplying both spellings so the rule
/// lives in one place rather than in every message that counts something.
fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("{count} {one}")
    } else {
        format!("{count} {many}")
    }
}

/// "line 4" or "lines 4, 9, 17".
fn lines_phrase(lines: &[usize]) -> String {
    let numbers: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    if lines.len() == 1 {
        format!("line {}", numbers[0])
    } else {
        format!("lines {}", numbers.join(", "))
    }
}

fn disasm_file(args: &[String]) -> ExitCode {
    let path = match args {
        [path] if !path.starts_with('-') => path,
        [] => return usage_error("the 'disasm' command needs a file path"),
        [other] => return usage_error(&format!("unknown option '{other}' for 'disasm'")),
        _ => return usage_error("the 'disasm' command takes a single file path"),
    };

    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("miru: cannot read '{path}': {err}");
            return ExitCode::FAILURE;
        }
    };

    match miruscriptx::disassemble_source(&source) {
        Ok(listing) => write_out(&listing),
        Err(err) => {
            eprintln!("miru: {}", err.render(&source));
            ExitCode::FAILURE
        }
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("miru: {message}");
    eprintln!();
    eprintln!("{USAGE}");
    ExitCode::FAILURE
}
