//! A terminal's output stream opens with a snapshot of its screen in Ghostty's snapshot
//! format, made for terminal emulators built on Ghostty (`server/src/rex/snapshot.ts`).
//! Muxus draws the screen from the server's own escape-sequence rendering instead, so the
//! snapshot is only measured and stepped over: an eight-byte magic and a version, then
//! records of `tag u16, length u32, crc32c u32` (little endian, the checksum over tag,
//! length and payload) until the one that finishes it.

const MAGIC: &[u8; 8] = b"GHOSTSNP";
const ENVELOPE_BYTES: usize = MAGIC.len() + 2;
const RECORD_HEADER_BYTES: usize = 10;
const SNAPSHOT_VERSION: u16 = 1;
const TAG_FINISH: u16 = 6;
/// No record of a terminal's screen comes near this; a length beyond it is a misread stream.
const MAX_RECORD_BYTES: u32 = 256 * 1024 * 1024;

const CRC32C_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                (value >> 1) ^ 0x82f6_3b78
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

/// CRC-32C (Castagnoli) of `data`, continuing from `seed`, the checksum of what came before.
pub fn crc32c(data: &[u8], seed: u32) -> u32 {
    let mut crc = !seed;
    for &byte in data {
        crc = CRC32C_TABLE[((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SnapshotError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Envelope,
    Header,
    Payload,
    Done,
}

/// Steps over the snapshot at the head of a stream, however the bytes are cut into chunks.
/// Payloads are checked and dropped as they pass; only headers are held.
#[derive(Debug)]
pub struct SnapshotSkipper {
    phase: Phase,
    held: [u8; RECORD_HEADER_BYTES],
    held_bytes: usize,
    tag: u16,
    remaining: u32,
    expected_crc: u32,
    crc: u32,
    /// Bytes of the snapshot seen so far, its envelope included.
    pub skipped: u64,
}

impl Default for SnapshotSkipper {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotSkipper {
    pub fn new() -> Self {
        Self {
            phase: Phase::Envelope,
            held: [0; RECORD_HEADER_BYTES],
            held_bytes: 0,
            tag: 0,
            remaining: 0,
            expected_crc: 0,
            crc: 0,
            skipped: 0,
        }
    }

    pub fn done(&self) -> bool {
        self.phase == Phase::Done
    }

    /// Take the next bytes of the stream. Returns what follows the snapshot: nothing while
    /// it lasts, then the rest of the chunk that ended it, then every chunk whole.
    pub fn push<'a>(&mut self, chunk: &'a [u8]) -> Result<Option<&'a [u8]>, SnapshotError> {
        let mut offset = 0;
        while self.phase != Phase::Done && offset < chunk.len() {
            if self.phase == Phase::Payload {
                let take = (self.remaining as usize).min(chunk.len() - offset);
                self.crc = crc32c(&chunk[offset..offset + take], self.crc);
                offset += take;
                self.remaining -= take as u32;
                if self.remaining == 0 {
                    self.end_record()?;
                }
                continue;
            }
            let wanted = if self.phase == Phase::Envelope {
                ENVELOPE_BYTES
            } else {
                RECORD_HEADER_BYTES
            };
            let take = (wanted - self.held_bytes).min(chunk.len() - offset);
            self.held[self.held_bytes..self.held_bytes + take]
                .copy_from_slice(&chunk[offset..offset + take]);
            self.held_bytes += take;
            offset += take;
            if self.held_bytes < wanted {
                break;
            }
            self.held_bytes = 0;
            if self.phase == Phase::Envelope {
                self.read_envelope()?;
            } else {
                self.read_header()?;
            }
        }
        self.skipped += offset as u64;
        if self.phase != Phase::Done {
            return Ok(None);
        }
        Ok((offset < chunk.len()).then(|| &chunk[offset..]))
    }

    fn read_envelope(&mut self) -> Result<(), SnapshotError> {
        if &self.held[..MAGIC.len()] != MAGIC {
            return Err(SnapshotError(
                "The Rex server sent a terminal stream Muxus cannot read.".into(),
            ));
        }
        let version = u16::from_le_bytes([self.held[MAGIC.len()], self.held[MAGIC.len() + 1]]);
        if version != SNAPSHOT_VERSION {
            return Err(SnapshotError(format!(
                "The Rex server sends terminal snapshots in a newer format (version {version}) than Muxus reads."
            )));
        }
        self.phase = Phase::Header;
        Ok(())
    }

    fn read_header(&mut self) -> Result<(), SnapshotError> {
        self.tag = u16::from_le_bytes([self.held[0], self.held[1]]);
        self.remaining =
            u32::from_le_bytes([self.held[2], self.held[3], self.held[4], self.held[5]]);
        self.expected_crc =
            u32::from_le_bytes([self.held[6], self.held[7], self.held[8], self.held[9]]);
        if self.remaining > MAX_RECORD_BYTES {
            return Err(damaged());
        }
        self.crc = crc32c(&self.held[..6], 0);
        self.phase = Phase::Payload;
        if self.remaining == 0 {
            self.end_record()?;
        }
        Ok(())
    }

    fn end_record(&mut self) -> Result<(), SnapshotError> {
        if self.crc != self.expected_crc {
            return Err(damaged());
        }
        // Records of kinds added later are stepped over like the rest.
        self.phase = if self.tag == TAG_FINISH {
            Phase::Done
        } else {
            Phase::Header
        };
        Ok(())
    }
}

fn damaged() -> SnapshotError {
    SnapshotError("The terminal snapshot from the Rex server is damaged.".into())
}

/// A snapshot as the server opens a stream with: an envelope and checked records, the last
/// one FINISH (`snapshotBytes` of the tests' fake server).
#[cfg(any(test, feature = "testing"))]
pub fn snapshot_bytes(payloads: &[&[u8]], version: u16) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&version.to_le_bytes());
    let mut record = |tag: u16, payload: &[u8]| {
        let mut header = Vec::with_capacity(RECORD_HEADER_BYTES);
        header.extend_from_slice(&tag.to_le_bytes());
        header.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        let crc = crc32c(payload, crc32c(&header, 0));
        header.extend_from_slice(&crc.to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(payload);
    };
    for (index, payload) in payloads.iter().enumerate() {
        record(index as u16 + 1, payload);
    }
    record(TAG_FINISH, &[]);
    bytes
}

#[cfg(test)]
mod tests {
    //! The `crc32c` and `SnapshotSkipper` cases of `tests/unit/server/rex-protocol.test.ts`.
    use super::*;

    fn snapshot() -> Vec<u8> {
        snapshot_bytes(&[b"first record", &[7u8; 3000], &[]], 1)
    }

    #[test]
    fn crc32c_matches_the_check_value_of_the_castagnoli_polynomial() {
        assert_eq!(format!("{:x}", crc32c(b"123456789", 0)), "e3069283");
    }

    #[test]
    fn crc32c_continues_from_an_earlier_part() {
        let whole = crc32c(b"hello, snapshot", 0);
        assert_eq!(crc32c(b", snapshot", crc32c(b"hello", 0)), whole);
    }

    #[test]
    fn hands_back_what_follows_the_snapshot() {
        let snapshot = snapshot();
        let mut stream = snapshot.clone();
        stream.extend_from_slice(b"prompt$ ");
        let mut skipper = SnapshotSkipper::new();
        let rest = skipper.push(&stream).unwrap();
        assert!(skipper.done());
        assert_eq!(rest, Some(&b"prompt$ "[..]));
        assert_eq!(skipper.skipped, snapshot.len() as u64);
    }

    #[test]
    fn gives_nothing_back_when_the_stream_ends_with_the_snapshot() {
        let mut skipper = SnapshotSkipper::new();
        assert_eq!(skipper.push(&snapshot()).unwrap(), None);
        assert!(skipper.done());
    }

    #[test]
    fn reads_a_snapshot_cut_anywhere() {
        let mut stream = snapshot();
        stream.extend_from_slice(b"after");
        for size in [1usize, 2, 7, 10, 11, 64, 1000] {
            let mut skipper = SnapshotSkipper::new();
            let mut after = Vec::new();
            for chunk in stream.chunks(size) {
                if skipper.done() {
                    after.extend_from_slice(chunk);
                } else if let Some(rest) = skipper.push(chunk).unwrap() {
                    after.extend_from_slice(rest);
                }
            }
            assert_eq!(after, b"after", "chunks of {size}");
        }
    }

    #[test]
    fn refuses_a_stream_that_does_not_open_with_a_snapshot() {
        assert!(
            SnapshotSkipper::new()
                .push(b"not a snapshot at all")
                .is_err()
        );
    }

    #[test]
    fn says_so_when_the_format_is_newer_than_it_reads() {
        let error = SnapshotSkipper::new()
            .push(&snapshot_bytes(&[], 2))
            .unwrap_err();
        assert!(error.0.contains("newer format (version 2)"), "{error}");
    }

    #[test]
    fn notices_a_damaged_record() {
        let mut damaged = snapshot();
        damaged[25] ^= 0xff;
        let error = SnapshotSkipper::new().push(&damaged).unwrap_err();
        assert!(error.0.contains("damaged"), "{error}");
    }
}
