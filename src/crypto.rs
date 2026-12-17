use aes::Aes128;
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use cbc::Decryptor;

const KEY: &[u8; 16] = b"thermalopenssl.h";

type Aes128CbcDec = Decryptor<Aes128>;

pub fn decrypt(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(format!("invalid AES-CBC length {}", data.len()));
    }

    let mut buffer = data.to_vec();
    let plain = Aes128CbcDec::new(KEY.into(), KEY.into())
        .decrypt_padded_mut::<NoPadding>(&mut buffer)
        .map_err(|error| format!("AES-CBC decrypt failed: {error}"))?;

    let end = pkcs7_unpadded_len(plain).unwrap_or_else(|| {
        plain
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(plain.len())
    });
    Ok(plain[..end].to_vec())
}

fn pkcs7_unpadded_len(data: &[u8]) -> Option<usize> {
    let pad = usize::from(*data.last()?);
    if !(1..=16).contains(&pad) || pad > data.len() {
        return None;
    }
    data[data.len() - pad..]
        .iter()
        .all(|&byte| byte == pad as u8)
        .then_some(data.len() - pad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::{block_padding::NoPadding, BlockEncryptMut};
    use cbc::Encryptor;

    type Aes128CbcEnc = Encryptor<Aes128>;

    #[test]
    fn round_trips_legacy_zero_padding() {
        let mut plain = b"[A]\ntrig\t1 2 3\n".to_vec();
        while !plain.len().is_multiple_of(16) {
            plain.push(0);
        }
        let mut buffer = plain.clone();
        Aes128CbcEnc::new(KEY.into(), KEY.into())
            .encrypt_padded_mut::<NoPadding>(&mut buffer, plain.len())
            .unwrap();
        let decrypted = decrypt(&buffer).unwrap();
        assert_eq!(decrypted, b"[A]\ntrig\t1 2 3\n");
    }

    #[test]
    fn round_trips_stock_pkcs7_padding() {
        use cbc::cipher::block_padding::Pkcs7;
        let plain = b"[A]\ntrig\t1 2 3\n";
        let mut buffer = plain.to_vec();
        buffer.resize(32, 0);
        let encrypted = Aes128CbcEnc::new(KEY.into(), KEY.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buffer, plain.len())
            .unwrap();
        let decrypted = decrypt(encrypted).unwrap();
        assert_eq!(decrypted, plain);
    }
}
