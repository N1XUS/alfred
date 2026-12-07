//! SRP-6a server (RFC 5054) with HAP's choices: 3072-bit group, g = 5,
//! SHA-512, `K = H(PAD(S))`, `M1 = H(H(N) xor H(g) | H(I) | s | PAD(A) | PAD(B) | K)`,
//! `M2 = H(PAD(A) | M1 | K)`. Generic over the hash and group so the RFC 5054
//! test vectors (SHA-1, 1024-bit) exercise the same code.

use num_bigint::BigUint;
use sha2::Digest;
use std::marker::PhantomData;

/// RFC 5054 3072-bit group (HAP).
pub const N_3072: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";

#[derive(Clone)]
pub struct Group {
    pub n: BigUint,
    pub g: BigUint,
}

impl Group {
    pub fn from_hex(n: &str, g: u32) -> Self {
        Self { n: BigUint::parse_bytes(n.as_bytes(), 16).expect("valid group prime"), g: BigUint::from(g) }
    }
    pub fn hap() -> Self {
        Self::from_hex(N_3072, 5)
    }
    pub fn modulus_len(&self) -> usize {
        self.n.to_bytes_be().len()
    }
    /// Left-pad to the modulus length.
    pub fn pad(&self, x: &BigUint) -> Vec<u8> {
        let b = x.to_bytes_be();
        let mut out = vec![0u8; self.modulus_len().saturating_sub(b.len())];
        out.extend(b);
        out
    }
}

fn h<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
    let mut d = D::new();
    for p in parts {
        d.update(p);
    }
    d.finalize().to_vec()
}

/// `k = H(N | PAD(g))`
pub fn k<D: Digest>(grp: &Group) -> BigUint {
    BigUint::from_bytes_be(&h::<D>(&[&grp.n.to_bytes_be(), &grp.pad(&grp.g)]))
}

/// `x = H(s | H(I ":" P))`
pub fn x<D: Digest>(salt: &[u8], user: &str, pass: &str) -> BigUint {
    let inner = h::<D>(&[format!("{user}:{pass}").as_bytes()]);
    BigUint::from_bytes_be(&h::<D>(&[salt, &inner]))
}

/// Verifier `v = g^x mod N`.
pub fn verifier<D: Digest>(grp: &Group, salt: &[u8], user: &str, pass: &str) -> BigUint {
    grp.g.modpow(&x::<D>(salt, user, pass), &grp.n)
}

/// `u = H(PAD(A) | PAD(B))`
pub fn u<D: Digest>(grp: &Group, a_pub: &BigUint, b_pub: &BigUint) -> BigUint {
    BigUint::from_bytes_be(&h::<D>(&[&grp.pad(a_pub), &grp.pad(b_pub)]))
}

/// Server half of one SRP exchange.
pub struct Server<D: Digest> {
    grp: Group,
    user: String,
    salt: Vec<u8>,
    v: BigUint,
    b: BigUint,
    pub b_pub: BigUint,
    key: Option<Vec<u8>>,
    m1: Option<Vec<u8>>,
    a_pub: Option<BigUint>,
    _d: PhantomData<D>,
}

impl<D: Digest> Server<D> {
    /// `b` is the server's private random (≥ 256 bits recommended).
    pub fn new(grp: Group, user: &str, pass: &str, salt: &[u8], b: &[u8]) -> Self {
        let v = verifier::<D>(&grp, salt, user, pass);
        let b = BigUint::from_bytes_be(b);
        let b_pub = (k::<D>(&grp) * &v + grp.g.modpow(&b, &grp.n)) % &grp.n;
        Self { grp, user: user.into(), salt: salt.to_vec(), v, b, b_pub, key: None, m1: None, a_pub: None, _d: PhantomData }
    }

    pub fn public_key(&self) -> Vec<u8> {
        self.grp.pad(&self.b_pub)
    }

    /// Premaster secret `S = (A * v^u)^b mod N`. Rejects `A % N == 0`.
    pub fn premaster(&self, a_pub: &BigUint) -> Option<BigUint> {
        if (a_pub % &self.grp.n) == BigUint::default() {
            return None;
        }
        let u = u::<D>(&self.grp, a_pub, &self.b_pub);
        Some((a_pub * self.v.modpow(&u, &self.grp.n)).modpow(&self.b, &self.grp.n))
    }

    /// Take the client's `A` and proof `M1`; on success returns `M2`.
    pub fn verify(&mut self, a: &[u8], m1: &[u8]) -> Option<Vec<u8>> {
        let a_pub = BigUint::from_bytes_be(a);
        let s = self.premaster(&a_pub)?;
        let key = h::<D>(&[&self.grp.pad(&s)]);
        let hn = h::<D>(&[&self.grp.n.to_bytes_be()]);
        let hg = h::<D>(&[&self.grp.g.to_bytes_be()]);
        let hx: Vec<u8> = hn.iter().zip(&hg).map(|(a, b)| a ^ b).collect();
        let hu = h::<D>(&[self.user.as_bytes()]);
        let expect = h::<D>(&[&hx, &hu, &self.salt, &self.grp.pad(&a_pub), &self.public_key(), &key]);
        if !ct_eq(&expect, m1) {
            return None;
        }
        let m2 = h::<D>(&[&self.grp.pad(&a_pub), &expect, &key]);
        self.key = Some(key);
        self.m1 = Some(expect);
        self.a_pub = Some(a_pub);
        Some(m2)
    }

    /// Session key `K` (after a successful [`verify`](Self::verify)).
    pub fn session_key(&self) -> Option<&[u8]> {
        self.key.as_deref()
    }
}

/// Client side (tests and the in-process controller only).
pub struct Client<D: Digest> {
    grp: Group,
    a: BigUint,
    pub a_pub: BigUint,
    _d: PhantomData<D>,
}

impl<D: Digest> Client<D> {
    pub fn new(grp: Group, a: &[u8]) -> Self {
        let a = BigUint::from_bytes_be(a);
        let a_pub = grp.g.modpow(&a, &grp.n);
        Self { grp, a, a_pub, _d: PhantomData }
    }
    pub fn public_key(&self) -> Vec<u8> {
        self.grp.pad(&self.a_pub)
    }
    /// Premaster `S = (B - k*g^x)^(a + u*x) mod N`.
    pub fn premaster(&self, salt: &[u8], user: &str, pass: &str, b_pub: &BigUint) -> BigUint {
        let n = &self.grp.n;
        let x = x::<D>(salt, user, pass);
        let u = u::<D>(&self.grp, &self.a_pub, b_pub);
        let kv = (k::<D>(&self.grp) * self.grp.g.modpow(&x, n)) % n;
        let base = ((b_pub % n) + n - kv) % n;
        base.modpow(&(&self.a + u * x), n)
    }
    /// Returns `(M1, expected M2, K)`.
    pub fn proof(&self, salt: &[u8], user: &str, pass: &str, b: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let b_pub = BigUint::from_bytes_be(b);
        let s = self.premaster(salt, user, pass, &b_pub);
        let key = h::<D>(&[&self.grp.pad(&s)]);
        let hn = h::<D>(&[&self.grp.n.to_bytes_be()]);
        let hg = h::<D>(&[&self.grp.g.to_bytes_be()]);
        let hx: Vec<u8> = hn.iter().zip(&hg).map(|(a, b)| a ^ b).collect();
        let m1 = h::<D>(&[&hx, &h::<D>(&[user.as_bytes()]), salt, &self.public_key(), &self.grp.pad(&b_pub), &key]);
        let m2 = h::<D>(&[&self.public_key(), &m1, &key]);
        (m1, m2, key)
    }
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
