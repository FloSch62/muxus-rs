//! Unpacking a gzipped tar stream (`server/src/sr-language/tar.ts`): folders and regular files
//! only, everything else (links, devices) skipped, nothing written outside the destination.
//! Made for the model archives GitHub serves, which a few lines of code read without a tar
//! crate.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use muxus_core::js::js_trim;

use super::SrError;
use super::http::ByteSource;

const BLOCK: usize = 512;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtractOptions {
    /// Leading path components to drop, as tar's --strip-components.
    pub strip: usize,
    /// Stop with an error past this many bytes unpacked.
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtractResult {
    pub files: u64,
    pub bytes: u64,
}

/// The text of a header field: up to its first NUL.
fn read_string(block: &[u8], start: usize, length: usize) -> String {
    let field = &block[start.min(block.len())..(start + length).min(block.len())];
    let end = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// `Number.parseInt(text, radix)`: the digits a text starts with, `None` where it starts with
/// none (JavaScript's NaN).
fn parse_int(text: &str, radix: u32) -> Option<i64> {
    let text = js_trim(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut value: Option<i64> = None;
    for digit in digits.chars().map_while(|c| c.to_digit(radix)) {
        value = Some(
            value
                .unwrap_or(0)
                .saturating_mul(i64::from(radix))
                .saturating_add(i64::from(digit)),
        );
    }
    value.map(|value| if negative { -value } else { value })
}

fn read_size(block: &[u8]) -> Result<usize, SrError> {
    // GNU base-256 for sizes past 8 GiB: never a model file, so refused.
    if block[124] & 0x80 != 0 {
        return Err(SrError::new("archive entry too large"));
    }
    let field = read_string(block, 124, 12);
    let text = js_trim(&field);
    let size = if text.is_empty() {
        Some(0)
    } else {
        parse_int(text, 8)
    };
    size.and_then(|size| usize::try_from(size).ok())
        .ok_or_else(|| SrError::new("archive entry has a broken size"))
}

fn checksum_matches(block: &[u8]) -> bool {
    let stored = parse_int(&read_string(block, 148, 8), 8);
    let sum: i64 = block
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            if (148..156).contains(&index) {
                0x20
            } else {
                i64::from(*byte)
            }
        })
        .sum();
    stored == Some(sum)
}

/// `path=` of a pax header, the one record Muxus needs from it.
fn pax_path(body: &[u8]) -> Option<String> {
    let mut offset = 0;
    let mut found = None;
    while offset < body.len() {
        let Some(space) = body[offset..].iter().position(|byte| *byte == 0x20) else {
            break;
        };
        let space = offset + space;
        let length = parse_int(&String::from_utf8_lossy(&body[offset..space]), 10)
            .and_then(|length| usize::try_from(length).ok())
            .filter(|length| *length > 0);
        let Some(length) = length else { break };
        let end = (offset + length).saturating_sub(1).min(body.len());
        let record = String::from_utf8_lossy(&body[(space + 1).min(end)..end]);
        if let Some((key, value)) = record.split_once('=')
            && key == "path"
        {
            found = Some(value.to_string());
        }
        offset += length;
    }
    found
}

/// The part of an entry's name below `strip` components, or `None` when nothing is left or it
/// would leave the destination.
pub fn safe_entry_path(name: &str, strip: usize) -> Option<String> {
    safe_entry_path_on(name, strip, cfg!(windows))
}

/// [`safe_entry_path`] for a system: Windows also refuses the characters its file names cannot
/// hold.
pub fn safe_entry_path_on(name: &str, strip: usize, windows: bool) -> Option<String> {
    if name.contains('\\') || name.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = name
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.iter().any(|part| {
        *part == ".." || (windows && part.contains([':', '<', '>', '"', '|', '?', '*']))
    }) {
        return None;
    }
    let kept = parts.get(strip..).unwrap_or_default();
    (!kept.is_empty()).then(|| kept.join("/"))
}

/// The tar reader: fed the unzipped bytes as they come, it writes every whole entry it holds.
struct Unpacker {
    root: PathBuf,
    options: ExtractOptions,
    buffer: Vec<u8>,
    /// Where the unread bytes of `buffer` start.
    start: usize,
    ended: bool,
    long_name: Option<String>,
    result: ExtractResult,
}

impl Unpacker {
    fn new(root: PathBuf, options: ExtractOptions) -> Self {
        Self {
            root,
            options,
            buffer: Vec::new(),
            start: 0,
            ended: false,
            long_name: None,
            result: ExtractResult::default(),
        }
    }

    fn buffered(&self) -> usize {
        self.buffer.len() - self.start
    }

    fn target(&self, name: &str) -> Option<PathBuf> {
        let relative = safe_entry_path(name, self.options.strip)?;
        Some(
            relative
                .split('/')
                .fold(self.root.clone(), |path, part| path.join(part)),
        )
    }

    fn push(&mut self, data: &[u8]) -> Result<(), SrError> {
        // What follows the end of the archive is padding.
        if self.ended {
            return Ok(());
        }
        self.buffer.extend_from_slice(data);
        while self.step()? {
            // keep going while whole entries are buffered
        }
        if self.start > 0 {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        Ok(())
    }

    /// Handle the entry at the front of the buffer; false when it needs more bytes.
    fn step(&mut self) -> Result<bool, SrError> {
        if self.ended || self.buffered() < BLOCK {
            return Ok(false);
        }
        let header = &self.buffer[self.start..self.start + BLOCK];
        if header.iter().all(|byte| *byte == 0) {
            self.ended = true;
            return Ok(false);
        }
        if !checksum_matches(header) {
            return Err(SrError::new("not a tar archive"));
        }
        let size = read_size(header)?;
        let padded = size.div_ceil(BLOCK) * BLOCK;
        if self.buffered() < BLOCK + padded {
            return Ok(false);
        }
        let kind = header[156];
        let ustar_prefix = if read_string(header, 257, 6) == "ustar" {
            read_string(header, 345, 155)
        } else {
            String::new()
        };
        let header_name = read_string(header, 0, 100);
        let body_start = self.start + BLOCK;
        let body = body_start..body_start + size;
        self.start += BLOCK + padded;

        match kind {
            // pax header: its path names the next entry
            b'x' => {
                if let Some(path) = pax_path(&self.buffer[body]) {
                    self.long_name = Some(path);
                }
                return Ok(true);
            }
            // GNU long name for the next entry
            b'L' => {
                self.long_name = Some(read_string(&self.buffer[body], 0, size));
                return Ok(true);
            }
            // pax global header (GitHub puts the commit there)
            b'g' => return Ok(true),
            _ => {}
        }
        let name = self.long_name.take().unwrap_or_else(|| {
            if ustar_prefix.is_empty() {
                header_name
            } else {
                format!("{ustar_prefix}/{header_name}")
            }
        });

        if kind == b'5' {
            if let Some(directory) = self.target(&name) {
                std::fs::create_dir_all(directory)?;
            }
        } else if matches!(kind, b'0' | 0 | b'7')
            && let Some(file) = self.target(&name)
        {
            self.result.bytes += size as u64;
            if self
                .options
                .max_bytes
                .is_some_and(|max| self.result.bytes > max)
            {
                return Err(SrError::new("archive unpacks larger than allowed"));
            }
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(file, &self.buffer[body])?;
            self.result.files += 1;
        }
        Ok(true)
    }

    fn finish(mut self) -> Result<ExtractResult, SrError> {
        while self.step()? {
            // drain what is left
        }
        if !self.ended && self.buffered() > 0 {
            return Err(SrError::new("archive ends in the middle of an entry"));
        }
        Ok(self.result)
    }
}

impl std::io::Write for Unpacker {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.push(data).map_err(std::io::Error::other)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Unpack what `source` brings into `destination`. The files are written on a thread of the
/// blocking pool, which the source is read no faster than.
pub async fn extract_tar_gz(
    source: &mut dyn ByteSource,
    destination: &Path,
    options: ExtractOptions,
) -> Result<ExtractResult, SrError> {
    let root = std::path::absolute(destination)?;
    let (pieces, mut arriving) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    let writer = tokio::task::spawn_blocking(move || -> Result<ExtractResult, SrError> {
        std::fs::create_dir_all(&root)?;
        let mut unzip = flate2::write::GzDecoder::new(Unpacker::new(root, options));
        while let Some(piece) = arriving.blocking_recv() {
            unzip.write_all(&piece)?;
        }
        match unzip.finish() {
            Ok(unpacker) => unpacker.finish(),
            Err(error) => Err(
                match error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<SrError>())
                {
                    Some(inner) => inner.clone(),
                    // The stream stopped before its end, in zlib's words as Node passes them on.
                    None => SrError::new("unexpected end of file"),
                },
            ),
        }
    });

    let mut broken = None;
    loop {
        match source.next().await {
            Ok(Some(piece)) => {
                // The writer has stopped on an error of its own: it is reported below.
                if pieces.send(piece).await.is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                broken = Some(error);
                break;
            }
        }
    }
    drop(pieces);
    let result = writer
        .await
        .map_err(|error| SrError::new(error.to_string()))?;
    // A download that broke off is the failure, whatever the unpacker made of the half it got.
    match broken {
        Some(error) => Err(SrError::new(error)),
        None => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_as_parse_int_does() {
        assert_eq!(parse_int("00000000144", 8), Some(100));
        assert_eq!(parse_int("0000144 ", 8), Some(100));
        assert_eq!(parse_int("17 path=a", 10), Some(17));
        assert_eq!(parse_int("-5", 8), Some(-5));
        assert_eq!(parse_int("", 8), None);
        assert_eq!(parse_int("9", 8), None);
        assert_eq!(parse_int("x1", 10), None);
    }

    #[test]
    fn reads_the_path_of_a_pax_header() {
        assert_eq!(
            pax_path(b"30 mtime=1700000000.123456789\n19 path=top/a.yang\n"),
            Some("top/a.yang".into())
        );
        assert_eq!(pax_path(b"18 comment=abc123\n"), None);
        assert_eq!(pax_path(b"no records here"), None);
        // A length past the end of the header is read as far as the header goes.
        assert_eq!(pax_path(b"99 path=a/b"), Some("a/b".into()));
    }

    #[test]
    fn windows_refuses_names_its_files_cannot_have() {
        assert_eq!(safe_entry_path_on("top/a:b.yang", 1, true), None);
        assert_eq!(safe_entry_path_on("top/what?.yang", 1, true), None);
        assert_eq!(
            safe_entry_path_on("top/a:b.yang", 1, false),
            Some("a:b.yang".into())
        );
    }
}
