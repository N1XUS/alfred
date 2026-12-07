//! Minimal RSA for the Tapo securePassthrough handshake (and the TDP
//! discovery probe): 1024-bit key generation (Miller-Rabin), PKCS#1 v1.5
//! decryption and a SubjectPublicKeyInfo PEM. Only ever decrypts the
//! 32-byte session key the device sends back.

use anyhow::{bail, Result};
use base64::Engine;
use num_bigint::BigUint;
use rand::RngCore;

pub struct RsaKey {
    pub n: BigUint,
    pub e: BigUint,
    d: BigUint,
}

fn rand_odd(bits: usize) -> BigUint {
    let mut b = vec![0u8; bits / 8];
    rand::thread_rng().fill_bytes(&mut b);
    b[0] |= 0xc0; // top two bits: n = p*q has exactly 2*bits bits
    *b.last_mut().unwrap() |= 1;
    BigUint::from_bytes_be(&b)
}

const SMALL: [u32; 24] = [3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53, 59, 61, 67, 71, 73, 79, 83, 89, 97];

/// Miller-Rabin with random bases.
pub fn is_probable_prime(n: &BigUint, rounds: usize) -> bool {
    let one = BigUint::from(1u32);
    let two = BigUint::from(2u32);
    if *n < two || !n.bit(0) {
        return *n == two;
    }
    for p in SMALL {
        if *n == BigUint::from(p) {
            return true;
        }
        if (n % p) == BigUint::ZERO {
            return false;
        }
    }
    let nm1 = n - &one;
    let s = nm1.trailing_zeros().unwrap_or(0);
    let d = &nm1 >> s;
    let bytes = (n.bits() as usize).div_ceil(8);
    'outer: for _ in 0..rounds {
        let mut b = vec![0u8; bytes];
        rand::thread_rng().fill_bytes(&mut b);
        let a = BigUint::from_bytes_be(&b) % (n - 3u32) + &two;
        let mut x = a.modpow(&d, n);
        if x == one || x == nm1 {
            continue;
        }
        for _ in 1..s {
            x = x.modpow(&two, n);
            if x == nm1 {
                continue 'outer;
            }
        }
        return false;
    }
    true
}

fn gen_prime(bits: usize, e: &BigUint) -> BigUint {
    loop {
        let p = rand_odd(bits);
        if is_probable_prime(&p, 12) && (&p - 1u32) % e != BigUint::ZERO {
            return p;
        }
    }
}

impl RsaKey {
    /// New key with a `bits`-bit modulus (python-kasa uses 1024 for the AES transport).
    pub fn generate(bits: usize) -> Self {
        let e = BigUint::from(65537u32);
        loop {
            let p = gen_prime(bits / 2, &e);
            let q = gen_prime(bits / 2, &e);
            if p == q {
                continue;
            }
            let phi = (&p - 1u32) * (&q - 1u32);
            if let Some(d) = e.modinv(&phi) {
                return Self { n: p * q, e, d };
            }
        }
    }

    fn k(&self) -> usize {
        (self.n.bits() as usize).div_ceil(8)
    }

    /// RSAES-PKCS1-v1_5 decrypt.
    pub fn decrypt(&self, ct: &[u8]) -> Result<Vec<u8>> {
        let k = self.k();
        if ct.len() != k {
            bail!("RSA ciphertext is {} bytes, expected {k}", ct.len());
        }
        let m = BigUint::from_bytes_be(ct).modpow(&self.d, &self.n).to_bytes_be();
        let mut em = vec![0u8; k - m.len()];
        em.extend(m);
        if em[0] != 0 || em[1] != 2 {
            bail!("bad PKCS#1 padding");
        }
        let Some(sep) = em[2..].iter().position(|b| *b == 0).filter(|i| *i >= 8) else { bail!("bad PKCS#1 padding") };
        Ok(em[2 + sep + 1..].to_vec())
    }

    /// `-----BEGIN PUBLIC KEY-----` (SubjectPublicKeyInfo), as python-kasa sends.
    pub fn public_pem(&self) -> String {
        let rsa_pub = der(0x30, &[der_int(&self.n), der_int(&self.e)].concat());
        let alg = der(0x30, &[der(0x06, &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01]), vec![0x05, 0x00]].concat());
        let spki = der(0x30, &[alg, der(0x03, &[&[0u8][..], &rsa_pub].concat())].concat());
        let b64 = base64::engine::general_purpose::STANDARD.encode(spki);
        let lines: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
        format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", lines.join("\n"))
    }
}

/// RSAES-PKCS1-v1_5 encrypt (what the device does; used by tests / fakes).
#[cfg(test)]
pub fn encrypt(n: &BigUint, e: &BigUint, msg: &[u8]) -> Vec<u8> {
    let k = (n.bits() as usize).div_ceil(8);
    let mut em = vec![0u8, 2];
    em.extend((0..k - msg.len() - 3).map(|_| (rand::random::<u8>() % 255) + 1));
    em.push(0);
    em.extend(msg);
    let c = BigUint::from_bytes_be(&em).modpow(e, n).to_bytes_be();
    [vec![0u8; k - c.len()], c].concat()
}

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let l = body.len();
    if l < 128 {
        v.push(l as u8);
    } else {
        let lb: Vec<u8> = l.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        v.push(0x80 | lb.len() as u8);
        v.extend(lb);
    }
    v.extend(body);
    v
}

fn der_int(n: &BigUint) -> Vec<u8> {
    let mut b = n.to_bytes_be();
    if b[0] & 0x80 != 0 {
        b.insert(0, 0);
    }
    der(0x02, &b)
}

/// Parse an SPKI PEM back to (n, e) — the device side of the handshake (tests / fakes).
#[cfg(test)]
pub fn parse_public_pem(pem: &str) -> Option<(BigUint, BigUint)> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let d = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    // Read TLV headers, descending into SEQUENCE / BIT STRING, collecting INTEGERs.
    fn tlv(d: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let (tag, mut l, mut i) = (d[0], d[1] as usize, 2);
        if l & 0x80 != 0 {
            let nb = l & 0x7f;
            l = d.get(2..2 + nb)?.iter().fold(0, |a, b| a << 8 | *b as usize);
            i += nb;
        }
        Some((tag, d.get(i..i + l)?, &d[i + l..]))
    }
    fn walk(mut d: &[u8], ints: &mut Vec<BigUint>) -> Option<()> {
        while !d.is_empty() {
            let (tag, body, rest) = tlv(d)?;
            match tag {
                0x30 => walk(body, ints)?,
                0x03 => walk(&body[1..], ints)?,
                0x02 => ints.push(BigUint::from_bytes_be(body)),
                _ => {}
            }
            d = rest;
        }
        Some(())
    }
    let mut ints = vec![];
    walk(&d, &mut ints)?;
    Some((ints.first()?.clone(), ints.get(1)?.clone()))
}
