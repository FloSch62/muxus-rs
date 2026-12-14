//! Lines for whoever reads the process's stderr (`electron/src/console-output.ts`).
//!
//! Nobody reads it any more once the program on the other end of a pipe exits (EPIPE) or the
//! terminal the app was started from closes (EIO). `eprintln!` panics on such a write; these
//! lines are dropped instead. The main log and the log viewer are unaffected.

use std::io::Write;

/// Write `message` and a newline to stderr, ignoring a closed stream.
pub fn console_line(message: &str) {
    write_line(std::io::stderr().lock(), message);
}

fn write_line(mut stream: impl Write, message: &str) {
    let _ = writeln!(stream, "{message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_write_to_a_pipe_nobody_reads_any_more() {
        // As when the program reading the app's output through a pipe exits.
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        write_line(writer, r#"{"msg":"request completed"}"#);
    }

    #[test]
    fn ignores_a_terminal_that_went_away_too() {
        struct ClosedTerminal;
        impl Write for ClosedTerminal {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("write EIO"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        write_line(ClosedTerminal, "write EIO");
    }
}
