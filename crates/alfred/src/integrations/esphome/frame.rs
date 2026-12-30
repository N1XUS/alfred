//! ESPHome API framing: plaintext (`0x00 varint(len) varint(type) data`) and
//! Noise (`Noise_NNpsk0_25519_ChaChaPoly_SHA256`; frames `0x01 u16be(len)`,
//! encrypted payload `u16be(type) u16be(len) data`).

use anyhow::{anyhow, bail, Result};
use snow::StatelessTransportState;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const NOISE_PARAMS: &str = "Noise_NNpsk0_25519_ChaChaPoly_SHA256";
pub const PROLOGUE: &[u8] = b"NoiseAPIInit\x00\x00";
/// Biggest message we accept (protects small devices from garbage lengths).
const MAX_FRAME: usize = 512 * 1024;
const NOISE_HELLO: &[u8] = &[0x01, 0x00, 0x00];

#[derive(Clone)]
pub enum Codec {
    Plain,
    Noise(Arc<StatelessTransportState>),
}

pub fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

async fn read_varint<R: AsyncRead + Unpin>(r: &mut R) -> Result<u64> {
    let mut v: u64 = 0;
    for shift in (0..64).step_by(7) {
        let b = r.read_u8().await?;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    bail!("varint too long")
}

/// Read one raw Noise frame (`0x01 u16be len payload`).
pub(super) async fn read_noise_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>> {
    let mut h = [0u8; 3];
    r.read_exact(&mut h).await?;
    match h[0] {
        0x01 => {}
        0x00 => bail!("device does not use encryption: remove the encryption key"),
        b => bail!("invalid frame indicator {b:#04x}"),
    }
    let len = usize::from(u16::from_be_bytes([h[1], h[2]]));
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

pub(super) async fn write_noise_frame<W: AsyncWrite + Unpin>(w: &mut W, payload: &[u8]) -> Result<()> {
    let len = u16::try_from(payload.len()).map_err(|_| anyhow!("frame too large"))?;
    let mut out = Vec::with_capacity(payload.len() + 3);
    out.push(0x01);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    w.write_all(&out).await?;
    w.flush().await?;
    Ok(())
}

pub struct FrameReader<R> {
    r: R,
    codec: Codec,
    nonce: u64,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(r: R, codec: Codec) -> Self {
        Self { r, codec, nonce: 0 }
    }

    /// Next message: (type, protobuf bytes).
    pub async fn recv(&mut self) -> Result<(u16, Vec<u8>)> {
        match &self.codec {
            Codec::Plain => {
                let b = self.r.read_u8().await?;
                match b {
                    0x00 => {}
                    0x01 => bail!("device requires encryption: set the encryption key"),
                    b => bail!("invalid frame indicator {b:#04x}"),
                }
                let len = read_varint(&mut self.r).await? as usize;
                let ty = read_varint(&mut self.r).await?;
                if len > MAX_FRAME {
                    bail!("frame too large ({len} bytes)");
                }
                let mut data = vec![0u8; len];
                self.r.read_exact(&mut data).await?;
                Ok((u16::try_from(ty).map_err(|_| anyhow!("invalid message type"))?, data))
            }
            Codec::Noise(ts) => {
                let ct = read_noise_frame(&mut self.r).await?;
                let mut pt = vec![0u8; ct.len()];
                let n = ts.read_message(self.nonce, &ct, &mut pt).map_err(|e| anyhow!("decrypt: {e}"))?;
                self.nonce += 1;
                if n < 4 {
                    bail!("short encrypted frame");
                }
                let ty = u16::from_be_bytes([pt[0], pt[1]]);
                let len = usize::from(u16::from_be_bytes([pt[2], pt[3]]));
                if 4 + len > n {
                    bail!("encrypted frame length mismatch");
                }
                Ok((ty, pt[4..4 + len].to_vec()))
            }
        }
    }
}

pub struct FrameWriter<W> {
    w: W,
    codec: Codec,
    nonce: u64,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    pub fn new(w: W, codec: Codec) -> Self {
        Self { w, codec, nonce: 0 }
    }

    pub async fn send(&mut self, ty: u16, data: &[u8]) -> Result<()> {
        match &self.codec {
            Codec::Plain => {
                let mut out = Vec::with_capacity(data.len() + 8);
                out.push(0x00);
                encode_varint(data.len() as u64, &mut out);
                encode_varint(u64::from(ty), &mut out);
                out.extend_from_slice(data);
                self.w.write_all(&out).await?;
                self.w.flush().await?;
                Ok(())
            }
            Codec::Noise(ts) => {
                let len = u16::try_from(data.len()).map_err(|_| anyhow!("message too large"))?;
                let mut pt = Vec::with_capacity(data.len() + 4);
                pt.extend_from_slice(&ty.to_be_bytes());
                pt.extend_from_slice(&len.to_be_bytes());
                pt.extend_from_slice(data);
                let mut ct = vec![0u8; pt.len() + 16];
                let n = ts.write_message(self.nonce, &pt, &mut ct).map_err(|e| anyhow!("encrypt: {e}"))?;
                self.nonce += 1;
                write_noise_frame(&mut self.w, &ct[..n]).await
            }
        }
    }
}

/// Decode a base64 ESPHome encryption key (32 bytes).
pub fn parse_psk(key: &str) -> Result<[u8; 32]> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(key.trim()).map_err(|_| anyhow!("encryption key is not valid base64"))?;
    bytes.try_into().map_err(|_| anyhow!("encryption key must be 32 bytes (base64)"))
}

/// Client side of the Noise handshake. Returns the transport state and the
/// device name from the server hello.
pub async fn client_handshake<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, psk: &[u8; 32]) -> Result<(StatelessTransportState, String)> {
    let params = NOISE_PARAMS.parse().map_err(|e| anyhow!("noise params: {e:?}"))?;
    let mut hs = snow::Builder::new(params).psk(0, psk).prologue(PROLOGUE).build_initiator().map_err(|e| anyhow!("noise: {e}"))?;
    let mut buf = vec![0u8; 1024];
    let n = hs.write_message(&[], &mut buf).map_err(|e| anyhow!("noise: {e}"))?;
    let mut frame = Vec::with_capacity(n + 1);
    frame.push(0x00);
    frame.extend_from_slice(&buf[..n]);
    let len = u16::try_from(frame.len()).map_err(|_| anyhow!("handshake too large"))?;
    let mut out = NOISE_HELLO.to_vec();
    out.push(0x01);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&frame);
    s.write_all(&out).await?;
    s.flush().await?;

    let hello = read_noise_frame(s).await?;
    if hello.first() != Some(&0x01) {
        bail!("device chose unsupported encryption protocol");
    }
    let name = hello[1..].split(|b| *b == 0).next().map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();

    let resp = read_noise_frame(s).await?;
    match resp.first() {
        Some(0) => {}
        Some(_) => bail!("handshake rejected: {}", String::from_utf8_lossy(&resp[1..])),
        None => bail!("empty handshake response"),
    }
    hs.read_message(&resp[1..], &mut buf).map_err(|_| anyhow!("handshake failed: wrong encryption key?"))?;
    let ts = hs.into_stateless_transport_mode().map_err(|e| anyhow!("noise: {e}"))?;
    Ok((ts, name))
}

/// Device side of the handshake (used by the in-test fake device).
#[cfg(test)]
pub async fn server_handshake<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, psk: &[u8; 32], name: &str) -> Result<StatelessTransportState> {
    let params = NOISE_PARAMS.parse().map_err(|e| anyhow!("noise params: {e:?}"))?;
    let mut hs = snow::Builder::new(params).psk(0, psk).prologue(PROLOGUE).build_responder().map_err(|e| anyhow!("noise: {e}"))?;
    let hello = read_noise_frame(s).await?;
    if !hello.is_empty() {
        bail!("expected empty client hello");
    }
    let init = read_noise_frame(s).await?;
    if init.first() != Some(&0) {
        bail!("bad handshake indicator");
    }
    let mut buf = vec![0u8; 1024];
    let mut server_hello = vec![0x01];
    server_hello.extend_from_slice(name.as_bytes());
    server_hello.push(0);
    write_noise_frame(s, &server_hello).await?;
    if hs.read_message(&init[1..], &mut buf).is_err() {
        write_noise_frame(s, b"\x01Handshake MAC failure").await?;
        bail!("client used the wrong key");
    }
    let n = hs.write_message(&[], &mut buf).map_err(|e| anyhow!("noise: {e}"))?;
    let mut resp = vec![0x00];
    resp.extend_from_slice(&buf[..n]);
    write_noise_frame(s, &resp).await?;
    hs.into_stateless_transport_mode().map_err(|e| anyhow!("noise: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn plaintext_roundtrip_and_varints() {
        let (a, b) = tokio::io::duplex(4096);
        let mut w = FrameWriter::new(a, Codec::Plain);
        let mut r = FrameReader::new(b, Codec::Plain);
        let big = vec![7u8; 300];
        w.send(2, b"hi").await.unwrap();
        w.send(300, &big).await.unwrap();
        assert_eq!(r.recv().await.unwrap(), (2, b"hi".to_vec()));
        assert_eq!(r.recv().await.unwrap(), (300, big));
        let mut v = vec![];
        encode_varint(300, &mut v);
        assert_eq!(v, vec![0xac, 0x02]);
    }

    #[tokio::test]
    async fn noise_handshake_and_transport() {
        let psk = [9u8; 32];
        let (mut a, mut b) = tokio::io::duplex(65536);
        let server = tokio::spawn(async move {
            let ts = server_handshake(&mut b, &psk, "dev").await.unwrap();
            let ts = Arc::new(ts);
            let (rh, wh) = tokio::io::split(b);
            let mut r = FrameReader::new(rh, Codec::Noise(ts.clone()));
            let mut w = FrameWriter::new(wh, Codec::Noise(ts));
            for _ in 0..2 {
                let (t, d) = r.recv().await.unwrap();
                w.send(t + 1, &d).await.unwrap();
            }
        });
        let (ts, name) = client_handshake(&mut a, &psk).await.unwrap();
        assert_eq!(name, "dev");
        let ts = Arc::new(ts);
        let (rh, wh) = tokio::io::split(a);
        let mut r = FrameReader::new(rh, Codec::Noise(ts.clone()));
        let mut w = FrameWriter::new(wh, Codec::Noise(ts));
        w.send(7, b"ping").await.unwrap();
        w.send(1, b"").await.unwrap();
        assert_eq!(r.recv().await.unwrap(), (8, b"ping".to_vec()));
        assert_eq!(r.recv().await.unwrap(), (2, vec![]));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn wrong_key_and_mode_mismatch_are_errors() {
        let (mut a, mut b) = tokio::io::duplex(65536);
        tokio::spawn(async move {
            let _ = server_handshake(&mut b, &[1u8; 32], "dev").await;
        });
        let err = client_handshake(&mut a, &[2u8; 32]).await.unwrap_err();
        assert!(err.to_string().contains("rejected") || err.to_string().contains("wrong"), "{err}");

        // Plaintext client talking to an encrypted device.
        let (a, mut b) = tokio::io::duplex(1024);
        b.write_all(&[0x01, 0x00, 0x00]).await.unwrap();
        let mut r = FrameReader::new(a, Codec::Plain);
        assert!(r.recv().await.unwrap_err().to_string().contains("requires encryption"));
        assert_eq!(parse_psk("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap(), [0u8; 32]);
        assert!(parse_psk("c2hvcnQ=").is_err());
    }
}
