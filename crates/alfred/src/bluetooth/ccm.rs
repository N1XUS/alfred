//! AES-128-CCM (RFC 3610) decryption, as used by BTHome v2, Xiaomi MiBeacon
//! and the ATC/pvvx custom firmware. Small enough to keep in-tree (the `aes`
//! block cipher is already a dependency) and it also covers the legacy
//! MiBeacon v2/v3 variant, which decrypts without checking the tag.

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use aes::Aes128;

fn block(c: &Aes128, b: &mut [u8; 16]) {
    let mut ga = GenericArray::clone_from_slice(b);
    c.encrypt_block(&mut ga);
    b.copy_from_slice(&ga);
}

/// Counter block `A_i` (flags = L-1, nonce, counter i in L bytes big-endian).
fn ctr_block(nonce: &[u8], l: usize, i: u32) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0] = (l - 1) as u8;
    a[1..1 + nonce.len()].copy_from_slice(nonce);
    let ib = i.to_be_bytes();
    for k in 0..l.min(4) {
        a[15 - k] = ib[3 - k];
    }
    a
}

/// CBC-MAC of the plaintext (RFC 3610 section 2.2), untruncated.
fn cbc_mac(c: &Aes128, nonce: &[u8], l: usize, tag_len: usize, aad: &[u8], msg: &[u8]) -> [u8; 16] {
    let mut x = [0u8; 16];
    x[0] = (if aad.is_empty() { 0 } else { 0x40 }) | ((((tag_len - 2) / 2) as u8) << 3) | (l - 1) as u8;
    x[1..1 + nonce.len()].copy_from_slice(nonce);
    let len = (msg.len() as u64).to_be_bytes();
    for k in 0..l {
        x[15 - k] = len[7 - k];
    }
    block(c, &mut x);
    if !aad.is_empty() {
        // Short AAD only (< 0xFF00 bytes): 2-byte length prefix.
        let mut a = Vec::with_capacity(aad.len() + 2);
        a.extend_from_slice(&(aad.len() as u16).to_be_bytes());
        a.extend_from_slice(aad);
        for chunk in a.chunks(16) {
            for (i, b) in chunk.iter().enumerate() {
                x[i] ^= b;
            }
            block(c, &mut x);
        }
    }
    for chunk in msg.chunks(16) {
        for (i, b) in chunk.iter().enumerate() {
            x[i] ^= b;
        }
        block(c, &mut x);
    }
    x
}

fn apply_ctr(c: &Aes128, nonce: &[u8], l: usize, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for (n, chunk) in data.chunks(16).enumerate() {
        let mut s = ctr_block(nonce, l, n as u32 + 1);
        block(c, &mut s);
        out.extend(chunk.iter().zip(s.iter()).map(|(a, b)| a ^ b));
    }
    out
}

/// Decrypt and verify. `None` when the key/nonce is wrong (tag mismatch) or
/// the parameters are invalid.
pub fn decrypt(key: &[u8], nonce: &[u8], ciphertext: &[u8], tag: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    let (c, l) = setup(key, nonce)?;
    if !(4..=16).contains(&tag.len()) || tag.len() % 2 != 0 {
        return None;
    }
    let plain = apply_ctr(&c, nonce, l, ciphertext);
    let mac = cbc_mac(&c, nonce, l, tag.len(), aad, &plain);
    let mut s0 = ctr_block(nonce, l, 0);
    block(&c, &mut s0);
    let ok = mac.iter().zip(s0.iter()).zip(tag.iter()).fold(0u8, |acc, ((m, s), t)| acc | (m ^ s ^ t));
    (ok == 0).then_some(plain)
}

/// Decrypt without checking the tag (legacy MiBeacon v2/v3).
pub fn decrypt_unverified(key: &[u8], nonce: &[u8], ciphertext: &[u8]) -> Option<Vec<u8>> {
    let (c, l) = setup(key, nonce)?;
    Some(apply_ctr(&c, nonce, l, ciphertext))
}

/// Encrypt (tests / fixtures): returns (ciphertext, tag).
pub fn encrypt(key: &[u8], nonce: &[u8], plain: &[u8], tag_len: usize, aad: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (c, l) = setup(key, nonce)?;
    let mac = cbc_mac(&c, nonce, l, tag_len, aad, plain);
    let mut s0 = ctr_block(nonce, l, 0);
    block(&c, &mut s0);
    let tag = mac.iter().zip(s0.iter()).take(tag_len).map(|(a, b)| a ^ b).collect();
    Some((apply_ctr(&c, nonce, l, plain), tag))
}

fn setup(key: &[u8], nonce: &[u8]) -> Option<(Aes128, usize)> {
    if key.len() != 16 || !(7..=13).contains(&nonce.len()) {
        return None;
    }
    Some((Aes128::new_from_slice(key).ok()?, 15 - nonce.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        hex::decode(s).unwrap()
    }

    #[test]
    fn rfc3610_packet_vector_1() {
        // RFC 3610 Packet Vector #1 (8-byte tag, 13-byte nonce, 8 bytes AAD).
        let key = h("c0c1c2c3c4c5c6c7c8c9cacbcccdcecf");
        let nonce = h("00000003020100a0a1a2a3a4a5");
        let aad = h("0001020304050607");
        let plain = h("08090a0b0c0d0e0f101112131415161718191a1b1c1d1e");
        let (ct, tag) = encrypt(&key, &nonce, &plain, 8, &aad).unwrap();
        assert_eq!(hex::encode(&ct), "588c979a61c663d2f066d0c2c0f989806d5f6b61dac384");
        assert_eq!(hex::encode(&tag), "17e8d12cfdf926e0");
        assert_eq!(decrypt(&key, &nonce, &ct, &tag, &aad).unwrap(), plain);
        let mut bad = tag.clone();
        bad[0] ^= 1;
        assert!(decrypt(&key, &nonce, &ct, &bad, &aad).is_none());
    }

    #[test]
    fn bthome_spec_example() {
        // bthome.io/encryption example.
        let key = h("231d39c1d7cc1ab1aee224cd096db932");
        let nonce = h("5448e68f80a5d2fc4133221100");
        let (ct, tag) = encrypt(&key, &nonce, &h("02ca0903bf13"), 4, &[]).unwrap();
        assert_eq!(hex::encode(ct), "e445f3c9962b");
        assert_eq!(hex::encode(tag), "6c7c4519");
    }
}
