//! Base64 as the image addon decodes it (the `Base64Decoder` of `xterm-wasm-parts`): the
//! standard alphabet only, with no white space, padding or anything else before the last
//! group of four; that last group may come padded or short. The data is checked in pieces as
//! it arrives, which is where a string too long or with a wrong character in it is given up.

/// As much unchecked data as the addon's decoder lets gather before it decodes.
const PIECE: usize = 131_072;

/// Why the decoder took no more data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refused {
    /// More than the decoder was made for.
    TooLong,
    /// A character that is none of the alphabet's.
    Malformed,
}

#[derive(Default)]
pub(super) struct Decoder {
    encoded: Vec<u8>,
    /// How much of `encoded` is decoded.
    taken: usize,
    decoded: Vec<u8>,
    /// The most encoded bytes it takes.
    most: usize,
}

fn digit(byte: u8) -> Option<u32> {
    Some(u32::from(match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    }))
}

impl Decoder {
    pub fn new(most: usize) -> Self {
        Self {
            most,
            ..Self::default()
        }
    }

    pub fn put(&mut self, data: &[u8]) -> Result<(), Refused> {
        if self.encoded.len() + data.len() > self.most {
            return Err(Refused::TooLong);
        }
        self.encoded.extend_from_slice(data);
        if self.encoded.len() - self.taken >= PIECE {
            self.decode()?;
        }
        Ok(())
    }

    /// Decode the whole groups of four, all but the last one.
    fn decode(&mut self) -> Result<(), Refused> {
        let upto = (self.encoded.len() - 1) & !3;
        for group in self.encoded[self.taken..upto].as_chunks::<4>().0 {
            let mut bits = 0;
            for &byte in group {
                bits = bits << 6 | digit(byte).ok_or(Refused::Malformed)?;
            }
            self.decoded
                .extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
        }
        self.taken = upto;
        Ok(())
    }

    /// The decoded bytes, once all data is in.
    pub fn end(mut self) -> Result<Vec<u8>, Refused> {
        if self.encoded.len() - self.taken > 4 {
            self.decode()?;
        }
        let rest = &self.encoded[self.taken..];
        let mut length = rest.len();
        if length < 2 {
            return Err(Refused::Malformed);
        }
        if length == 4 {
            if rest[3] == b'=' {
                length -= 1;
            }
            if rest[2] == b'=' {
                length -= 1;
            }
        }
        let mut bits = 0;
        for index in 0..4 {
            let digit = match rest.get(index).filter(|_| index < length) {
                Some(&byte) => digit(byte).ok_or(Refused::Malformed)?,
                None => 0,
            };
            bits = bits << 6 | digit;
        }
        let bytes = [(bits >> 16) as u8, (bits >> 8) as u8, bits as u8];
        self.decoded.extend_from_slice(&bytes[..length - 1]);
        Ok(self.decoded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(text: &str) -> Result<Vec<u8>, Refused> {
        let mut decoder = Decoder::new(1 << 20);
        decoder.put(text.as_bytes())?;
        decoder.end()
    }

    #[test]
    fn the_last_group_may_be_padded_or_short() {
        assert_eq!(decode("/////w==").unwrap(), [0xff; 4]);
        assert_eq!(decode("/////w").unwrap(), [0xff; 4]);
        assert_eq!(decode("AAEC").unwrap(), [0, 1, 2]);
        assert_eq!(decode("AAECAwQ").unwrap(), [0, 1, 2, 3, 4]);
        // Padding is read only in a group of four.
        assert_eq!(decode("AAECAw="), Err(Refused::Malformed));
    }

    #[test]
    fn nothing_but_the_alphabet_is_taken() {
        assert_eq!(decode("AA\nAA"), Err(Refused::Malformed));
        assert_eq!(decode("AA==AAAA"), Err(Refused::Malformed));
        assert_eq!(decode("A==="), Err(Refused::Malformed));
        assert_eq!(decode("AA=A"), Err(Refused::Malformed));
        assert_eq!(decode("A"), Err(Refused::Malformed));
        assert_eq!(decode(""), Err(Refused::Malformed));
        assert_eq!(decode("AAAAA"), Err(Refused::Malformed));
    }

    #[test]
    fn more_than_it_was_made_for_is_refused() {
        let mut decoder = Decoder::new(8);
        assert_eq!(decoder.put(b"AAAAAAAA"), Ok(()));
        assert_eq!(decoder.put(b"A"), Err(Refused::TooLong));
    }

    #[test]
    fn a_wrong_character_shows_once_enough_has_gathered() {
        let mut decoder = Decoder::new(1 << 20);
        assert_eq!(decoder.put(b"A*AA"), Ok(()));
        assert_eq!(decoder.put(&vec![b'A'; PIECE]), Err(Refused::Malformed));
    }
}
