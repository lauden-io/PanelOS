//! Android boot images, header version 0, the way the stock U-Boot loads them and `tools/mkbootimg_v0.py` writes
//! them: header page | kernel | ramdisk | second stage, each padded to the page size. The updater reads the slots'
//! headers (which version each holds, where the panel's own second stage sits) and puts a new image together from a
//! package's kernel and ramdisk and the panel's own second stage, byte for byte as the build would.

use std::io::Read;

pub const MAGIC: &[u8; 8] = b"ANDROID!";
/// The header fields up to the extra command line (`<8s10I16s512s32s1024s`).
pub const HEADER_LEN: usize = 1632;
/// The header's name field (the version of the system in the image).
pub const NAME_LEN: usize = 16;
const CMDLINE_MAIN: usize = 512;
const CMDLINE_EXTRA: usize = 1024;
/// The longest command line the two fields hold (the main one keeps its last byte for the terminating zero when the
/// line goes on in the extra one, as mkbootimg does).
pub const CMDLINE_MAX: usize = CMDLINE_MAIN + CMDLINE_EXTRA - 1;

/// What a boot image's header says.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub kernel_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_size: u32,
    pub ramdisk_addr: u32,
    pub second_size: u32,
    pub second_addr: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub header_version: u32,
    pub os_version: u32,
    pub name: [u8; NAME_LEN],
    pub cmdline: String,
    pub id: [u8; 32],
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// A zero-padded text field up to its first zero byte.
fn text(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

fn up(n: u64, page: u64) -> u64 {
    n.div_ceil(page) * page
}

impl Header {
    /// Reads a header from the first bytes of a slot (at least `HEADER_LEN`). None when no boot image starts there.
    pub fn parse(b: &[u8]) -> Option<Header> {
        if b.len() < HEADER_LEN || &b[..8] != MAGIC {
            return None;
        }
        let page_size = u32_at(b, 36);
        if !matches!(page_size, 2048 | 4096) {
            return None;
        }
        let mut name = [0u8; NAME_LEN];
        name.copy_from_slice(&b[48..64]);
        let mut cmd = text(&b[64..64 + CMDLINE_MAIN]).to_vec();
        cmd.extend_from_slice(text(&b[608..608 + CMDLINE_EXTRA]));
        let mut id = [0u8; 32];
        id.copy_from_slice(&b[576..608]);
        Some(Header {
            kernel_size: u32_at(b, 8),
            kernel_addr: u32_at(b, 12),
            ramdisk_size: u32_at(b, 16),
            ramdisk_addr: u32_at(b, 20),
            second_size: u32_at(b, 24),
            second_addr: u32_at(b, 28),
            tags_addr: u32_at(b, 32),
            page_size,
            header_version: u32_at(b, 40),
            os_version: u32_at(b, 44),
            name,
            cmdline: String::from_utf8_lossy(&cmd).into_owned(),
            id,
        })
    }

    fn page(&self) -> u64 {
        self.page_size as u64
    }

    /// The whole image's length in the slot.
    pub fn image_len(&self) -> u64 {
        self.page() + up(self.kernel_size as u64, self.page()) + up(self.ramdisk_size as u64, self.page()) + up(self.second_size as u64, self.page())
    }

    /// Where the second stage starts in the slot.
    pub fn second_offset(&self) -> u64 {
        self.page() + up(self.kernel_size as u64, self.page()) + up(self.ramdisk_size as u64, self.page())
    }

    /// The name field as text ("" for an image without a version: one built before 0.1.0).
    pub fn name(&self) -> String {
        String::from_utf8_lossy(text(&self.name)).into_owned()
    }

    /// The `panelos.id=` the build put on the image's command line (None for an older image or another system).
    pub fn panelos_id(&self) -> Option<&str> {
        panelos_id(&self.cmdline)
    }

    /// A PanelOS image: every PanelOS image starts its own init from the initramfs (`rdinit=/init`); the stock
    /// Android's boot image does not.
    pub fn is_panelos(&self) -> bool {
        self.cmdline.split_whitespace().any(|w| w == "rdinit=/init")
    }
}

/// The `panelos.id=<16 hex digits>` word of a kernel command line.
pub fn panelos_id(cmdline: &str) -> Option<&str> {
    cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("panelos.id="))
        .filter(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
}

/// The header fields that come with a package (the rest is the parts' sizes, the name and the id).
#[derive(Debug, Clone, PartialEq)]
pub struct Fields {
    pub kernel_addr: u32,
    pub ramdisk_addr: u32,
    pub second_addr: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub os_version: u32,
    pub cmdline: String,
}

/// mkbootimg's "id": SHA-1 over each part followed by its length (32-bit little endian), padded to 32 bytes.
/// Parts are read from the readers in turn (exactly `len` bytes each).
pub fn image_id(parts: &mut [(&mut dyn Read, u64)]) -> std::io::Result<[u8; 32]> {
    use sha1::Digest;
    let mut sha = sha1::Sha1::new();
    let mut buf = vec![0u8; 1 << 16];
    for (r, len) in parts.iter_mut() {
        let mut left = *len;
        while left > 0 {
            let n = (left as usize).min(buf.len());
            r.read_exact(&mut buf[..n])?;
            sha.update(&buf[..n]);
            left -= n as u64;
        }
        sha.update((*len as u32).to_le_bytes());
    }
    let mut id = [0u8; 32];
    id[..20].copy_from_slice(&sha.finalize());
    Ok(id)
}

/// The header page of an image with these fields, name and part sizes, as `mkbootimg_v0.py` packs it.
pub fn header_page(f: &Fields, name: &str, kernel: u32, ramdisk: u32, second: u32, id: &[u8; 32]) -> Result<Vec<u8>, String> {
    if !matches!(f.page_size, 2048 | 4096) {
        return Err(format!("page size {} is not one the bootloader takes", f.page_size));
    }
    if name.len() > NAME_LEN {
        return Err(format!("the name '{name}' is longer than {NAME_LEN} bytes"));
    }
    let cmd = f.cmdline.as_bytes();
    if cmd.len() > CMDLINE_MAX || cmd.contains(&0) {
        return Err("the kernel command line is too long".into());
    }
    let (main, extra) = if cmd.len() >= CMDLINE_MAIN { cmd.split_at(CMDLINE_MAIN - 1) } else { (cmd, &[][..]) };
    let mut h = Vec::with_capacity(f.page_size as usize);
    h.extend_from_slice(MAGIC);
    for v in [kernel, f.kernel_addr, ramdisk, f.ramdisk_addr, second, f.second_addr, f.tags_addr, f.page_size, 0, f.os_version] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    let mut field = |bytes: &[u8], len: usize| {
        h.extend_from_slice(bytes);
        h.resize(h.len() + len - bytes.len(), 0);
    };
    field(name.as_bytes(), NAME_LEN);
    field(main, CMDLINE_MAIN);
    field(id, 32);
    field(extra, CMDLINE_EXTRA);
    debug_assert_eq!(h.len(), HEADER_LEN);
    h.resize(f.page_size as usize, 0);
    Ok(h)
}

/// The length of an image of these part sizes.
pub fn image_len(page: u32, kernel: u64, ramdisk: u64, second: u64) -> u64 {
    let p = page as u64;
    p + up(kernel, p) + up(ramdisk, p) + up(second, p)
}

/// A whole image from parts in memory (tests, small images).
#[cfg(test)]
pub fn assemble(f: &Fields, name: &str, kernel: &[u8], ramdisk: &[u8], second: &[u8]) -> Result<Vec<u8>, String> {
    let id = image_id(&mut [(&mut &kernel[..], kernel.len() as u64), (&mut &ramdisk[..], ramdisk.len() as u64), (&mut &second[..], second.len() as u64)])
        .map_err(|e| e.to_string())?;
    let mut img = header_page(f, name, kernel.len() as u32, ramdisk.len() as u32, second.len() as u32, &id)?;
    let page = f.page_size as usize;
    for part in [kernel, ramdisk, second] {
        img.extend_from_slice(part);
        img.resize(img.len().div_ceil(page) * page, 0);
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(cmdline: &str) -> Fields {
        // mkbootimg_v0.py's defaults (the stock images' addresses), os 8.1.0 patch 2019-07
        Fields {
            kernel_addr: 0x10008000,
            ramdisk_addr: 0x11000000,
            second_addr: 0x10f00000,
            tags_addr: 0x10000100,
            page_size: 2048,
            os_version: (((8 << 14) | (1 << 7)) << 11) | ((19 << 4) | 7),
            cmdline: cmdline.into(),
        }
    }

    /// testdata/bootimg: made by tools/mkbootimg_v0.py from the parts beside it (see its README).
    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testdata/bootimg").join(name)).unwrap()
    }

    #[test]
    fn assembled_like_mkbootimg() {
        let (k, r, s) = (fixture("kernel.bin"), fixture("ramdisk.bin"), fixture("second.bin"));
        let cmd = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testdata/bootimg/cmdline.txt")).unwrap();
        let img = assemble(&fields(cmd.trim_end_matches(['\r', '\n'])), "0.1.0", &k, &r, &s).unwrap();
        assert_eq!(img, fixture("image.img"), "differs from tools/mkbootimg_v0.py's image");
        let h = Header::parse(&img).unwrap();
        assert_eq!(h.name(), "0.1.0");
        assert_eq!(h.image_len(), img.len() as u64);
        assert_eq!(&img[h.second_offset() as usize..][..s.len()], &s[..]);
        assert_eq!(h.panelos_id(), Some("0123456789abcdef"));
        assert!(h.is_panelos());
    }

    #[test]
    fn a_long_command_line_goes_on_in_the_extra_field() {
        let long = format!("rdinit=/init {}", "x".repeat(700));
        let img = assemble(&fields(&long), "", b"k", b"", b"s").unwrap();
        // mkbootimg: the main field keeps 511 bytes and its zero, the rest in the extra field
        assert_eq!(img[64 + 511], 0);
        assert_eq!(Header::parse(&img).unwrap().cmdline, long);
        assert!(assemble(&fields(&"y".repeat(CMDLINE_MAX + 1)), "", b"k", b"", b"").is_err());
        assert!(assemble(&fields(""), "0.1.0-a-very-long-name", b"k", b"", b"").is_err());
    }

    #[test]
    fn real_image_put_together_again_byte_for_byte() {
        // A real build's image (read only), when given: PANELOS_TEST_BOOT_IMAGE=/path/to/recovery-dev.img
        let Ok(path) = std::env::var("PANELOS_TEST_BOOT_IMAGE") else { return };
        let orig = std::fs::read(&path).unwrap();
        let h = Header::parse(&orig).unwrap();
        let page = h.page_size as usize;
        let k = &orig[page..page + h.kernel_size as usize];
        let roff = page + (h.kernel_size as usize).div_ceil(page) * page;
        let r = &orig[roff..roff + h.ramdisk_size as usize];
        let s = &orig[h.second_offset() as usize..][..h.second_size as usize];
        let f = Fields {
            kernel_addr: h.kernel_addr,
            ramdisk_addr: h.ramdisk_addr,
            second_addr: h.second_addr,
            tags_addr: h.tags_addr,
            page_size: h.page_size,
            os_version: h.os_version,
            cmdline: h.cmdline.clone(),
        };
        let again = assemble(&f, &h.name(), k, r, s).unwrap();
        assert_eq!(again.len(), orig.len());
        assert!(again == orig, "{path}: put together again, the image differs");
        eprintln!("{path}: {} bytes put together again byte for byte", orig.len());
    }

    #[test]
    fn not_a_boot_image() {
        assert!(Header::parse(&[0u8; 2048]).is_none());
        assert!(Header::parse(b"ANDROID!").is_none());
        let mut img = assemble(&fields("rdinit=/init"), "x", b"k", b"", b"").unwrap();
        img[36] = 0x10; // page size 4112
        assert!(Header::parse(&img).is_none());
    }

    #[test]
    fn panelos_ids() {
        assert_eq!(panelos_id("a panelos.id=00112233445566ff b"), Some("00112233445566ff"));
        assert_eq!(panelos_id("panelos.id=00112233445566FF"), None);
        assert_eq!(panelos_id("panelos.id=0011"), None);
        assert_eq!(panelos_id("console=ttyS2"), None);
    }
}
