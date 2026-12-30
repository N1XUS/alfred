//! Firmware over Wi-Fi: ESPHome's update protocol (TCP 3232), always encrypted with the board's key.
//!
//! Hello and features go in the clear, then a Noise handshake whose prologue covers those bytes (so
//! nobody can talk either side out of encryption), then size, MD5 and the image in blocks, each
//! confirmed. The board checks the image, switches to it and restarts.

use super::frame::{read_noise_frame, write_noise_frame, NOISE_PARAMS};
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use md5::{Digest, Md5};
use snow::TransportState;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PORT: u16 = 3232;
const MAGIC: [u8; 5] = [0x6C, 0x26, 0xF7, 0x5C, 0x45];
/// Extended protocol + Noise. No compression and no UDP: both are optional.
const FEATURES: u8 = 0x04 | 0x08;
const SERVER_NOISE: u8 = 0x04;

const OK: u8 = 0x00;
const FEATURE_FLAGS: u8 = 0x48;
const AUTH_OK: u8 = 0x41;
const PREPARE_OK: u8 = 0x42;
const MD5_OK: u8 = 0x43;
const RECEIVE_OK: u8 = 0x44;
const END_OK: u8 = 0x45;
const CHUNK_OK: u8 = 0x47;

/// The board confirms every block of this size.
const BLOCK: usize = 8192;
/// Most plain bytes in one frame (the board's buffer).
const FRAME: usize = 1024;
const TALK: Duration = Duration::from_secs(20);
/// Erasing the flash and a lossy link take their time.
const DATA: Duration = Duration::from_secs(60);

/// What the board answered instead of the expected byte.
fn refusal(code: u8) -> anyhow::Error {
    anyhow!(match code {
        0x81 => "the board could not prepare the update",
        0x83 => "the board could not write its flash",
        0x84 => "the board did not accept the new firmware",
        0x89 => "the firmware is too big for the board",
        0x8A => "the board has no room for a second firmware; install it over USB once",
        0x8B => "the firmware arrived damaged",
        0x8D => "the board rejected the firmware's signature",
        0x95 => "the board is busy with another update",
        _ => return anyhow!("the board refused the update (code {code:#04x})"),
    })
}

/// The encrypted part of the session.
struct Link<S> {
    s: S,
    noise: TransportState,
    /// Decrypted bytes not read yet.
    left: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Link<S> {
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        for part in data.chunks(FRAME) {
            let mut ct = vec![0u8; part.len() + 16];
            let n = self.noise.write_message(part, &mut ct).map_err(|e| anyhow!("encrypt: {e}"))?;
            write_noise_frame(&mut self.s, &ct[..n]).await?;
        }
        Ok(())
    }

    async fn expect(&mut self, want: u8, wait: Duration) -> Result<()> {
        if self.left.is_empty() {
            let ct = tokio::time::timeout(wait, read_noise_frame(&mut self.s)).await.map_err(|_| anyhow!("the board stopped answering"))??;
            let mut pt = vec![0u8; ct.len()];
            let n = self.noise.read_message(&ct, &mut pt).map_err(|e| anyhow!("decrypt: {e}"))?;
            pt.truncate(n);
            self.left = pt;
        }
        ensure!(!self.left.is_empty(), "the board sent an empty answer");
        let got = self.left.remove(0);
        if got != want {
            return Err(refusal(got));
        }
        Ok(())
    }
}

/// Hello, features and handshake.
async fn connect<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, psk: &[u8; 32]) -> Result<(Link<S>, u8)> {
    s.write_all(&MAGIC).await?;
    let mut hello = [0u8; 2];
    s.read_exact(&mut hello).await?;
    if hello[0] != OK {
        return Err(refusal(hello[0]));
    }
    s.write_all(&[FEATURES]).await?;
    let mut flags = [0u8; 2];
    s.read_exact(&mut flags).await?;
    ensure!(flags[0] == FEATURE_FLAGS && flags[1] & SERVER_NOISE != 0, "the board does not offer an encrypted update");

    let prologue = [b"NoiseOTAInit".as_slice(), &MAGIC, &hello, &[FEATURES], &flags].concat();
    let params = NOISE_PARAMS.parse().map_err(|e| anyhow!("noise params: {e:?}"))?;
    let mut hs = snow::Builder::new(params).psk(0, psk).prologue(&prologue).build_initiator().map_err(|e| anyhow!("noise: {e}"))?;
    let mut buf = vec![0u8; 256];
    let n = hs.write_message(&[], &mut buf[1..]).map_err(|e| anyhow!("noise: {e}"))?;
    write_noise_frame(&mut s, &buf[..=n]).await?;
    let answer = read_noise_frame(&mut s).await?;
    match answer.split_first() {
        Some((0, msg)) => hs.read_message(msg, &mut buf).map_err(|_| anyhow!("the board has another key"))?,
        Some((_, why)) => bail!("the board refused the key: {}", String::from_utf8_lossy(why)),
        None => bail!("the board sent an empty answer"),
    };
    let noise = hs.into_transport_mode().map_err(|e| anyhow!("noise: {e}"))?;
    Ok((Link { s, noise, left: vec![] }, hello[1]))
}

/// Send `image` over `s`; `progress` gets percent.
async fn send<S: AsyncRead + AsyncWrite + Unpin>(s: S, psk: &[u8; 32], image: &[u8], progress: impl Fn(u8)) -> Result<()> {
    let (mut l, version) = tokio::time::timeout(TALK, connect(s, psk)).await.map_err(|_| anyhow!("the board did not answer"))??;
    l.expect(AUTH_OK, TALK).await?;
    // Kind of image: the app.
    l.send(&[0]).await?;
    l.send(&u32::try_from(image.len())?.to_be_bytes()).await?;
    l.expect(PREPARE_OK, DATA).await?;
    l.send(hex::encode(Md5::digest(image)).as_bytes()).await?;
    l.expect(MD5_OK, DATA).await?;
    let mut sent = 0;
    for block in image.chunks(BLOCK) {
        l.send(block).await?;
        if version >= 2 {
            l.expect(CHUNK_OK, DATA).await?;
        }
        sent += block.len();
        progress((sent * 100 / image.len()) as u8);
    }
    l.expect(RECEIVE_OK, DATA).await?;
    l.expect(END_OK, DATA).await?;
    // It restarts either way.
    let _ = l.send(&[OK]).await;
    Ok(())
}

/// Install `image` on the board at `host`. It restarts by itself afterwards.
pub async fn install(host: &str, port: u16, psk: &[u8; 32], image: &[u8], progress: impl Fn(u8)) -> Result<()> {
    ensure!(!image.is_empty(), "the firmware is empty");
    let s = tokio::time::timeout(TALK, TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("the board did not answer"))?
        .context("the board does not take updates")?;
    s.set_nodelay(true)?;
    send(s, psk, image, progress).await
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    /// The board's side of one update; returns the image, or what it refused.
    pub async fn board<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, psk: &[u8; 32], refuse: Option<u8>) -> Result<Vec<u8>> {
        let mut magic = [0u8; 5];
        s.read_exact(&mut magic).await?;
        assert_eq!(magic, MAGIC);
        s.write_all(&[OK, 2]).await?;
        let f = s.read_u8().await?;
        // UDP is offered to everyone; this client must not take it up.
        let flags = [FEATURE_FLAGS, SERVER_NOISE | 0x10];
        s.write_all(&flags).await?;
        let prologue = [b"NoiseOTAInit".as_slice(), &MAGIC, &[OK, 2, f], &flags].concat();
        let mut hs = snow::Builder::new(NOISE_PARAMS.parse().unwrap()).psk(0, psk).prologue(&prologue).build_responder().unwrap();
        let first = read_noise_frame(&mut s).await?;
        let mut buf = vec![0u8; 256];
        if hs.read_message(&first[1..], &mut buf).is_err() {
            write_noise_frame(&mut s, b"\x01Handshake MAC failure").await?;
            bail!("wrong key");
        }
        let n = hs.write_message(&[], &mut buf[1..]).unwrap();
        buf[0] = 0;
        write_noise_frame(&mut s, &buf[..=n]).await?;
        let mut l = Link { s, noise: hs.into_transport_mode().unwrap(), left: vec![] };
        l.send(&[AUTH_OK]).await?;
        let mut data = vec![];
        async fn take<S: AsyncRead + AsyncWrite + Unpin>(l: &mut Link<S>, data: &mut Vec<u8>, n: usize) -> Result<Vec<u8>> {
            while data.len() < n {
                let ct = read_noise_frame(&mut l.s).await?;
                assert!(ct.len() <= FRAME + 16);
                let mut pt = vec![0u8; ct.len()];
                let n = l.noise.read_message(&ct, &mut pt).unwrap();
                data.extend(&pt[..n]);
            }
            Ok(data.drain(..n).collect())
        }
        assert_eq!(take(&mut l, &mut data, 1).await?, [0]);
        let size = u32::from_be_bytes(take(&mut l, &mut data, 4).await?.try_into().unwrap()) as usize;
        if let Some(code) = refuse {
            l.send(&[code]).await?;
            bail!("refused");
        }
        l.send(&[PREPARE_OK]).await?;
        let md5 = take(&mut l, &mut data, 32).await?;
        l.send(&[MD5_OK]).await?;
        let mut image = vec![];
        while image.len() < size {
            image.extend(take(&mut l, &mut data, BLOCK.min(size - image.len())).await?);
            l.send(&[CHUNK_OK]).await?;
        }
        assert_eq!(hex::encode(Md5::digest(&image)).as_bytes(), md5);
        l.send(&[RECEIVE_OK, END_OK]).await?;
        assert_eq!(take(&mut l, &mut data, 1).await?, [OK]);
        Ok(image)
    }

    #[tokio::test]
    async fn sends_the_whole_image() {
        for len in [1, BLOCK, 3 * BLOCK + 77] {
            let image: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let (a, b) = tokio::io::duplex(4096);
            let there = tokio::spawn(async move { board(b, &[3; 32], None).await });
            let seen = Arc::new(Mutex::new(vec![]));
            let s = seen.clone();
            send(a, &[3; 32], &image, move |p| s.lock().push(p)).await.unwrap();
            assert_eq!(there.await.unwrap().unwrap(), image);
            assert_eq!(seen.lock().last(), Some(&100));
        }
    }

    #[tokio::test]
    async fn says_why_it_failed() {
        let (a, b) = tokio::io::duplex(4096);
        tokio::spawn(async move { board(b, &[3; 32], None).await });
        assert!(send(a, &[4; 32], b"image", |_| ()).await.unwrap_err().to_string().contains("refused the key"));
        let (a, b) = tokio::io::duplex(4096);
        tokio::spawn(async move { board(b, &[3; 32], Some(0x89)).await });
        assert!(send(a, &[3; 32], b"image", |_| ()).await.unwrap_err().to_string().contains("too big"));
        // A board that offers no encryption gets nothing.
        let (a, mut b) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            b.read_exact(&mut [0u8; 5]).await.unwrap();
            b.write_all(&[OK, 2]).await.unwrap();
            b.read_u8().await.unwrap();
            b.write_all(&[FEATURE_FLAGS, 0x10]).await.unwrap();
            assert_eq!(b.read(&mut [0u8; 1]).await.unwrap(), 0);
        });
        assert!(send(a, &[3; 32], b"image", |_| ()).await.unwrap_err().to_string().contains("encrypted"));
    }
}
