//! What "Turn on voice commands" downloads. Every file is pinned by size and SHA-256; the
//! downloader refuses anything else.

#[derive(Debug, Clone)]
pub struct Artifact {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    /// Bytes on disk once unpacked (checked against the archive before writing).
    pub unpacked: u64,
    /// The single top-level directory inside the zip.
    pub root: String,
}

#[derive(Debug, Clone)]
pub struct Model {
    pub lang: &'static str,
    pub archive: Artifact,
    /// Free memory the model needs to load and run, MB.
    pub memory_mb: u64,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    /// The speech engine (libvosk.so) for this device.
    pub engine: Artifact,
    pub models: Vec<Model>,
}

/// (architecture as in `std::env::consts::ARCH`, name in the archive, size, SHA-256, unpacked)
const ENGINES: &[(&str, &str, u64, &str, u64)] = &[
    ("arm", "armv7l", 2_382_564, "10b795ae478ef1d530fcbfbbea9ccbbbf3b7e7c244bd5fd3176f4a6af32f3c8c", 6_562_853),
    ("aarch64", "aarch64", 2_367_582, "45e95d37755deb07568e79497d7feba8c03aee5a9e071df29961aa023fd94541", 7_508_733),
    ("x86_64", "x86_64", 7_185_065, "bbdc8ed85c43979f6443142889770ea95cbfbc56cffb5c5dcd73afa875c5fbb2", 25_998_941),
];

/// (language, name, size, SHA-256, unpacked, memory MB). Memory: resident size measured on
/// 64-bit ARM (136 MB and 208 MB) plus headroom for decoding.
const MODELS: &[(&str, &str, u64, &str, u64, u64)] = &[
    ("uk", "vosk-model-small-uk-v3-nano", 77_622_640, "d6b50be0a2d20f891720f3a83c98290bb2d396fd666142dbf716e8ad302f8233", 133_492_337, 260),
    ("en", "vosk-model-small-en-us-0.15", 41_205_931, "30f26242c4eb449f948e42cb302dd7a686cb29a3423a8367f99ff41780942498", 70_898_967, 180),
];

impl Manifest {
    /// The pinned files for an architecture; `None`: Vosk has no build for it.
    pub fn pinned(arch: &str) -> Option<Manifest> {
        let &(_, name, size, sha, unpacked) = ENGINES.iter().find(|e| e.0 == arch)?;
        let root = format!("vosk-linux-{name}-0.3.45");
        Some(Manifest {
            engine: Artifact {
                url: format!("https://github.com/alphacep/vosk-api/releases/download/v0.3.45/{root}.zip"),
                size,
                sha256: sha.into(),
                unpacked,
                root,
            },
            models: MODELS
                .iter()
                .map(|&(lang, name, size, sha, unpacked, memory_mb)| Model {
                    lang,
                    archive: Artifact { url: format!("https://alphacephei.com/vosk/models/{name}.zip"), size, sha256: sha.into(), unpacked, root: name.into() },
                    memory_mb,
                })
                .collect(),
        })
    }

    pub fn model(&self, lang: &str) -> Option<&Model> {
        self.models.iter().find(|m| crate::voice::lang_match(m.lang, lang))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_is_pinned() {
        for (arch, ..) in ENGINES {
            let m = Manifest::pinned(arch).unwrap();
            for a in std::iter::once(&m.engine).chain(m.models.iter().map(|x| &x.archive)) {
                assert!(a.url.starts_with("https://") && a.url.ends_with(&format!("{}.zip", a.root)), "{}", a.url);
                assert!(a.sha256.len() == 64 && a.sha256.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')), "{}: not pinned", a.url);
                assert!(a.sha256.bytes().collect::<std::collections::HashSet<_>>().len() > 8, "{}: placeholder hash", a.url);
                assert!(a.size > 1_000_000 && a.unpacked > a.size, "{}", a.url);
            }
            // Every language with voice sentences has a model, and the other way round.
            let mut a: Vec<&str> = m.models.iter().map(|x| x.lang).collect();
            let mut b: Vec<&str> = crate::intents::lang::LANGS.iter().filter(|l| l.has_voice()).map(|l| l.code).collect();
            a.sort();
            b.sort();
            assert_eq!(a, b);
        }
        assert!(Manifest::pinned("riscv64").is_none());
    }
}
