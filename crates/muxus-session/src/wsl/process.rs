//! Programs of this computer that reach into a WSL distribution and stay for as long as
//! something reads them (`wslStream` of `server/src/local/wsl-hosts.ts`), started without
//! a window.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll, ready};

use muxus_local::wsl::distributions::one_line;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::process::{ChildStdin, ChildStdout, Command};

/// How much of what a bridge program said is kept, to say why it ended.
const MAX_COMPLAINT: usize = 500;

/// A program of this computer, started without a window of its own (`windowsHide`).
pub fn hidden_command(program: &str) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// How the program ended: with its own words for a failure, or without any.
type Ending = Pin<Box<dyn Future<Output = Option<String>> + Send>>;

enum Printed {
    /// The program still prints.
    Flowing,
    /// It printed its last: how it ended is being found out.
    Ending,
    Over,
}

/// A program in a distribution as one stream: what is written is its input, what it prints
/// is read. Dropping the stream ends the program.
pub struct WslStream {
    input: Option<ChildStdin>,
    output: ChildStdout,
    printed: Printed,
    /// Holds the program, which goes when this does.
    ending: Ending,
}

impl WslStream {
    /// Start `program` with `args` and stand for it. Fails when it cannot be started.
    pub fn open(program: &str, args: &[String]) -> io::Result<Self> {
        let mut child = hidden_command(program)
            .args(args)
            .env("WSL_UTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(io::Error::other("the program has no input or output"));
        };
        let complaint = child.stderr.take().map(|mut said| {
            tokio::spawn(async move {
                let mut complaint = Vec::new();
                let mut chunk = [0_u8; 1024];
                // Read to its end, so that a program that says much is never held up.
                while let Ok(read) = said.read(&mut chunk).await {
                    if read == 0 {
                        break;
                    }
                    if complaint.len() < MAX_COMPLAINT {
                        complaint.extend_from_slice(&chunk[..read]);
                    }
                }
                String::from_utf8_lossy(&complaint).into_owned()
            })
        });
        let ending = Box::pin(async move {
            let status = child.wait().await.ok()?;
            let said = match complaint {
                Some(complaint) => one_line(&complaint.await.unwrap_or_default()),
                None => String::new(),
            };
            (!status.success() && !said.is_empty()).then_some(said)
        });
        Ok(Self {
            input: Some(input),
            output,
            printed: Printed::Flowing,
            ending,
        })
    }
}

impl AsyncRead for WslStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            match this.printed {
                Printed::Flowing => {
                    let before = buf.filled().len();
                    ready!(Pin::new(&mut this.output).poll_read(cx, buf))?;
                    if buf.filled().len() > before || buf.remaining() == 0 {
                        return Poll::Ready(Ok(()));
                    }
                    this.printed = Printed::Ending;
                }
                // What it prints ends only once it is known how the program ended, so that
                // its own words for a failure reach whoever reads the stream.
                Printed::Ending => {
                    let failure = ready!(this.ending.as_mut().poll(cx));
                    this.printed = Printed::Over;
                    return Poll::Ready(match failure {
                        Some(said) => Err(io::Error::other(said)),
                        None => Ok(()),
                    });
                }
                Printed::Over => return Poll::Ready(Ok(())),
            }
        }
    }
}

impl AsyncWrite for WslStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut().input.as_mut() {
            Some(input) => Pin::new(input).poll_write(cx, buf),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut().input.as_mut() {
            Some(input) => Pin::new(input).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    /// The program's input ends; what it still prints is read to its end.
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Some(input) = this.input.as_mut() {
            ready!(Pin::new(input).poll_shutdown(cx))?;
        }
        this.input = None;
        Poll::Ready(Ok(()))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    fn sh(script: &str) -> WslStream {
        WslStream::open("sh", &["-c".to_string(), script.to_string()]).expect("sh starts")
    }

    #[tokio::test]
    async fn carries_what_is_written_and_what_is_printed() {
        let mut stream = sh("cat");
        stream.write_all(b"one\n").await.expect("written");
        let mut line = [0_u8; 4];
        stream.read_exact(&mut line).await.expect("read");
        assert_eq!(&line, b"one\n");
        stream.write_all(b"two").await.expect("written");
        stream.shutdown().await.expect("closed");
        let mut rest = String::new();
        stream.read_to_string(&mut rest).await.expect("read");
        assert_eq!(rest, "two");
        assert!(stream.write_all(b"more").await.is_err());
    }

    #[tokio::test]
    async fn ends_with_the_programs_own_words_for_a_failure() {
        let mut stream = sh("printf out; echo ' nothing  here\n can reach it ' >&2; exit 127");
        let mut printed = Vec::new();
        let error = stream
            .read_to_end(&mut printed)
            .await
            .expect_err("it failed");
        assert_eq!(printed, b"out");
        assert_eq!(error.to_string(), "nothing here can reach it");
    }

    #[tokio::test]
    async fn ends_quietly_when_the_program_did_or_said_nothing_of_a_failure() {
        // Said something, and ended well.
        let mut stream = sh("printf out; echo warning >&2");
        let mut printed = String::new();
        stream.read_to_string(&mut printed).await.expect("read");
        assert_eq!(printed, "out");
        // Failed without a word.
        let mut stream = sh("exit 3");
        let mut printed = String::new();
        stream.read_to_string(&mut printed).await.expect("read");
        assert_eq!(printed, "");
        // Whatever is read after the end is the end again.
        assert_eq!(stream.read(&mut [0_u8; 8]).await.expect("read"), 0);
    }

    #[tokio::test]
    async fn ends_the_program_when_it_is_let_go() {
        let folder = tempfile::tempdir().expect("tempdir");
        let pid = folder.path().join("pid");
        let mut stream = sh(&format!(
            "echo $$ > {}; echo ready; exec sleep 60",
            pid.display()
        ));
        let mut ready = [0_u8; 6];
        stream.read_exact(&mut ready).await.expect("read");
        let pid = std::fs::read_to_string(&pid).expect("pid");
        let running = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
        assert!(running.exists());
        drop(stream);
        for _ in 0..500 {
            // Gone, or only waiting to be collected.
            let state = std::fs::read_to_string(running.join("stat")).unwrap_or_default();
            if state.is_empty() || state.contains(") Z ") {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the program outlived its stream");
    }

    #[tokio::test]
    async fn says_that_a_program_could_not_be_started() {
        assert!(WslStream::open("/nowhere/wsl.exe", &[]).is_err());
    }
}
