//! Private key files: OpenSSH, PEM (PKCS#1, PKCS#5, PKCS#8) and PuTTY formats
//! (`engine/src/keys.rs`, `parseSshKey` in `server/src/ssh/certificates.ts`).

use russh::keys::PrivateKey;

/// Why a key file could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// The file is protected and was read without its passphrase (`KEY_ENCRYPTED`).
    #[error("the private key is protected by a passphrase")]
    Encrypted,
    /// Anything else, a wrong passphrase included (`KEY_INVALID`).
    #[error("{0}")]
    Invalid(String),
}

/// Whether the file says its private part is protected by a passphrase.
fn looks_encrypted(text: &str) -> bool {
    if text.contains("Proc-Type: 4,ENCRYPTED") || text.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        return true;
    }
    if let Some(line) = text.lines().find(|line| line.starts_with("Encryption:")) {
        return line["Encryption:".len()..].trim() != "none";
    }
    openssh_cipher(text).is_some_and(|cipher| cipher != "none")
}

/// The cipher named in the unencrypted header of an OpenSSH private key file.
fn openssh_cipher(text: &str) -> Option<String> {
    use base64::Engine;
    let body = text
        .split("-----BEGIN OPENSSH PRIVATE KEY-----")
        .nth(1)?
        .split("-----END OPENSSH PRIVATE KEY-----")
        .next()?;
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    // The magic and the cipher name sit in the first bytes; decode a whole number of groups.
    // The cut counts bytes, so in a body that is not base64 it may fall inside a character.
    let head = compact.get(..compact.len().min(96) / 4 * 4)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(head)
        .ok()?;
    let rest = bytes.strip_prefix(b"openssh-key-v1\0")?;
    let length = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    Some(String::from_utf8_lossy(rest.get(4..4 + length)?).into_owned())
}

/// A PEM key protected the way OpenSSL's traditional format does it: a `DEK-Info` header names
/// the cipher and its IV, and the key comes from the passphrase by one round of MD5. Older
/// `openssl` and many appliances write RSA and EC keys like this, with 3DES or AES.
struct LegacyPem<'a> {
    label: &'a str,
    cipher: &'a str,
    iv: Vec<u8>,
    body: Vec<u8>,
}

impl<'a> LegacyPem<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        use base64::Engine;
        let mut lines = text.lines().map(str::trim);
        let label = lines
            .find_map(|line| line.strip_prefix("-----BEGIN "))?
            .strip_suffix("-----")?;
        let mut encrypted = false;
        let mut dek = None;
        let mut body = String::new();
        for line in lines {
            if line.starts_with("-----END ") {
                break;
            }
            if line == "Proc-Type: 4,ENCRYPTED" {
                encrypted = true;
            } else if let Some(info) = line.strip_prefix("DEK-Info:") {
                dek = info.trim().split_once(',');
            } else if !line.contains(':') {
                body.push_str(line);
            }
        }
        let (cipher, iv) = dek.filter(|_| encrypted)?;
        let iv = (0..iv.len() / 2)
            .map(|i| u8::from_str_radix(iv.get(i * 2..i * 2 + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        Some(Self {
            label,
            cipher,
            iv,
            body: base64::engine::general_purpose::STANDARD
                .decode(&body)
                .ok()?,
        })
    }

    /// OpenSSL's `EVP_BytesToKey` with MD5 and no iterations, salted with the IV's first half.
    fn key(&self, passphrase: &str, length: usize) -> Option<Vec<u8>> {
        use md5::{Digest, Md5};
        let salt = self.iv.get(..8)?;
        let mut key = Vec::new();
        let mut block: Vec<u8> = Vec::new();
        while key.len() < length {
            let mut hash = Md5::new();
            hash.update(&block);
            hash.update(passphrase.as_bytes());
            hash.update(salt);
            block = hash.finalize().to_vec();
            key.extend_from_slice(&block);
        }
        key.truncate(length);
        Some(key)
    }

    /// The same key file without its protection. `None` when the passphrase does not fit or the
    /// cipher is not one of the four that were ever common.
    fn decrypt(&self, passphrase: &str) -> Option<String> {
        use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
        use base64::Engine;
        let mut data = self.body.clone();
        let plain = match self.cipher {
            "AES-128-CBC" => {
                cbc::Decryptor::<aes::Aes128>::new_from_slices(&self.key(passphrase, 16)?, &self.iv)
                    .ok()?
                    .decrypt_padded::<Pkcs7>(&mut data)
                    .ok()?
            }
            "AES-192-CBC" => {
                cbc::Decryptor::<aes::Aes192>::new_from_slices(&self.key(passphrase, 24)?, &self.iv)
                    .ok()?
                    .decrypt_padded::<Pkcs7>(&mut data)
                    .ok()?
            }
            "AES-256-CBC" => {
                cbc::Decryptor::<aes::Aes256>::new_from_slices(&self.key(passphrase, 32)?, &self.iv)
                    .ok()?
                    .decrypt_padded::<Pkcs7>(&mut data)
                    .ok()?
            }
            "DES-EDE3-CBC" => cbc::Decryptor::<des::TdesEde3>::new_from_slices(
                &self.key(passphrase, 24)?,
                &self.iv,
            )
            .ok()?
            .decrypt_padded::<Pkcs7>(&mut data)
            .ok()?,
            _ => return None,
        };
        Some(format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            base64::engine::general_purpose::STANDARD.encode(plain),
            label = self.label,
        ))
    }
}

/// Parse a key file. A protected key without `passphrase` fails with [`KeyError::Encrypted`];
/// anything else that cannot be read, a wrong passphrase included, with [`KeyError::Invalid`].
/// A file that is not text reads as invalid.
pub fn parse_private_key(data: &[u8], passphrase: Option<&str>) -> Result<PrivateKey, KeyError> {
    let text = String::from_utf8_lossy(data);
    let passphrase = passphrase.filter(|p| !p.is_empty());
    if let (Some(legacy), Some(passphrase)) = (LegacyPem::parse(&text), passphrase) {
        let wrong = || KeyError::Invalid("the passphrase does not fit the private key".into());
        let plain = legacy.decrypt(passphrase).ok_or_else(wrong)?;
        // A wrong passphrase can leave valid padding and nonsense behind it.
        return russh::keys::decode_secret_key(&plain, None).map_err(|_| wrong());
    }
    match russh::keys::decode_secret_key(&text, passphrase) {
        Ok(key) => Ok(key),
        Err(russh::keys::Error::KeyIsEncrypted) if passphrase.is_none() => Err(KeyError::Encrypted),
        Err(_) if passphrase.is_none() && looks_encrypted(&text) => Err(KeyError::Encrypted),
        Err(err) => Err(KeyError::Invalid(err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    const ENCRYPTED_PEM: &str = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n";

    // A throwaway P-256 key made for this test, protected with the passphrase below.
    const PASSPHRASE: &str = "fixture-pass";
    const PUBLIC: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBOUqwSspRrjRNWSCbSIshOXjQ0XGqronUIupnaxHbTOy67RNhuQ4Tb8Tpif7q5BPSIR3qTcaSAsJx7Xm2jDPd20=";
    const AES_256: &str = "-----BEGIN EC PRIVATE KEY-----
Proc-Type: 4,ENCRYPTED
DEK-Info: AES-256-CBC,3DEE36021A63CBEBCC2D6F855109B17B

mDb7vNIQCUAS/zD9gdXLUaWBAnum6Qx8hIDAmUjF3g4FAUcAnw0h0Bk4hKroXJP2
yNpJVkEPdIikeRQNJu7F+uuwRI8g/NjS2Pfb1V9HjqKHB8noPVtR9jFg2smpT4Po
I28DO9zlbwlQGTihFnrI3/KujZTsRCDD17jL8twuTfg=
-----END EC PRIVATE KEY-----
";
    const TRIPLE_DES: &str = "-----BEGIN EC PRIVATE KEY-----
Proc-Type: 4,ENCRYPTED
DEK-Info: DES-EDE3-CBC,A074A42FE155CE1C

hWVxpKdEBbEEZHtcif+kbPxR7bEdqSj66S8xvifcTVOpm5d+C7RCchV24O5lXuAI
9b7rg3ua7w4dl3JXOw6xhsY8GsbO6NnbmvFCQi2/UmXCrwEgtfxJmrqvB5rdxUIq
ZZwJzrFySgDKxv+FwaSRmIa526afy8Dm4UsERLE9X5k=
-----END EC PRIVATE KEY-----
";

    // A throwaway DSA key made for this test, in OpenSSH's format and in the old PEM one.
    const DSA_OPENSSH: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAABsQAAAAdzc2gtZH
NzAAAAgQCidKNSgTSZItZLaueBGYSymVCiqTrqTncHu88jxr6F99ooUX3g6GhLiTrs0on4
69UKUFe4St6IrPsxzW9FRw8ony0u26ZnWn9E3oyz8p9LYpXiti3njFy9CueUEF5EDLDTbD
17LgiD2sfppm4TC/LMZ8HA+Sq3BdEDKbobIVQ4vwAAABUA2E4JUQtV5t5YyG4RujDe9uVU
3J8AAACAH8ZAqrowg6dLpCQDb7br4/lzOFFOa3Qn9rGnTveY5/OHGJBSGASCsZ7DROc/rK
hO5ca58cXJavOHk/cuOhY5rZjWXb/ELFIUIWIBNM62YdX8HlCy5hh4yLZse9vLCN8ey7c8
L5FaPf/p5TI3xH9Pp/bUQWIFdsJQhQSln8IwFcUAAACAFucS8gKYZRnU+P3w9PBwiHoxel
IQH1dHpnUjsxFZJxRaww2DOkK13CSNuN5rxWe+tsFr6fpJ+kkj1md2J+DLubXBYVVxQGIp
eJzeM702X9xJatjX1MFseBnlUkhxAb+8IBi1/jhe7k5D3xY8r6k9TZNKaQHEG3f0v/MTag
fU6+EAAAHgRDCHYEQwh2AAAAAHc3NoLWRzcwAAAIEAonSjUoE0mSLWS2rngRmEsplQoqk6
6k53B7vPI8a+hffaKFF94OhoS4k67NKJ+OvVClBXuEreiKz7Mc1vRUcPKJ8tLtumZ1p/RN
6Ms/KfS2KV4rYt54xcvQrnlBBeRAyw02w9ey4Ig9rH6aZuEwvyzGfBwPkqtwXRAym6GyFU
OL8AAAAVANhOCVELVebeWMhuEbow3vblVNyfAAAAgB/GQKq6MIOnS6QkA2+26+P5czhRTm
t0J/axp073mOfzhxiQUhgEgrGew0TnP6yoTuXGufHFyWrzh5P3LjoWOa2Y1l2/xCxSFCFi
ATTOtmHV/B5QsuYYeMi2bHvbywjfHsu3PC+RWj3/6eUyN8R/T6f21EFiBXbCUIUEpZ/CMB
XFAAAAgBbnEvICmGUZ1Pj98PTwcIh6MXpSEB9XR6Z1I7MRWScUWsMNgzpCtdwkjbjea8Vn
vrbBa+n6SfpJI9Zndifgy7m1wWFVcUBiKXic3jO9Nl/cSWrY19TBbHgZ5VJIcQG/vCAYtf
44Xu5OQ98WPK+pPU2TSmkBxBt39L/zE2oH1OvhAAAAFDk3b+JyRUbncnWmOwBzRsHAOskB
AAAAC2RzYSBmaXh0dXJl
-----END OPENSSH PRIVATE KEY-----
";
    const DSA_OLD_PEM: &str = "-----BEGIN DSA PRIVATE KEY-----
MIIBugIBAAKBgQCidKNSgTSZItZLaueBGYSymVCiqTrqTncHu88jxr6F99ooUX3g
6GhLiTrs0on469UKUFe4St6IrPsxzW9FRw8ony0u26ZnWn9E3oyz8p9LYpXiti3n
jFy9CueUEF5EDLDTbD17LgiD2sfppm4TC/LMZ8HA+Sq3BdEDKbobIVQ4vwIVANhO
CVELVebeWMhuEbow3vblVNyfAoGAH8ZAqrowg6dLpCQDb7br4/lzOFFOa3Qn9rGn
TveY5/OHGJBSGASCsZ7DROc/rKhO5ca58cXJavOHk/cuOhY5rZjWXb/ELFIUIWIB
NM62YdX8HlCy5hh4yLZse9vLCN8ey7c8L5FaPf/p5TI3xH9Pp/bUQWIFdsJQhQSl
n8IwFcUCgYAW5xLyAphlGdT4/fD08HCIejF6UhAfV0emdSOzEVknFFrDDYM6QrXc
JI243mvFZ762wWvp+kn6SSPWZ3Yn4Mu5tcFhVXFAYil4nN4zvTZf3Elq2NfUwWx4
GeVSSHEBv7wgGLX+OF7uTkPfFjyvqT1Nk0ppAcQbd/S/8xNqB9Tr4QIUOTdv4nJF
RudydaY7AHNGwcA6yQE=
-----END DSA PRIVATE KEY-----
";

    fn public_blob(key: &PrivateKey) -> String {
        base64::engine::general_purpose::STANDARD
            .encode(crate::security_keys::public_key_blob(key.public_key()))
    }

    #[test]
    fn a_legacy_pem_key_opens_with_its_passphrase_whatever_cipher_protects_it() {
        for file in [AES_256, TRIPLE_DES] {
            let legacy = LegacyPem::parse(file).expect("a legacy PEM file");
            let plain = legacy.decrypt(PASSPHRASE).expect("the passphrase fits");
            let key = russh::keys::decode_secret_key(&plain, None).expect("an EC key");
            assert_eq!(public_blob(&key), PUBLIC);
            // A wrong passphrase fails here or leaves nothing a key could be read from.
            let wrong = legacy.decrypt("not-the-passphrase");
            assert!(
                wrong.is_none_or(|plain| russh::keys::decode_secret_key(&plain, None).is_err())
            );
            assert!(looks_encrypted(file));

            // The whole way: asked for its passphrase first, then read with it.
            assert_eq!(
                parse_private_key(file.as_bytes(), None).unwrap_err(),
                KeyError::Encrypted
            );
            let key = parse_private_key(file.as_bytes(), Some(PASSPHRASE)).unwrap();
            assert_eq!(public_blob(&key), PUBLIC);
            assert_eq!(
                parse_private_key(file.as_bytes(), Some("not-the-passphrase")).unwrap_err(),
                KeyError::Invalid("the passphrase does not fit the private key".into())
            );
        }
        // Not this format: an OpenSSH key file, and a PEM file without protection.
        assert!(
            LegacyPem::parse(
                "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n"
            )
            .is_none()
        );
        assert!(
            LegacyPem::parse(
                "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_protected_key_is_told_apart_from_a_broken_one() {
        assert!(looks_encrypted(ENCRYPTED_PEM));
        assert!(looks_encrypted(
            "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: aes256-cbc\n"
        ));
        assert!(!looks_encrypted(
            "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: none\n"
        ));
        assert!(!looks_encrypted(
            "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n"
        ));
    }

    /// certificates.test.ts: "tells a key that is not one from a key that needs its passphrase".
    #[test]
    fn tells_a_key_that_is_not_one_from_a_key_that_needs_its_passphrase() {
        assert!(matches!(
            parse_private_key(b"not a key", None),
            Err(KeyError::Invalid(_))
        ));
        assert_eq!(
            parse_private_key(ENCRYPTED_PEM.as_bytes(), None).unwrap_err(),
            KeyError::Encrypted
        );
    }

    /// certificates.test.ts: "reads a key file that is not text as invalid instead of taking the
    /// app down".
    #[test]
    fn reads_a_key_file_that_is_not_text_as_invalid() {
        // Each byte that is not UTF-8 decodes to a three-byte replacement character.
        let mut file = b"-----BEGIN OPENSSH PRIVATE KEY-----\nA".to_vec();
        file.extend([0x80; 60]);
        file.extend(b"\n-----END OPENSSH PRIVATE KEY-----\n");
        assert!(!looks_encrypted(&String::from_utf8_lossy(&file)));
        assert!(matches!(
            parse_private_key(&file, None),
            Err(KeyError::Invalid(_))
        ));
    }

    #[test]
    fn reads_a_dsa_key_in_openssh_format_and_none_in_the_old_pem_format() {
        let key = parse_private_key(DSA_OPENSSH.as_bytes(), None).unwrap();
        assert_eq!(key.algorithm().as_str(), "ssh-dss");
        assert_eq!(key.comment().to_string(), "dsa fixture");
        assert!(matches!(
            parse_private_key(DSA_OLD_PEM.as_bytes(), None),
            Err(KeyError::Invalid(_))
        ));
    }
}
