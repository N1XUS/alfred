//! HKDF-SHA512, ChaCha20-Poly1305 helpers and the HAP session framing
//! (`u16 LE length` as AAD | ciphertext | 16-byte tag, ≤1024 plaintext bytes
//! per frame, 96-bit nonce = 4 zero bytes | 64-bit LE counter).

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha512;

pub const TAG: usize = 16;
pub const MAX_FRAME: usize = 1024;

pub fn hkdf(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha512>::new(Some(salt), ikm).expand(info, &mut out).expect("32 bytes is a valid HKDF length");
    out
}

fn label_nonce(label: &[u8]) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[12 - label.len()..].copy_from_slice(label);
    n
}

fn counter_nonce(c: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&c.to_le_bytes());
    n
}

fn seal_with(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], msg: &[u8]) -> Vec<u8> {
    ChaCha20Poly1305::new(Key::from_slice(key)).encrypt(Nonce::from_slice(nonce), Payload { msg, aad }).expect("chacha20poly1305 encrypt")
}

fn open_with(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], msg: &[u8]) -> Option<Vec<u8>> {
    ChaCha20Poly1305::new(Key::from_slice(key)).decrypt(Nonce::from_slice(nonce), Payload { msg, aad }).ok()
}

/// Pairing messages: nonce is the ASCII label (e.g. `PS-Msg05`) left-padded with zeros.
pub fn seal(key: &[u8; 32], label: &[u8], msg: &[u8]) -> Vec<u8> {
    seal_with(key, &label_nonce(label), &[], msg)
}

pub fn open(key: &[u8; 32], label: &[u8], msg: &[u8]) -> Option<Vec<u8>> {
    open_with(key, &label_nonce(label), &[], msg)
}

/// A frame failed authentication (or was oversized): close the connection.
#[derive(Debug, PartialEq, Eq)]
pub struct FrameError;

/// One direction of an encrypted HAP session.
pub struct Cipher {
    key: [u8; 32],
    counter: u64,
}

impl Cipher {
    pub fn new(key: [u8; 32]) -> Self {
        Self { key, counter: 0 }
    }

    /// Encrypt a whole message into frames.
    pub fn encrypt(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + (data.len() / MAX_FRAME + 1) * (2 + TAG));
        for chunk in data.chunks(MAX_FRAME) {
            let aad = (chunk.len() as u16).to_le_bytes();
            out.extend_from_slice(&aad);
            out.extend(seal_with(&self.key, &counter_nonce(self.counter), &aad, chunk));
            self.counter += 1;
        }
        out
    }

    /// Decrypt as many complete frames as `buf` holds (consumed from the front).
    /// `Err` = authentication failure (the connection must be closed).
    pub fn decrypt(&mut self, buf: &mut Vec<u8>) -> Result<Vec<u8>, FrameError> {
        let mut out = Vec::new();
        loop {
            if buf.len() < 2 {
                break;
            }
            let len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
            if len > MAX_FRAME {
                return Err(FrameError);
            }
            if buf.len() < 2 + len + TAG {
                break;
            }
            let aad = [buf[0], buf[1]];
            let plain = open_with(&self.key, &counter_nonce(self.counter), &aad, &buf[2..2 + len + TAG]).ok_or(FrameError)?;
            self.counter += 1;
            out.extend(plain);
            buf.drain(..2 + len + TAG);
        }
        Ok(out)
    }
}
