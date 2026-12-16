//! HAP pairing: pair-setup (SRP + Ed25519 exchange of long-term keys),
//! pair-verify (X25519 session + signatures) and `/pairings` management.
//! Pure state machines over [`Persist`]; the server does I/O and persistence.
//!
//! Secrets (`ltsk`, setup code, controller keys) live only in [`Persist`],
//! which deliberately has no `Debug` impl so it cannot end up in logs.

use super::crypto::{hkdf, open, seal};
use super::srp;
use super::tlv::{self, Tlv};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha512;
use std::collections::BTreeMap;

pub const MAX_PAIRINGS: usize = 16;

/// Failed pair-setup attempts (wrong code) after which the accessory answers
/// MaxTries until the pairing is reset (HAP spec §5.6.1).
pub const MAX_SETUP_TRIES: u32 = 100;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Controller {
    /// Ed25519 long-term public key (hex).
    pub ltpk: String,
    pub admin: bool,
}

/// Persisted bridge identity + pairings + stable accessory ids (storage key
/// `homekit/<entry_id>`, never part of the entry options).
#[derive(Clone, Serialize, Deserialize)]
pub struct Persist {
    /// Accessory pairing id `XX:XX:XX:XX:XX:XX` (mDNS `id`).
    pub pairing_id: String,
    /// Ed25519 long-term secret key seed (hex).
    pub ltsk: String,
    /// `XXX-XX-XXX`
    pub setup_code: String,
    /// 4 chars [0-9A-Z] (setup hash / QR).
    pub setup_id: String,
    #[serde(default = "one")]
    pub config_num: u32,
    #[serde(default)]
    pub config_hash: String,
    #[serde(default)]
    pub pairings: BTreeMap<String, Controller>,
    #[serde(default)]
    pub aids: BTreeMap<String, u64>,
    #[serde(default = "two")]
    pub next_aid: u64,
    /// Failed pair-setup proofs since the last reset / successful pairing.
    #[serde(default)]
    pub failed_setups: u32,
    /// Admins were told that sensitive accessories exposed before #48 are now withheld.
    #[serde(default)]
    pub withheld_notice: bool,
}

fn one() -> u32 {
    1
}
fn two() -> u64 {
    2
}

/// Setup codes Apple rejects (HAP spec §5.6.1 / HAP-NodeJS list).
const INVALID_CODES: &[&str] = &[
    "000-00-000",
    "111-11-111",
    "222-22-222",
    "333-33-333",
    "444-44-444",
    "555-55-555",
    "666-66-666",
    "777-77-777",
    "888-88-888",
    "999-99-999",
    "123-45-678",
    "876-54-321",
];

impl Persist {
    pub fn generate() -> Self {
        let mut rng = rand::rngs::OsRng;
        let mut id = [0u8; 6];
        rng.fill_bytes(&mut id);
        let mut seed = [0u8; 32];
        rng.fill_bytes(&mut seed);
        let code = loop {
            let n = rng.next_u32() % 100_000_000;
            let s = format!("{:03}-{:02}-{:03}", n / 100_000, (n / 1000) % 100, n % 1000);
            if !INVALID_CODES.contains(&s.as_str()) {
                break s;
            }
        };
        const ALPHA: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let setup_id: String = (0..4).map(|_| ALPHA[(rng.next_u32() % 36) as usize] as char).collect();
        Self {
            pairing_id: id.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"),
            ltsk: hex::encode(seed),
            setup_code: code,
            setup_id,
            config_num: 1,
            config_hash: String::new(),
            pairings: BTreeMap::new(),
            aids: BTreeMap::new(),
            next_aid: 2,
            failed_setups: 0,
            withheld_notice: false,
        }
    }

    pub fn signing_key(&self) -> SigningKey {
        let mut seed = [0u8; 32];
        if let Ok(b) = hex::decode(&self.ltsk) {
            if b.len() == 32 {
                seed.copy_from_slice(&b);
            }
        }
        SigningKey::from_bytes(&seed)
    }

    pub fn is_paired(&self) -> bool {
        !self.pairings.is_empty()
    }

    /// New identity (pairing id, keys, setup code) and no pairings: controllers
    /// see a brand-new accessory. Stable AIDs are kept.
    pub fn reset(&mut self) {
        let fresh = Self::generate();
        self.pairing_id = fresh.pairing_id;
        self.ltsk = fresh.ltsk;
        self.setup_code = fresh.setup_code;
        self.setup_id = fresh.setup_id;
        self.pairings.clear();
        self.failed_setups = 0;
    }

    /// `X-HM://` setup payload for the QR code (HAP spec §5.6.2 / HAP-NodeJS).
    pub fn setup_uri(&self, category: u8) -> String {
        let code: u64 = self.setup_code.replace('-', "").parse().unwrap_or(0);
        // version 0 | reserved 0 | category (8 bits) | flags: IP (bit 28 → value 2<<27) | code (27 bits)
        let payload: u64 = ((category as u64) << 31) | (1 << 28) | (code & 0x7FF_FFFF);
        const ALPHA: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut n = payload;
        let mut s = Vec::new();
        for _ in 0..9 {
            s.push(ALPHA[(n % 36) as usize]);
            n /= 36;
        }
        s.reverse();
        format!("X-HM://{}{}", String::from_utf8(s).unwrap_or_default(), self.setup_id)
    }
}

fn err(state: u8, e: u8) -> Vec<u8> {
    tlv::encode(&[(tlv::STATE, &[state]), (tlv::ERROR, &[e])])
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b
}

/// Per-connection pair-setup progress.
pub struct SetupSession {
    srp: srp::Server<Sha512>,
    key: Option<Vec<u8>>,
}

pub enum SetupOutcome {
    /// Reply; `paired` = a controller was added (persist + update mDNS);
    /// `changed` = [`Persist`] changed otherwise (failure counter): persist.
    Reply { body: Vec<u8>, paired: bool, changed: bool },
}

/// One pair-setup step. `sess` carries state between M1/M3/M5 of a connection.
pub fn pair_setup(p: &mut Persist, sess: &mut Option<SetupSession>, body: &[u8]) -> SetupOutcome {
    pair_setup_with(p, sess, body, random::<16>(), random::<32>())
}

pub fn pair_setup_with(p: &mut Persist, sess: &mut Option<SetupSession>, body: &[u8], salt: [u8; 16], b: [u8; 32]) -> SetupOutcome {
    let reply = |body| SetupOutcome::Reply { body, paired: false, changed: false };
    let Ok(req) = Tlv::parse(body) else { return reply(err(2, tlv::ERR_UNKNOWN)) };
    match req.byte(tlv::STATE) {
        Some(1) => {
            if p.is_paired() {
                return reply(err(2, tlv::ERR_UNAVAILABLE));
            }
            if p.failed_setups >= MAX_SETUP_TRIES {
                return reply(err(2, tlv::ERR_MAX_TRIES));
            }
            let server = srp::Server::<Sha512>::new(srp::Group::hap(), "Pair-Setup", &p.setup_code, &salt, &b);
            let pk = server.public_key();
            *sess = Some(SetupSession { srp: server, key: None });
            reply(tlv::encode(&[(tlv::STATE, &[2]), (tlv::SALT, &salt), (tlv::PUBLIC_KEY, &pk)]))
        }
        Some(3) => {
            let (Some(s), Some(a), Some(m1)) = (sess.as_mut(), req.get(tlv::PUBLIC_KEY), req.get(tlv::PROOF)) else {
                return reply(err(4, tlv::ERR_UNKNOWN));
            };
            match s.srp.verify(a, m1) {
                Some(m2) => {
                    s.key = s.srp.session_key().map(<[u8]>::to_vec);
                    reply(tlv::encode(&[(tlv::STATE, &[4]), (tlv::PROOF, &m2)]))
                }
                None => {
                    *sess = None;
                    p.failed_setups = p.failed_setups.saturating_add(1);
                    SetupOutcome::Reply { body: err(4, tlv::ERR_AUTHENTICATION), paired: false, changed: true }
                }
            }
        }
        Some(5) => {
            let Some(k) = sess.as_ref().and_then(|s| s.key.clone()) else { return reply(err(6, tlv::ERR_UNKNOWN)) };
            *sess = None;
            let enc_key = hkdf(&k, b"Pair-Setup-Encrypt-Salt", b"Pair-Setup-Encrypt-Info");
            let Some(plain) = req.get(tlv::ENCRYPTED_DATA).and_then(|d| open(&enc_key, b"PS-Msg05", d)) else {
                return reply(err(6, tlv::ERR_AUTHENTICATION));
            };
            let Ok(sub) = Tlv::parse(&plain) else { return reply(err(6, tlv::ERR_UNKNOWN)) };
            let (Some(id), Some(ltpk), Some(sig)) = (sub.get(tlv::IDENTIFIER), sub.get(tlv::PUBLIC_KEY), sub.get(tlv::SIGNATURE)) else {
                return reply(err(6, tlv::ERR_UNKNOWN));
            };
            let x = hkdf(&k, b"Pair-Setup-Controller-Sign-Salt", b"Pair-Setup-Controller-Sign-Info");
            let info = [&x[..], id, ltpk].concat();
            if !verify_sig(ltpk, &info, sig) {
                return reply(err(6, tlv::ERR_AUTHENTICATION));
            }
            let Ok(id) = std::str::from_utf8(id) else { return reply(err(6, tlv::ERR_UNKNOWN)) };
            p.pairings.insert(id.to_owned(), Controller { ltpk: hex::encode(ltpk), admin: true });
            p.failed_setups = 0;
            let sk = p.signing_key();
            let our_pk = sk.verifying_key().to_bytes();
            let ax = hkdf(&k, b"Pair-Setup-Accessory-Sign-Salt", b"Pair-Setup-Accessory-Sign-Info");
            let info = [&ax[..], p.pairing_id.as_bytes(), &our_pk].concat();
            let sig = sk.sign(&info).to_bytes();
            let sub = tlv::encode(&[(tlv::IDENTIFIER, p.pairing_id.as_bytes()), (tlv::PUBLIC_KEY, &our_pk), (tlv::SIGNATURE, &sig)]);
            let enc = seal(&enc_key, b"PS-Msg06", &sub);
            SetupOutcome::Reply { body: tlv::encode(&[(tlv::STATE, &[6]), (tlv::ENCRYPTED_DATA, &enc)]), paired: true, changed: true }
        }
        _ => reply(err(2, tlv::ERR_UNKNOWN)),
    }
}

fn verify_sig(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let (Ok(pk), Ok(sig)) = (<[u8; 32]>::try_from(pk), <[u8; 64]>::try_from(sig)) else { return false };
    let Ok(vk) = VerifyingKey::from_bytes(&pk) else { return false };
    vk.verify(msg, &Signature::from_bytes(&sig)).is_ok()
}

/// Per-connection pair-verify progress.
pub struct VerifySession {
    shared: [u8; 32],
    our_pub: [u8; 32],
    their_pub: [u8; 32],
}

/// Established session: keys for both directions + who the controller is.
pub struct Verified {
    /// Decrypts controller → accessory.
    pub read_key: [u8; 32],
    /// Encrypts accessory → controller.
    pub write_key: [u8; 32],
    pub controller: String,
    pub shared: [u8; 32],
}

pub fn pair_verify(p: &Persist, sess: &mut Option<VerifySession>, body: &[u8]) -> (Vec<u8>, Option<Verified>) {
    pair_verify_with(p, sess, body, random::<32>())
}

pub fn pair_verify_with(p: &Persist, sess: &mut Option<VerifySession>, body: &[u8], eph: [u8; 32]) -> (Vec<u8>, Option<Verified>) {
    let Ok(req) = Tlv::parse(body) else { return (err(2, tlv::ERR_UNKNOWN), None) };
    match req.byte(tlv::STATE) {
        Some(1) => {
            let Some(their) = req.get(tlv::PUBLIC_KEY).and_then(|k| <[u8; 32]>::try_from(k).ok()) else {
                return (err(2, tlv::ERR_UNKNOWN), None);
            };
            let secret = x25519_dalek::StaticSecret::from(eph);
            let our_pub = x25519_dalek::PublicKey::from(&secret).to_bytes();
            let shared = secret.diffie_hellman(&x25519_dalek::PublicKey::from(their)).to_bytes();
            let info = [&our_pub[..], p.pairing_id.as_bytes(), &their].concat();
            let sig = p.signing_key().sign(&info).to_bytes();
            let sub = tlv::encode(&[(tlv::IDENTIFIER, p.pairing_id.as_bytes()), (tlv::SIGNATURE, &sig)]);
            let key = hkdf(&shared, b"Pair-Verify-Encrypt-Salt", b"Pair-Verify-Encrypt-Info");
            let enc = seal(&key, b"PV-Msg02", &sub);
            *sess = Some(VerifySession { shared, our_pub, their_pub: their });
            (tlv::encode(&[(tlv::STATE, &[2]), (tlv::PUBLIC_KEY, &our_pub), (tlv::ENCRYPTED_DATA, &enc)]), None)
        }
        Some(3) => {
            let Some(s) = sess.take() else { return (err(4, tlv::ERR_UNKNOWN), None) };
            let key = hkdf(&s.shared, b"Pair-Verify-Encrypt-Salt", b"Pair-Verify-Encrypt-Info");
            let Some(plain) = req.get(tlv::ENCRYPTED_DATA).and_then(|d| open(&key, b"PV-Msg03", d)) else {
                return (err(4, tlv::ERR_AUTHENTICATION), None);
            };
            let Ok(sub) = Tlv::parse(&plain) else { return (err(4, tlv::ERR_UNKNOWN), None) };
            let (Some(id), Some(sig)) = (sub.get(tlv::IDENTIFIER), sub.get(tlv::SIGNATURE)) else {
                return (err(4, tlv::ERR_UNKNOWN), None);
            };
            let Some(ctrl) = std::str::from_utf8(id).ok().and_then(|i| p.pairings.get(i)) else {
                return (err(4, tlv::ERR_AUTHENTICATION), None);
            };
            let ltpk = hex::decode(&ctrl.ltpk).unwrap_or_default();
            let info = [&s.their_pub[..], id, &s.our_pub].concat();
            if !verify_sig(&ltpk, &info, sig) {
                return (err(4, tlv::ERR_AUTHENTICATION), None);
            }
            let v = Verified {
                read_key: hkdf(&s.shared, b"Control-Salt", b"Control-Write-Encryption-Key"),
                write_key: hkdf(&s.shared, b"Control-Salt", b"Control-Read-Encryption-Key"),
                controller: String::from_utf8_lossy(id).into_owned(),
                shared: s.shared,
            };
            (tlv::encode(&[(tlv::STATE, &[4])]), Some(v))
        }
        _ => (err(2, tlv::ERR_UNKNOWN), None),
    }
}

pub enum PairingsOutcome {
    Reply(Vec<u8>),
    /// Persist; controllers in `removed` must be disconnected.
    Changed {
        body: Vec<u8>,
        removed: Vec<String>,
    },
}

/// `POST /pairings` from a verified session of `controller`.
pub fn pairings(p: &mut Persist, controller: &str, body: &[u8]) -> PairingsOutcome {
    let Ok(req) = Tlv::parse(body) else { return PairingsOutcome::Reply(err(2, tlv::ERR_UNKNOWN)) };
    if req.byte(tlv::STATE) != Some(1) {
        return PairingsOutcome::Reply(err(2, tlv::ERR_UNKNOWN));
    }
    if !p.pairings.get(controller).is_some_and(|c| c.admin) {
        return PairingsOutcome::Reply(err(2, tlv::ERR_AUTHENTICATION));
    }
    let ok = || tlv::encode(&[(tlv::STATE, &[2])]);
    match req.byte(tlv::METHOD) {
        Some(3) => {
            let (Some(id), Some(pk)) = (req.get(tlv::IDENTIFIER).and_then(|i| std::str::from_utf8(i).ok()), req.get(tlv::PUBLIC_KEY)) else {
                return PairingsOutcome::Reply(err(2, tlv::ERR_UNKNOWN));
            };
            let admin = req.byte(tlv::PERMISSIONS) == Some(1);
            let full = p.pairings.len() >= MAX_PAIRINGS;
            match p.pairings.get_mut(id) {
                Some(c) if c.ltpk != hex::encode(pk) => return PairingsOutcome::Reply(err(2, tlv::ERR_UNKNOWN)),
                Some(c) => c.admin = admin,
                None if full => return PairingsOutcome::Reply(err(2, tlv::ERR_MAX_PEERS)),
                None => {
                    p.pairings.insert(id.to_owned(), Controller { ltpk: hex::encode(pk), admin });
                }
            }
            PairingsOutcome::Changed { body: ok(), removed: vec![] }
        }
        Some(4) => {
            let Some(id) = req.get(tlv::IDENTIFIER).and_then(|i| std::str::from_utf8(i).ok()) else {
                return PairingsOutcome::Reply(err(2, tlv::ERR_UNKNOWN));
            };
            let mut removed = vec![];
            if p.pairings.remove(id).is_some() {
                removed.push(id.to_owned());
            }
            // No admin left: the accessory is unpaired (HAP spec §5.11).
            if !p.pairings.values().any(|c| c.admin) {
                removed.extend(std::mem::take(&mut p.pairings).into_keys());
            }
            PairingsOutcome::Changed { body: ok(), removed }
        }
        Some(5) => {
            let mut items: Vec<(u8, Vec<u8>)> = vec![(tlv::STATE, vec![2])];
            for (i, (id, c)) in p.pairings.iter().enumerate() {
                if i > 0 {
                    items.push((tlv::SEPARATOR, vec![]));
                }
                items.push((tlv::IDENTIFIER, id.as_bytes().to_vec()));
                items.push((tlv::PUBLIC_KEY, hex::decode(&c.ltpk).unwrap_or_default()));
                items.push((tlv::PERMISSIONS, vec![u8::from(c.admin)]));
            }
            let refs: Vec<(u8, &[u8])> = items.iter().map(|(t, v)| (*t, v.as_slice())).collect();
            PairingsOutcome::Reply(tlv::encode(&refs))
        }
        _ => PairingsOutcome::Reply(err(2, tlv::ERR_UNKNOWN)),
    }
}
