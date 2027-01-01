//! Drawing on a real terminal, for `clear`, `move_to`, and the rest.
//!
//! The companion of [`crate::keyboard`]: that module is about the way in, this
//! one about the way out. Both are `miru`'s implementation of a capability the
//! language crate only declares, so a host without a terminal, such as the
//! browser playground, gets `NoScreen` and every call refuses.
//!
//! # Escapes go to standard output, not through `Output`
//!
//! `Output::write` is the program's *result*. A caller may capture it, pipe it,
//! or compare it against an expected string, and `run_capture` does exactly
//! that. Escape sequences are not a result; they are instructions to a device.
//! Writing them through `Output` would mean every golden test of a program that
//! cleared its screen asserted on control codes. So this writes to stdout
//! directly, and the two stay separable.
//!
//! # Nothing happens when standard output is not a terminal
//!
//! Redirect a game to a file and the escapes would land in the file, where they
//! are noise: `cat -v` shows `^[[2J` between the frames and nothing has been
//! cleared, because a file has no screen to clear.
//!
//! So every operation here checks first, and does nothing when there is no
//! terminal. **This is not a silent failure.** It is the same shape as
//! `RawMode::enter` returning `None`: the honest answer to "clear the screen"
//! when the output is a file is that there is no screen, and there is nothing
//! to report because the program asked for something that simply does not
//! apply. It is also what keeps a game's output comparable in a test.
//!
//! `size` is the exception and refuses, because there is no honest number to
//! give. See [`RealScreen::size`].

use miruscriptx::value::Colour;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

/// Gives back the text colour and the background, and nothing else.
///
/// Not `\x1b[0m`, which also ends bold and underline. This module did not
/// start those, so it does not end them.
const RESET_COLOUR: &str = "\x1b[39;49m";

/// Draws the cursor again.
const SHOW_CURSOR: &str = "\x1b[?25h";

/// What a signal handler writes: the two above, as one constant.
///
/// A handler cannot ask the [`RealScreen`] what it changed, so it undoes both.
/// Each one does nothing to a terminal that did not need it.
const RESTORE: &[u8] = b"\x1b[39;49m\x1b[?25h";

/// Whether the program changed the screen, which a signal handler asks.
///
/// The handler is there for the keyboard too, and a program that only read a
/// key can have a file as its output. That file must get no sequence.
static CHANGED: AtomicBool = AtomicBool::new(false);

/// Give the terminal back when a signal ends the program.
///
/// The screen and the keyboard both call this before they change a terminal. A
/// signal ends the process with no `Drop`. A program that changes nothing gets
/// no handler.
pub fn restore_on_signal() {
    static HANDLER: std::sync::Once = std::sync::Once::new();
    HANDLER.call_once(platform::restore_on_signal);
}

/// The sequence that selects a text colour.
///
/// The first eight colours and the bright eight are two separate ranges.
fn foreground(colour: Colour) -> String {
    let index = colour.index();
    let code = if index < 8 { 30 + index } else { 82 + index };
    format!("\x1b[{code}m")
}

/// The sequence that selects a background. Each code is ten above its text
/// colour.
fn background(colour: Colour) -> String {
    let index = colour.index();
    let code = if index < 8 { 40 + index } else { 92 + index };
    format!("\x1b[{code}m")
}

/// The terminal `miru` gives a program.
///
/// Holds whether the cursor was hidden and whether a colour was set, so
/// [`Drop`] can put them back.
pub struct RealScreen {
    hidden: bool,
    coloured: bool,
}

impl RealScreen {
    pub fn new() -> RealScreen {
        RealScreen {
            hidden: false,
            coloured: false,
        }
    }

    /// Send an escape sequence, or do nothing where there is no terminal.
    ///
    /// Gives whether the sequence went out. [`Drop`] undoes only what a
    /// terminal received, because a file must not get a sequence at the end
    /// either.
    ///
    /// Flushed immediately. A frame that sat in a buffer until the next newline
    /// would arrive after the thing it was supposed to precede, and a cursor
    /// moved after the text it was meant to position is a scrambled screen.
    fn escape(&mut self, sequence: &str) -> Result<bool, String> {
        if !platform::stdout_is_terminal() {
            return Ok(false);
        }
        let mut out = std::io::stdout();
        out.write_all(sequence.as_bytes())
            .and_then(|()| out.flush())
            .map(|()| true)
            .map_err(|err| format!("cannot write to the terminal: {err}"))
    }

    /// Send a sequence whose effect must not stay after the program.
    ///
    /// [`Drop`] covers each way that a program can end by itself. For a signal,
    /// the handler goes in before the sequence goes out.
    fn change(&mut self, sequence: &str) -> Result<bool, String> {
        if platform::stdout_is_terminal() {
            restore_on_signal();
            CHANGED.store(true, Ordering::SeqCst);
        }
        self.escape(sequence)
    }
}

impl Default for RealScreen {
    fn default() -> RealScreen {
        RealScreen::new()
    }
}

impl miruscriptx::value::Screen for RealScreen {
    fn clear(&mut self) -> Result<(), String> {
        // Erase everything, then home the cursor. Two sequences rather than
        // one, because clearing does not move the cursor and a program that
        // cleared without homing would draw its next frame wherever the last
        // one left off.
        self.escape("\x1b[2J\x1b[H").map(|_| ())
    }

    fn move_to(&mut self, column: i64, row: i64) -> Result<(), String> {
        // The language counts from zero and this sequence counts from one.
        // Converting here rather than asking every program to add one keeps
        // `move_to(0, 0)` meaning the top left, which is where a program that
        // indexes a grid expects it to be.
        if column < 0 || row < 0 {
            return Err(format!(
                "move_to expects a column and row that are not negative but got {column} and {row}"
            ));
        }
        self.escape(&format!("\x1b[{};{}H", row + 1, column + 1))
            .map(|_| ())
    }

    fn hide_cursor(&mut self) -> Result<(), String> {
        self.hidden = self.change("\x1b[?25l")?;
        Ok(())
    }

    fn show_cursor(&mut self) -> Result<(), String> {
        self.escape(SHOW_CURSOR)?;
        self.hidden = false;
        Ok(())
    }

    fn set_colour(&mut self, colour: Colour) -> Result<(), String> {
        self.coloured = self.change(&foreground(colour))?;
        Ok(())
    }

    fn set_background(&mut self, colour: Colour) -> Result<(), String> {
        self.coloured = self.change(&background(colour))?;
        Ok(())
    }

    fn reset_colour(&mut self) -> Result<(), String> {
        self.escape(RESET_COLOUR)?;
        self.coloured = false;
        Ok(())
    }

    /// The terminal's size, or a refusal where there is no terminal.
    ///
    /// **This is the one operation here that refuses rather than doing
    /// nothing**, and the reason is the one `NoClock` gives: 80 by 24 is a
    /// wrong answer, not an absent one, and a program handed it would go on to
    /// draw a board that does not fit. There is nothing to do quietly, because
    /// the caller wanted a number back.
    ///
    /// A game that must run under a pipe should therefore not call this. The
    /// bundled ones fix their own size for exactly that reason.
    fn size(&mut self) -> Result<(i64, i64), String> {
        platform::terminal_size()
    }
}

impl Drop for RealScreen {
    /// Put the cursor and the colours back, however the program ended.
    ///
    /// The same reasoning as `RawMode`'s `Drop`, and it matters more. A
    /// terminal left in raw mode is confusing; a terminal left with no cursor
    /// looks broken, keeps looking broken in the shell afterwards, and gives
    /// the person no clue what did it. A program can end normally, with an
    /// error, or through `exit`, and only the first is somewhere a call could
    /// have been written.
    ///
    /// A run drops its host before it gives back its errors, so the report of
    /// an error is not in the colour that the program left.
    fn drop(&mut self) {
        // Nothing to do about a failure. The program is on its way out and
        // there is nobody left to tell.
        if self.coloured {
            let _ = self.escape(RESET_COLOUR);
        }
        if self.hidden {
            let _ = self.escape(SHOW_CURSOR);
        }
    }
}

#[cfg(unix)]
mod platform {
    use nix::sys::signal::{raise, sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};

    /// Put the terminal back when one of these signals ends the program.
    ///
    /// Ctrl-C, Ctrl-\, a `kill`, and a terminal window that closes. `SIGKILL`
    /// is not here, because no program can do anything about it.
    pub fn restore_on_signal() {
        for signal in [
            Signal::SIGINT,
            Signal::SIGQUIT,
            Signal::SIGTERM,
            Signal::SIGHUP,
        ] {
            // `SA_RESETHAND` gives the signal its default action back before
            // the handler runs, which is what lets the handler raise it again.
            let action = SigAction::new(
                SigHandler::Handler(restore),
                SaFlags::SA_RESETHAND,
                SigSet::empty(),
            );
            // SAFETY: `restore` reads atomics and calls `write`, `tcgetpgrp`,
            // `getpgrp`, `tcsetattr`, and `raise`. Each one is safe in a signal
            // handler.
            let before = unsafe { sigaction(signal, &action) };
            // A program under `nohup` ignores SIGHUP, and must go on ignoring
            // it. A handler here would end a program that asked to live.
            if let Ok(before) = before {
                if matches!(before.handler(), SigHandler::SigIgn) {
                    // SAFETY: this puts back the action that was there.
                    let _ = unsafe { sigaction(signal, &before) };
                }
            }
        }
    }

    /// Put the screen and the keyboard back, then let the signal do what it
    /// does.
    ///
    /// **Raising it again matters.** A shell learns from the status that
    /// Ctrl-C ended the program, and stops a script for that reason. An
    /// ordinary exit code would let the script go on.
    extern "C" fn restore(signal: std::ffi::c_int) {
        if super::CHANGED.load(super::Ordering::SeqCst) {
            // `write` directly and not through `std::io::stdout`, which takes a
            // lock that the interrupted code can hold.
            //
            // SAFETY: file descriptor 1 is open for the life of the process.
            let stdout = unsafe { std::os::fd::BorrowedFd::borrow_raw(1) };
            let _ = nix::unistd::write(stdout, super::RESTORE);
        }
        crate::keyboard::restore_from_signal();
        if let Ok(signal) = Signal::try_from(signal) {
            let _ = raise(signal);
        }
    }

    /// Whether standard output is a terminal.
    ///
    /// `isatty` through `nix`, which is already a dependency for raw mode, so
    /// this costs no new crate.
    pub fn stdout_is_terminal() -> bool {
        use std::os::fd::AsFd;
        nix::unistd::isatty(std::io::stdout().as_fd()).unwrap_or(false)
    }

    pub fn terminal_size() -> Result<(i64, i64), String> {
        use std::os::fd::AsRawFd;

        if !stdout_is_terminal() {
            return Err("this program's output is not a terminal, so it has no size".to_string());
        }

        // TIOCGWINSZ, declared here rather than pulled from another crate.
        // `nix` exposes the ioctl macros but not this struct in the feature set
        // this project enables, and six lines is cheaper than a dependency.
        #[repr(C)]
        struct WinSize {
            rows: libc_ushort,
            columns: libc_ushort,
            x_pixels: libc_ushort,
            y_pixels: libc_ushort,
        }
        #[allow(non_camel_case_types)]
        type libc_ushort = std::ffi::c_ushort;

        // Every unix this builds for uses the same request number for
        // TIOCGWINSZ except that Linux and the BSDs encode it differently.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const TIOCGWINSZ: std::ffi::c_ulong = 0x5413;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const TIOCGWINSZ: std::ffi::c_ulong = 0x4008_7468;

        unsafe extern "C" {
            fn ioctl(fd: std::ffi::c_int, request: std::ffi::c_ulong, ...) -> std::ffi::c_int;
        }

        let mut size = WinSize {
            rows: 0,
            columns: 0,
            x_pixels: 0,
            y_pixels: 0,
        };
        // SAFETY: `size` is a live `WinSize` for the call, which is what
        // TIOCGWINSZ writes through the pointer it is given.
        let result = unsafe { ioctl(std::io::stdout().as_raw_fd(), TIOCGWINSZ, &mut size) };
        if result != 0 {
            return Err("cannot read the terminal's size".to_string());
        }
        // A terminal that reports zero is one that does not know, which is a
        // wrong answer rather than an absent one.
        if size.columns == 0 || size.rows == 0 {
            return Err("the terminal did not report a size".to_string());
        }
        Ok((i64::from(size.columns), i64::from(size.rows)))
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, SetConsoleCtrlHandler,
        CONSOLE_SCREEN_BUFFER_INFO, STD_OUTPUT_HANDLE,
    };

    /// Put the terminal back when Ctrl-C or Ctrl-Break ends the program, or
    /// when its window closes.
    pub fn restore_on_signal() {
        // SAFETY: `restore` is a function, so it lives as long as the process.
        // A failure leaves the program as it was, with no handler.
        unsafe { SetConsoleCtrlHandler(Some(restore), 1) };
    }

    /// Windows runs this on a thread of its own, so an ordinary write is safe.
    ///
    /// Zero says that the event is not dealt with, and the default handler,
    /// which ends the program, comes next.
    unsafe extern "system" fn restore(_event: u32) -> windows_sys::core::BOOL {
        use std::io::Write;
        if super::CHANGED.load(super::Ordering::SeqCst) {
            let mut out = std::io::stdout();
            let _ = out.write_all(super::RESTORE).and_then(|()| out.flush());
        }
        crate::keyboard::restore_from_signal();
        0
    }

    fn stdout_handle() -> Option<HANDLE> {
        // SAFETY: `GetStdHandle` takes a constant and returns a handle or
        // `INVALID_HANDLE_VALUE`, which is checked here.
        let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }
        Some(handle)
    }

    /// Whether standard output is a console.
    ///
    /// A console has a mode and a pipe does not, which is the same question
    /// `RawMode::enter` asks about standard input.
    pub fn stdout_is_terminal() -> bool {
        let Some(handle) = stdout_handle() else {
            return false;
        };
        let mut mode = 0u32;
        // SAFETY: `handle` is valid and `mode` is live for the call.
        unsafe { GetConsoleMode(handle, &mut mode) != 0 }
    }

    pub fn terminal_size() -> Result<(i64, i64), String> {
        if !stdout_is_terminal() {
            return Err("this program's output is not a terminal, so it has no size".to_string());
        }
        let handle = stdout_handle().ok_or("cannot reach the console")?;

        // SAFETY: zeroed is a valid starting state for this struct, and the
        // call fills it in.
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: `handle` is valid and `info` is live for the call.
        if unsafe { GetConsoleScreenBufferInfo(handle, &mut info) } == 0 {
            return Err("cannot read the console's size".to_string());
        }
        // The **window**, not the buffer. A console's buffer is usually taller
        // than the window and scrolls; a program drawing a frame wants the part
        // that is visible, or its bottom rows sit below the fold.
        let columns = i64::from(info.srWindow.Right - info.srWindow.Left + 1);
        let rows = i64::from(info.srWindow.Bottom - info.srWindow.Top + 1);
        if columns <= 0 || rows <= 0 {
            return Err("the console did not report a size".to_string());
        }
        Ok((columns, rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colour(name: &str) -> Colour {
        Colour::from_name(name).expect("a colour with this name")
    }

    /// The codes are the ones of ECMA-48, with the bright eight that each
    /// terminal added after it. The two ends of each range are here, because a
    /// range that starts at the wrong number is the likely fault.
    #[test]
    fn each_range_of_colours_starts_and_ends_at_its_code() {
        assert_eq!(foreground(colour("black")), "\x1b[30m");
        assert_eq!(foreground(colour("white")), "\x1b[37m");
        assert_eq!(foreground(colour("bright_black")), "\x1b[90m");
        assert_eq!(foreground(colour("bright_white")), "\x1b[97m");
        assert_eq!(background(colour("black")), "\x1b[40m");
        assert_eq!(background(colour("white")), "\x1b[47m");
        assert_eq!(background(colour("bright_black")), "\x1b[100m");
        assert_eq!(background(colour("bright_white")), "\x1b[107m");
    }

    /// The order of the names decides the code, so each name is checked.
    #[test]
    fn the_names_are_in_the_order_of_the_terminal() {
        let order = [
            "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
        ];
        for (index, name) in order.iter().enumerate() {
            assert_eq!(colour(name).index(), index as u8);
            assert_eq!(colour(&format!("bright_{name}")).index(), index as u8 + 8);
        }
    }
}
