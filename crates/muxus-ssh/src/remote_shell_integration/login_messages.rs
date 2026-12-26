//! What a login says before the shell starts: the message of the day and the "Last login" line
//! (`server/src/ssh/login-messages.ts`). sshd prints neither when a session carries a command,
//! and an integrated shell is such a session, so its command prints them itself.

use muxus_core::environments::shell_quote;

use super::RemoteShellSftp;

/// The login before this one, as the host recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastLogin {
    /// Seconds since 1970.
    pub time: i64,
    /// The address or name it came from.
    pub host: Option<String>,
}

/// Where sshd, login and PAM keep each user's last login: one record per user id, at the user id
/// times the record's size. Debian 13 ships no program that reads it, so it is read here.
pub const LASTLOG: &str = "/var/log/lastlog";

/// The messages as a script for `sh`, with the last login in `$1` (time) and `$2` (origin).
/// `root` stands in for `/` in the tests.
///
/// The message of the day follows pam_motd, which prints it on most Linux systems: the part
/// Debian generates, the first of three files that is there, then the files of three folders in
/// the order of their names, where a name in an earlier folder replaces the same name in a later
/// one and a link to /dev/null silences it. `~/.hushlogin` turns everything off, as at any login.
///
/// The "Last login" line is printed only if the record was written a moment ago, which sshd does
/// on the way into this session. A file that an older system left behind and nothing writes any
/// more would give a date that means nothing.
pub fn login_messages_script(root: &str) -> String {
    let at = |file: &str| shell_quote(&format!("{root}{file}"));
    let folders = ["/etc/motd.d", "/run/motd.d", "/usr/lib/motd.d"]
        .map(at)
        .join(" ");
    let files = ["/etc/motd", "/run/motd", "/usr/lib/motd"]
        .map(at)
        .join(" ");
    format!(
        r#"[ -e "$HOME/.hushlogin" ] && exit 0
show() {{
  [ -f "$1" ] && [ -r "$1" ] || return 1
  cat "$1" 2>/dev/null
  [ -z "$(tail -c 1 "$1" 2>/dev/null)" ] || echo
}}
show {dynamic}
for file in {files}; do
  show "$file" && break
done
for folder in {folders}; do
  [ -d "$folder" ] && ls "$folder" 2>/dev/null
done | LC_ALL=C sort -u | while IFS= read -r name; do
  for folder in {folders}; do
    if [ -e "$folder/$name" ] || [ -L "$folder/$name" ]; then
      show "$folder/$name"
      break
    fi
  done
done
if [ -n "${{1-}}" ] && [ -n "$(find {lastlog} -mmin -5 2>/dev/null)" ]; then
  when=$(LC_ALL=C date -d "@$1" '+%a %b %e %H:%M:%S %Y' 2>/dev/null) &&
    printf 'Last login: %s%s\n' "$when" "${{2:+ from $2}}"
fi
"#,
        dynamic = at("/run/motd.dynamic"),
        lastlog = at(LASTLOG),
    )
}

/// The start of an integrated shell's command: prints the login messages and goes on to whatever
/// follows. It runs in `sh`, so it reads the same in bash and in zsh.
pub fn login_messages_command(last_login: Option<&LastLogin>) -> String {
    let last = match last_login {
        Some(login) => format!(
            " {} {}",
            login.time,
            shell_quote(login.host.as_deref().unwrap_or(""))
        ),
        None => String::new(),
    };
    format!(
        "command sh -c {} muxus-login{last} 2>/dev/null; ",
        shell_quote(&login_messages_script(""))
    )
}

const LINE_BYTES: usize = 32;
const HOST_BYTES: usize = 256;

/// A record is the time, the terminal's name and the origin. The C library keeps the time in 32
/// bits on most processors and in 64 on some, 64-bit ARM among them, and nothing in the file
/// says which.
const TIME_BYTES: [usize; 2] = [4, 8];

/// Processors that store a number low byte first, which is how a record is read here. On any
/// other the line is left out: read the wrong way round, a time is as often as not one that
/// looks right.
fn low_byte_first(processor: &str) -> bool {
    matches!(
        processor,
        "x86_64"
            | "amd64"
            | "aarch64"
            | "arm64"
            | "arm"
            | "riscv32"
            | "riscv64"
            | "loongarch64"
            | "powerpc64le"
            | "ppc64le"
            | "mipsel"
            | "mips64el"
    ) || matches!(processor.as_bytes(), [b'i', b'3'..=b'6', b'8', b'6'])
        || processor
            .strip_prefix("armv")
            .and_then(|rest| rest.strip_suffix('l'))
            .map(|rest| rest.strip_suffix('h').unwrap_or(rest))
            .is_some_and(|version| matches!(version, "5" | "6" | "7" | "8"))
}

/// An origin that can be printed as it is: an address, with or without a zone, or a host name.
fn plain_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'%' | b'-'))
}

const fn record_bytes(time_bytes: usize) -> usize {
    time_bytes + LINE_BYTES + HOST_BYTES
}

/// What [`RemoteShellSftp::read_records`] read of a file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordsRead {
    /// The file's size, when the server says it.
    pub size: Option<u64>,
    /// What the file holds at the first and at the second place; `None` past its end.
    pub records: [Option<Vec<u8>>; 2],
}

/// The last login of the user with this id, read before the terminal session opens: sshd writes
/// the new login over it when it allocates the terminal. `machine` is the shell's `MACHTYPE`.
/// Hosts that keep no such file, or keep the record elsewhere, have none.
pub async fn read_last_login<S: RemoteShellSftp>(
    sftp: &S,
    uid: Option<u64>,
    machine: Option<&str>,
) -> Option<LastLogin> {
    let uid = uid?;
    let processor = machine.unwrap_or("").split('-').next().unwrap_or("");
    if !low_byte_first(processor) {
        return None;
    }
    // Both sizes are asked for at once, so the answer takes one round trip.
    let places = TIME_BYTES.map(|time_bytes| {
        let size = record_bytes(time_bytes);
        (uid.saturating_mul(size as u64), size as u32)
    });
    let read = sftp
        .read_records(LASTLOG, places[0], places[1])
        .await
        .ok()?;
    let size = read.size?;
    let mut found = TIME_BYTES
        .iter()
        .zip(&read.records)
        // The file ends with a whole record, which rules one size out for most files.
        .filter(|(time_bytes, _)| size % record_bytes(**time_bytes) as u64 == 0)
        .filter_map(|(time_bytes, record)| parse_last_login(record.as_deref(), *time_bytes));
    let login = found.next()?;
    found.next().is_none().then_some(login)
}

/// One record, if it is one. A record read at the wrong size starts in the middle of another,
/// and gives itself away: a login always names its terminal, the names are padded with zero
/// bytes, and a 64-bit time has an empty upper half until 2106.
pub fn parse_last_login(record: Option<&[u8]>, time_bytes: usize) -> Option<LastLogin> {
    let record = record.filter(|record| record.len() == record_bytes(time_bytes))?;
    let low = u32::from_le_bytes(record[..4].try_into().ok()?);
    let time = if time_bytes == 8 {
        if record[4..8] != [0; 4] {
            return None;
        }
        i64::from(low)
    } else {
        i64::from(low as i32)
    };
    if time <= 0 {
        return None;
    }
    let line = padded_text(&record[time_bytes..time_bytes + LINE_BYTES])?;
    let host = padded_text(&record[time_bytes + LINE_BYTES..])?;
    if line.is_empty() {
        return None;
    }
    Some(LastLogin {
        time,
        host: plain_host(&host).then_some(host),
    })
}

/// A field's text: visible ASCII, then zero bytes to the end of the field.
fn padded_text(field: &[u8]) -> Option<String> {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    let (text, padding) = field.split_at(end);
    if text.iter().any(|b| !(0x21..=0x7e).contains(b)) || padding.iter().any(|b| *b != 0) {
        return None;
    }
    Some(String::from_utf8_lossy(text).into_owned())
}

#[cfg(test)]
mod tests;
