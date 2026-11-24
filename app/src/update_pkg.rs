//! Update packages: the manifest (`manifest.json`), its ed25519 signature (`manifest.sig`) and the keys the panel
//! trusts. The format is the one `tools/panelos_package.py` builds and signs.
//!
//! The manifest names the version, the model, the oldest version that may update to it, the boot image's header
//! fields and, for each part (kernel, ramdisk, UI bundle, web bundle), its file, size and SHA-256. The signature is
//! over the manifest's exact bytes, so every part is covered through its hash. Only keys in the image count
//! (`/etc/panelos/keys/<name>.pem`: the release key, its offline backup, and in a self-built image the builder's).

use std::cmp::Ordering;
use std::path::Path;

use serde::Deserialize;

pub const MODEL: &str = "nspanel-pro-86";
pub const FORMAT: u64 = 1;
/// The trusted public keys in the image.
pub const KEY_DIR: &str = "/etc/panelos/keys";

/// The parts of a package: name, file, the most bytes it may have.
pub const PARTS: [(&str, &str, u64); 4] = [
    ("kernel", "kernel.bin", 32 << 20),
    ("ramdisk", "ramdisk.cpio.xz", 60 << 20),
    ("ui", "panelos-ui.squashfs", 1 << 30),
    ("web", "panelos-web.squashfs", 1 << 30),
];
/// The parts that make up a bundle set on the panel (the kernel and ramdisk go into the slot).
pub const BUNDLES: [&str; 2] = ["ui", "web"];

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub name: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub version: String,
    pub min_from: String,
    pub min_integration: String,
    pub released: String,
    pub boot: crate::bootimg::Fields,
    pub parts: Vec<Part>,
}

#[derive(Deserialize)]
struct RawBoot {
    cmdline: String,
    kernel_addr: u32,
    ramdisk_addr: u32,
    second_addr: u32,
    tags_addr: u32,
    page_size: u32,
    os_version: u32,
}

#[derive(Deserialize)]
struct RawPart {
    name: String,
    file: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Raw {
    format: u64,
    version: String,
    model: String,
    min_from: String,
    #[serde(default)]
    min_integration: String,
    #[serde(default)]
    released: String,
    boot: RawBoot,
    parts: Vec<RawPart>,
}

impl Manifest {
    pub fn part(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|p| p.name == name)
    }

    /// Bytes of all parts.
    pub fn total(&self) -> u64 {
        self.parts.iter().map(|p| p.size).sum()
    }
}

/// A version as the project writes them: `major.minor.patch`, optionally followed by `-something` (a pre-release,
/// e.g. `0.1.0-dev`) or `+something`; at most 16 bytes, so it fits the boot image header's name field.
pub fn version_ok(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= crate::bootimg::NAME_LEN
        && v.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
        && core(v).is_some()
}

/// The numbers of a version (`0.1.0-dev` → 0, 1, 0).
fn core(v: &str) -> Option<[u64; 3]> {
    let main = v.split(['-', '+']).next()?;
    let mut n = [0u64; 3];
    let mut it = main.split('.');
    for slot in n.iter_mut() {
        let s = it.next()?;
        if s.is_empty() || s.len() > 9 || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *slot = s.parse().ok()?;
    }
    it.next().is_none().then_some(n)
}

/// Orders two versions: by their numbers, and a pre-release (`-…`) before the release of the same numbers.
pub fn compare(a: &str, b: &str) -> Ordering {
    let pre = |v: &str| v.split('+').next().unwrap_or(v).split_once('-').map(|(_, p)| p.to_string());
    match core(a).cmp(&core(b)) {
        Ordering::Equal => match (pre(a), pre(b)) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => x.cmp(&y),
        },
        other => other,
    }
}

/// `min_from` compares only the numbers: a pre-release of a version (`0.1.0-dev`) may update where the version
/// itself may.
pub fn may_update_from(running: &str, min_from: &str) -> bool {
    match (core(running), core(min_from)) {
        (Some(r), Some(m)) => r >= m,
        _ => false,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The id the build puts on the image's command line (`panelos.id=`): the first 16 hex digits of the SHA-256 of the
/// kernel's hex SHA-256 followed by the ramdisk's. A slot whose header carries the id of `/proc/cmdline` holds the
/// running system.
pub fn boot_id(kernel_sha256: &str, ramdisk_sha256: &str) -> String {
    use sha2::Digest;
    let d = sha2::Sha256::digest(format!("{kernel_sha256}{ramdisk_sha256}").as_bytes());
    hex(&d)[..16].to_string()
}

fn sha_ok(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// Reads and checks a manifest. The errors are plain English, for Home Assistant.
pub fn parse(bytes: &[u8]) -> Result<Manifest, String> {
    let raw: Raw = serde_json::from_slice(bytes).map_err(|e| format!("The package's manifest cannot be read ({e})."))?;
    if raw.format != FORMAT {
        return Err(format!("The package's format ({}) is not one this PanelOS knows; it needs a newer PanelOS.", raw.format));
    }
    if raw.model != MODEL {
        return Err(format!("The package is for another device ({}), not this panel ({MODEL}).", raw.model));
    }
    if !version_ok(&raw.version) || !version_ok(&raw.min_from) {
        return Err("The package's manifest has a version this panel cannot read.".into());
    }
    let b = raw.boot;
    let boot = crate::bootimg::Fields {
        kernel_addr: b.kernel_addr,
        ramdisk_addr: b.ramdisk_addr,
        second_addr: b.second_addr,
        tags_addr: b.tags_addr,
        page_size: b.page_size,
        os_version: b.os_version,
        cmdline: b.cmdline,
    };
    if !matches!(boot.page_size, 2048 | 4096)
        || boot.cmdline.len() > crate::bootimg::CMDLINE_MAX
        || !boot.cmdline.bytes().all(|c| (0x20..0x7f).contains(&c))
    {
        return Err("The package's boot image settings are not ones this panel can start.".into());
    }
    let mut parts = Vec::new();
    for (name, file, most) in PARTS {
        let mut found = raw.parts.iter().filter(|p| p.name == name);
        let (Some(p), None) = (found.next(), found.next()) else {
            return Err(format!("The package's manifest lists the part '{name}' not exactly once."));
        };
        if p.file != file || p.size == 0 || p.size > most || !sha_ok(&p.sha256) {
            return Err(format!("The package's manifest has a wrong entry for the part '{name}'."));
        }
        parts.push(Part { name: p.name.clone(), file: p.file.clone(), size: p.size, sha256: p.sha256.clone() });
    }
    if raw.parts.len() != PARTS.len() {
        return Err("The package's manifest lists parts this panel does not know.".into());
    }
    let m = Manifest { version: raw.version, min_from: raw.min_from, min_integration: raw.min_integration, released: raw.released, boot, parts };
    let want = boot_id(&m.part("kernel").unwrap().sha256, &m.part("ramdisk").unwrap().sha256);
    if crate::bootimg::panelos_id(&m.boot.cmdline) != Some(want.as_str()) {
        return Err("The package's kernel command line does not carry the id of its kernel and ramdisk.".into());
    }
    if !m.boot.cmdline.split_whitespace().any(|w| w == "rdinit=/init") {
        return Err("The package's kernel command line does not start PanelOS.".into());
    }
    Ok(m)
}

/// A public key the panel trusts.
#[derive(Debug, Clone, PartialEq)]
pub struct TrustedKey {
    pub name: String,
    pub key: [u8; 32],
}

impl TrustedKey {
    /// A short id for messages: the first 8 hex digits of the SHA-256 of the raw key.
    pub fn id(&self) -> String {
        use sha2::Digest;
        hex(&sha2::Sha256::digest(self.key))[..8].to_string()
    }
}

/// The DER prefix of an Ed25519 SubjectPublicKeyInfo (RFC 8410); the raw 32-byte key follows.
const SPKI_ED25519: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// The raw key of a PEM "PUBLIC KEY" holding an Ed25519 key (what `tools/panelos_package.py keygen` writes).
pub fn parse_public_pem(text: &str) -> Option<[u8; 32]> {
    use base64::Engine;
    let body = text.split("-----BEGIN PUBLIC KEY-----").nth(1)?.split("-----END PUBLIC KEY-----").next()?;
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    if der.len() != 44 || der[..12] != SPKI_ED25519 {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&der[12..]);
    ed25519_dalek::VerifyingKey::from_bytes(&key).ok()?;
    Some(key)
}

/// The keys in a folder (`<name>.pem`), sorted by name; files that are not Ed25519 public keys are left out.
pub fn load_keys(dir: &Path) -> Vec<TrustedKey> {
    let mut keys: Vec<TrustedKey> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.strip_suffix(".pem")?.to_string();
            let text = std::fs::read_to_string(&path).ok()?;
            match parse_public_pem(&text) {
                Some(key) => Some(TrustedKey { name, key }),
                None => {
                    eprintln!("nspanel-app: update: {} is not an Ed25519 public key, not trusted", path.display());
                    None
                }
            }
        })
        .collect();
    keys.sort_by(|a, b| a.name.cmp(&b.name));
    keys
}

/// Checks the signature of the manifest's bytes with the trusted keys; the key that signed it.
pub fn verify<'a>(manifest: &[u8], sig: &[u8], keys: &'a [TrustedKey]) -> Result<&'a TrustedKey, String> {
    if keys.is_empty() {
        return Err("This panel's system trusts no signing key, so it installs no package from Home Assistant.".into());
    }
    let sig: [u8; 64] = sig.try_into().map_err(|_| "The package's signature is not an Ed25519 signature.".to_string())?;
    let sig = ed25519_dalek::Signature::from_bytes(&sig);
    for k in keys {
        if let Ok(vk) = ed25519_dalek::VerifyingKey::from_bytes(&k.key) {
            if vk.verify_strict(manifest, &sig).is_ok() {
                return Ok(k);
            }
        }
    }
    Err("The package is signed by a key this panel does not trust (or it was changed after signing). \
         A self-built system goes onto a panel only with the command-line install tools."
        .into())
}

/// The keys for the report (`update.keys`): name and the raw key in base64.
pub fn keys_report(keys: &[TrustedKey]) -> serde_json::Value {
    use base64::Engine;
    serde_json::Value::Array(
        keys.iter()
            .map(|k| serde_json::json!({"name": k.name, "ed25519": base64::engine::general_purpose::STANDARD.encode(k.key)}))
            .collect(),
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    pub fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    pub fn trusted(name: &str, sk: &SigningKey) -> TrustedKey {
        TrustedKey { name: name.into(), key: sk.verifying_key().to_bytes() }
    }

    fn sha(data: &[u8]) -> String {
        use sha2::Digest;
        hex(&sha2::Sha256::digest(data))
    }

    /// A manifest for parts with these contents.
    pub fn manifest_for(version: &str, min_from: &str, kernel: &[u8], ramdisk: &[u8], ui: &[u8], web: &[u8]) -> Vec<u8> {
        let id = boot_id(&sha(kernel), &sha(ramdisk));
        serde_json::to_vec_pretty(&serde_json::json!({
            "format": 1,
            "version": version,
            "model": MODEL,
            "min_from": min_from,
            "min_integration": "0.1.0",
            "released": "2026-12-01",
            "boot": {
                "cmdline": format!("console=ttyS2,1500000n8 panic=10 gpt rdinit=/init panelos.id={id}"),
                "kernel_addr": 0x10008000u32, "ramdisk_addr": 0x11000000u32, "second_addr": 0x10f00000u32,
                "tags_addr": 0x10000100u32, "page_size": 2048, "os_version": 0
            },
            "parts": [
                {"name": "kernel", "file": "kernel.bin", "size": kernel.len(), "sha256": sha(kernel)},
                {"name": "ramdisk", "file": "ramdisk.cpio.xz", "size": ramdisk.len(), "sha256": sha(ramdisk)},
                {"name": "ui", "file": "panelos-ui.squashfs", "size": ui.len(), "sha256": sha(ui)},
                {"name": "web", "file": "panelos-web.squashfs", "size": web.len(), "sha256": sha(web)}
            ]
        }))
        .unwrap()
    }

    fn sample() -> Vec<u8> {
        manifest_for("0.1.1", "0.1.0", b"kernel", b"ramdisk", b"ui", b"web")
    }

    fn edited(f: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut v: serde_json::Value = serde_json::from_slice(&sample()).unwrap();
        f(&mut v);
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn a_good_manifest() {
        let m = parse(&sample()).unwrap();
        assert_eq!(m.version, "0.1.1");
        assert_eq!(m.parts.len(), 4);
        assert_eq!(m.part("ui").unwrap().file, "panelos-ui.squashfs");
        assert_eq!(m.total(), 6 + 7 + 2 + 3);
        // unknown fields are for later formats' readers: ignored
        assert!(parse(&edited(|v| v["notes"] = "x".into())).is_ok());
    }

    #[test]
    fn manifests_refused() {
        let bad = [
            edited(|v| v["format"] = 2.into()),
            edited(|v| v["model"] = "nspanel-pro-120".into()),
            edited(|v| v["version"] = "0.1".into()),
            edited(|v| v["version"] = "0.1.1-a-very-long-pre".into()),
            edited(|v| v["min_from"] = "x".into()),
            edited(|v| v["boot"]["page_size"] = 4112.into()),
            edited(|v| v["boot"]["cmdline"] = "console=ttyS2 rdinit=/init panelos.id=0000000000000000".into()),
            edited(|v| v["boot"]["cmdline"] = v["boot"]["cmdline"].as_str().unwrap().replace("rdinit=/init", "init=/x").into()),
            edited(|v| v["parts"][2]["file"] = "../etc/passwd".into()),
            edited(|v| v["parts"][3]["sha256"] = "ABC".into()),
            edited(|v| v["parts"][0]["size"] = 0.into()),
            edited(|v| v["parts"][0]["size"] = (33u64 << 20).into()),
            edited(|v| v["parts"].as_array_mut().unwrap().truncate(3)),
            edited(|v| {
                let extra = v["parts"][3].clone();
                v["parts"].as_array_mut().unwrap().push(extra)
            }),
            edited(|v| v["parts"].as_array_mut().unwrap().push(serde_json::json!({"name": "x", "file": "x", "size": 1, "sha256": "0".repeat(64)}))),
            b"not json".to_vec(),
        ];
        for (i, m) in bad.iter().enumerate() {
            assert!(parse(m).is_err(), "case {i} was taken");
        }
    }

    #[test]
    fn signatures() {
        let release = signing_key(1);
        let backup = signing_key(2);
        let other = signing_key(3);
        let keys = vec![trusted("backup", &backup), trusted("release", &release)];
        let m = sample();
        let sig = release.sign(&m).to_bytes();
        assert_eq!(verify(&m, &sig, &keys).unwrap().name, "release");
        let sig_b = backup.sign(&m).to_bytes();
        assert_eq!(verify(&m, &sig_b, &keys).unwrap().name, "backup");
        // another key, a changed manifest, a cut signature, no keys at all
        assert!(verify(&m, &other.sign(&m).to_bytes(), &keys).unwrap_err().contains("does not trust"));
        let mut changed = m.clone();
        changed[10] ^= 1;
        assert!(verify(&changed, &sig, &keys).is_err());
        assert!(verify(&m, &sig[..63], &keys).is_err());
        assert!(verify(&m, &sig, &[]).unwrap_err().contains("trusts no signing key"));
        // a builder key next to the release keys
        let builder = signing_key(4);
        let with_builder = vec![trusted("backup", &backup), trusted("builder", &builder), trusted("release", &release)];
        assert_eq!(verify(&m, &builder.sign(&m).to_bytes(), &with_builder).unwrap().name, "builder");
    }

    /// A PEM public key as Python's `cryptography` writes it (SubjectPublicKeyInfo).
    pub fn pem_of(sk: &SigningKey) -> String {
        use base64::Engine;
        let mut der = SPKI_ED25519.to_vec();
        der.extend_from_slice(&sk.verifying_key().to_bytes());
        format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", base64::engine::general_purpose::STANDARD.encode(der))
    }

    #[test]
    fn keys_from_a_folder() {
        let dir = std::env::temp_dir().join(format!("panelos-keys-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("release.pem"), pem_of(&signing_key(1))).unwrap();
        std::fs::write(dir.join("backup.pem"), pem_of(&signing_key(2)).replace('\n', "\r\n")).unwrap();
        std::fs::write(dir.join("broken.pem"), "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n").unwrap();
        std::fs::write(dir.join("README"), "not a key").unwrap();
        let keys = load_keys(&dir);
        assert_eq!(keys.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["backup", "release"]);
        assert_eq!(keys[1].key, signing_key(1).verifying_key().to_bytes());
        assert_eq!(keys[1].id().len(), 8);
        let report = keys_report(&keys);
        assert_eq!(report[0]["name"], "backup");
        assert_eq!(report[0]["ed25519"].as_str().unwrap().len(), 44);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(load_keys(&dir).is_empty());
    }

    #[test]
    fn versions() {
        assert!(version_ok("0.1.0") && version_ok("0.1.0-dev") && version_ok("10.20.30") && version_ok("0.1.0+b1"));
        assert!(!version_ok("") && !version_ok("0.1") && !version_ok("v0.1.0") && !version_ok("0.1.0/../x") && !version_ok("0.1.0.1"));
        assert_eq!(compare("0.1.0", "0.1.0"), Ordering::Equal);
        assert_eq!(compare("0.1.0-dev", "0.1.0"), Ordering::Less);
        assert_eq!(compare("0.1.10", "0.1.9"), Ordering::Greater);
        assert_eq!(compare("0.1.10-rc1", "0.1.9"), Ordering::Greater);
        assert_eq!(compare("0.1.0-rc1", "0.1.0-rc2"), Ordering::Less);
        assert!(may_update_from("0.1.0-dev", "0.1.0"));
        assert!(may_update_from("0.1.2", "0.1.0"));
        assert!(!may_update_from("0.0.9", "0.1.0"));
        assert!(!may_update_from("junk", "0.1.0"));
    }

    #[test]
    fn a_package_from_the_python_builder() {
        // app/src/testdata/update: built and signed (seed-7 test key) by tools/panelos_package.py
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testdata/update");
        let bytes = std::fs::read(dir.join("manifest.json")).unwrap();
        let sig = std::fs::read(dir.join("manifest.sig")).unwrap();
        let keys = vec![trusted("release", &signing_key(1)), trusted("builder", &signing_key(7))];
        assert_eq!(verify(&bytes, &sig, &keys).unwrap().name, "builder");
        let m = parse(&bytes).unwrap();
        assert_eq!((m.version.as_str(), m.min_from.as_str()), ("0.1.1", "0.1.0"));
        for p in &m.parts {
            let data = std::fs::read(dir.join(&p.file)).unwrap();
            assert_eq!((data.len() as u64, sha(&data)), (p.size, p.sha256.clone()), "{}", p.file);
        }
    }

    #[test]
    fn boot_ids() {
        // the same as tools/panelos_package.py's boot_id (sha256 of the two hex digests, first 16 hex digits)
        let id = boot_id(&"a".repeat(64), &"b".repeat(64));
        assert_eq!(id.len(), 16);
        assert_eq!(id, "fa0dafbf43f1f551");
    }
}
