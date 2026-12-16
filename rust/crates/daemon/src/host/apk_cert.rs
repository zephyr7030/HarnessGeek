//! The SHA-256 of an APK's signing certificate, read from its APK Signature Scheme v3 or v2 block.
//! It only identifies the signer for comparison; Android verifies the signature when it installs.

use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const EOCD_MAGIC: u32 = 0x0605_4b50;
const EOCD_SIZE: u64 = 22;
const MAX_COMMENT: u64 = 0xffff;
const BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";
const MAX_BLOCK: u64 = 16 << 20;
const V2_ID: u32 = 0x7109_871a;
const V3_ID: u32 = 0xf053_68c0;

/// The certificate digest of the first signer, preferring the v3 block.
pub(crate) fn signer_digest(path: &Path) -> Result<[u8; 32], String> {
    let mut file = File::open(path).map_err(|error| format!("cannot open the APK: {error}"))?;
    let block = signing_block(&mut file)?;
    let mut v2 = None;
    let mut pairs = Reader(&block);
    while !pairs.0.is_empty() {
        let length = pairs.u64()?;
        let mut pair = Reader(pairs.take(usize::try_from(length).map_err(|_| malformed())?)?);
        let id = pair.u32()?;
        match id {
            V3_ID => return first_certificate(pair.0),
            V2_ID => v2 = Some(pair.0),
            _ => {}
        }
    }
    first_certificate(v2.ok_or("the APK has no v2 or v3 signature")?)
}

fn signing_block(file: &mut File) -> Result<Vec<u8>, String> {
    let size = file.seek(SeekFrom::End(0)).map_err(|error| format!("cannot read the APK: {error}"))?;
    if size < EOCD_SIZE {
        return Err("the APK is not a ZIP archive".to_owned());
    }
    let tail_size = size.min(EOCD_SIZE + MAX_COMMENT);
    let tail = read_at(file, size - tail_size, tail_size)?;
    let eocd = (0..=tail.len() - EOCD_SIZE as usize)
        .rev()
        .find(|&at| {
            tail[at..at + 4] == EOCD_MAGIC.to_le_bytes()
                && usize::from(u16::from_le_bytes([tail[at + 20], tail[at + 21]]))
                    == tail.len() - (at + EOCD_SIZE as usize)
        })
        .ok_or("the APK is not a ZIP archive")?;
    let directory = u64::from(u32::from_le_bytes(tail[eocd + 16..eocd + 20].try_into().map_err(|_| malformed())?));
    if directory < 24 || directory > size {
        return Err("the APK is not signed".to_owned());
    }
    let footer = read_at(file, directory - 24, 24)?;
    if &footer[8..] != BLOCK_MAGIC {
        return Err("the APK is not signed".to_owned());
    }
    let block_size = u64::from_le_bytes(footer[..8].try_into().map_err(|_| malformed())?);
    if !(24..=MAX_BLOCK).contains(&block_size) || block_size + 8 > directory {
        return Err(malformed());
    }
    let header_size = u64::from_le_bytes(
        read_at(file, directory - block_size - 8, 8)?.try_into().map_err(|_| malformed())?,
    );
    if header_size != block_size {
        return Err(malformed());
    }
    // The block is its size, the pairs, its size again and the magic; the size counts all but
    // the first field, so the pairs start `block_size` before the central directory.
    read_at(file, directory - block_size, block_size - 24)
}

/// signers → first signer → signed data → certificates → first certificate.
fn first_certificate(value: &[u8]) -> Result<[u8; 32], String> {
    let mut signers = Reader(Reader(value).prefixed()?);
    let mut signer = Reader(signers.prefixed()?);
    let mut signed_data = Reader(signer.prefixed()?);
    signed_data.prefixed()?;
    let mut certificates = Reader(signed_data.prefixed()?);
    let certificate = certificates.prefixed()?;
    if certificate.is_empty() {
        return Err(malformed());
    }
    Ok(Sha256::digest(certificate).into())
}

fn read_at(file: &mut File, offset: u64, length: u64) -> Result<Vec<u8>, String> {
    let mut buffer = vec![0; usize::try_from(length).map_err(|_| malformed())?];
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(&mut buffer))
        .map_err(|error| format!("cannot read the APK: {error}"))?;
    Ok(buffer)
}

fn malformed() -> String {
    "the APK signature block is malformed".to_owned()
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        if length > self.0.len() {
            return Err(malformed());
        }
        let (head, rest) = self.0.split_at(length);
        self.0 = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| malformed())?))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().map_err(|_| malformed())?))
    }

    /// A value preceded by its 32-bit length.
    fn prefixed(&mut self) -> Result<&'a [u8], String> {
        let length = self.u32()?;
        self.take(usize::try_from(length).map_err(|_| malformed())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefixed(value: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(value.len()).unwrap().to_le_bytes().to_vec();
        out.extend_from_slice(value);
        out
    }

    /// A ZIP with no entries behind an APK Signing Block holding `pairs`.
    fn apk(pairs: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, value) in pairs {
            body.extend_from_slice(&(value.len() as u64 + 4).to_le_bytes());
            body.extend_from_slice(&id.to_le_bytes());
            body.extend_from_slice(value);
        }
        let size = body.len() as u64 + 24;
        let mut file = b"local entries".to_vec();
        file.extend_from_slice(&size.to_le_bytes());
        file.extend_from_slice(&body);
        file.extend_from_slice(&size.to_le_bytes());
        file.extend_from_slice(BLOCK_MAGIC);
        let directory = u32::try_from(file.len()).unwrap();
        let mut eocd = EOCD_MAGIC.to_le_bytes().to_vec();
        eocd.extend_from_slice(&[0; 12]);
        eocd.extend_from_slice(&directory.to_le_bytes());
        eocd.extend_from_slice(&[0; 2]);
        file.extend_from_slice(&eocd);
        file
    }

    /// A v2/v3 block value whose one signer has `certificate` first.
    fn signature(certificate: &[u8]) -> Vec<u8> {
        let certificates = prefixed(&[prefixed(certificate), prefixed(b"second")].concat());
        let signed_data = [prefixed(b"digests"), certificates, prefixed(b"attributes")].concat();
        let signer = [prefixed(&signed_data), prefixed(b"signatures"), prefixed(b"key")].concat();
        prefixed(&prefixed(&signer))
    }

    fn digest_of(bytes: &[u8]) -> Result<[u8; 32], String> {
        let path = std::env::temp_dir().join(format!("apk-cert-{}.apk", uuid::Uuid::new_v4()));
        std::fs::write(&path, bytes).unwrap();
        let digest = signer_digest(&path);
        std::fs::remove_file(&path).unwrap();
        digest
    }

    #[test]
    fn the_v3_signer_is_preferred_over_v2() {
        let file = apk(&[(V2_ID, signature(b"old")), (0x42, b"padding".to_vec()), (V3_ID, signature(b"new"))]);
        assert_eq!(digest_of(&file).unwrap(), <[u8; 32]>::from(Sha256::digest(b"new")));
    }

    #[test]
    fn a_v2_only_apk_gives_its_first_certificate() {
        let file = apk(&[(V2_ID, signature(b"only"))]);
        assert_eq!(digest_of(&file).unwrap(), <[u8; 32]>::from(Sha256::digest(b"only")));
    }

    #[test]
    fn unsigned_and_truncated_apks_are_refused() {
        assert!(digest_of(&apk(&[(0x42, b"x".to_vec())])).is_err());
        let mut eocd = EOCD_MAGIC.to_le_bytes().to_vec();
        eocd.extend_from_slice(&[0; 18]);
        assert!(digest_of(&eocd).is_err());
        let mut broken = apk(&[(V2_ID, signature(b"cert"))]);
        let at = broken.windows(4).position(|window| window == b"cert").unwrap();
        broken[at - 4] = 0xff;
        assert!(digest_of(&broken).is_err());
        // Tiny/truncated files must return Err rather than panicking on slice indexing.
        assert!(digest_of(b"").is_err());
        assert!(digest_of(b"PK").is_err());
        assert!(digest_of(&EOCD_MAGIC.to_le_bytes()).is_err());
        // Mismatched leading/trailing block size must be refused.
        let mut mismatched = apk(&[(V2_ID, signature(b"cert"))]);
        let lead = b"local entries".len();
        mismatched[lead] ^= 1;
        assert!(digest_of(&mismatched).is_err());
    }

    /// `HG_APK=<path> cargo test -p daemon -- --ignored --nocapture` prints a real APK's digest,
    /// to compare with `apksigner verify --print-certs`.
    #[test]
    #[ignore]
    fn prints_a_real_apk_digest() {
        let path = std::env::var("HG_APK").unwrap();
        let digest = signer_digest(Path::new(&path)).unwrap();
        println!("{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    }
}
