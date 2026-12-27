//! Lines for whoever reads the program's console, if anybody still does
//! (`electron/src/console-output.ts`).
//!
//! The program or terminal at the other end may be gone: a pipe nobody reads any more
//! (EPIPE), a terminal that was closed (EIO). `println!` and `eprintln!` panic on a write
//! that fails, and a panic over a line nobody would have read must not take a window down.
//! What the app has to say on its console goes through here, where a failed write is dropped.

use std::fmt;
use std::io::Write;

/// One line to `stream`; whether it arrived is nobody's concern.
pub fn line_to(stream: &mut dyn Write, line: fmt::Arguments<'_>) {
    let _ = stream.write_fmt(line);
    let _ = stream.write_all(b"\n");
    let _ = stream.flush();
}

/// One line on standard error (`eprintln!` that survives a closed console).
pub fn error_line(line: fmt::Arguments<'_>) {
    line_to(&mut std::io::stderr().lock(), line);
}

/// One line on standard output (`println!` that survives a closed console).
pub fn output_line(line: fmt::Arguments<'_>) {
    line_to(&mut std::io::stdout().lock(), line);
}

/// `eprintln!` for a console that may be gone.
#[macro_export]
macro_rules! console_error {
    ($($arg:tt)*) => {
        $crate::console::error_line(::std::format_args!($($arg)*))
    };
}

/// `println!` for a console that may be gone.
#[macro_export]
macro_rules! console_output {
    ($($arg:tt)*) => {
        $crate::console::output_line(::std::format_args!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    /// tests/unit/electron/console-output.test.ts: as when the program reading the app's
    /// output through a pipe exits, and the app keeps writing to it.
    #[cfg(unix)]
    #[test]
    fn survives_a_write_to_a_pipe_nobody_reads_any_more() {
        use std::os::unix::net::UnixStream;

        let (mut ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs);
        // The write itself fails, which is what would have been a panic.
        assert!(ours.write_all(b"{}\n").is_err());
        line_to(&mut ours, format_args!("{{\"msg\":\"request completed\"}}"));
    }

    /// What a write reports once the terminal the app was started from has closed.
    #[test]
    fn ignores_a_terminal_that_went_away_too() {
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("write EIO"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("write EIO"))
            }
        }
        line_to(&mut Gone, format_args!("still here"));
    }

    #[test]
    fn writes_the_line_while_somebody_reads() {
        let mut read = Vec::new();
        line_to(&mut read, format_args!("{} window", 1));
        assert_eq!(read, b"1 window\n");
    }
}
