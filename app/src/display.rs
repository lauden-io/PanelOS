//! Display output through DRM/KMS: two dumb buffers (XRGB8888) shown with
//! page flips, so the UI never tears and the CPU draws only into the buffer
//! that is not on screen.
//!
//! Three more buffers are shared with the web helper (dma-buf): while the web
//! view is all there is on the screen, the helper renders into them on the
//! GPU and the display flips to them directly, with no copy on the CPU.
//!
//! Opening the display changes nothing on the screen: the boot splash's
//! picture stays there until the app's first frame sets the display.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::time::Instant;

use drm::buffer::{Buffer, DrmFourcc};
use drm::control::{connector, crtc, framebuffer, Device as ControlDevice, Event, Mode, PageFlipFlags};
use drm::Device as BasicDevice;
use slint::platform::software_renderer::{PremultipliedRgbaColor, TargetPixel};

/// One pixel of a DRM XRGB8888 buffer (little-endian byte order B, G, R, X).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Xrgb8888 {
    b: u8,
    g: u8,
    r: u8,
    x: u8,
}

impl TargetPixel for Xrgb8888 {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let keep = (255 - color.alpha) as u16;
        let mix = |dst: u8, src: u8| ((dst as u16 * keep + 127) / 255) as u8 + src;
        self.r = mix(self.r, color.red);
        self.g = mix(self.g, color.green);
        self.b = mix(self.b, color.blue);
    }

    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { b, g, r, x: 255 }
    }
}

struct Card(std::fs::File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl BasicDevice for Card {}
impl ControlDevice for Card {}

/// Which buffer is (or is about to be) on screen.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shown {
    /// The UI's own buffer.
    Own,
    /// A buffer the web helper rendered into.
    Web(usize),
    /// A buffer of the GPU renderer's GBM surface (feature `gpu`).
    #[allow(dead_code)]
    Gbm,
}

struct WebBuffer {
    framebuffer: framebuffer::Handle,
    pixels: &'static [Xrgb8888],
}

pub struct Display {
    card: Card,
    crtc: crtc::Handle,
    connector: connector::Handle,
    mode: Mode,
    /// The display was set by this app (its first frame); until then the
    /// picture that was there (the boot splash's) stays on it.
    crtc_set: bool,
    opened: Instant,
    first_frame_logged: bool,
    framebuffers: [framebuffer::Handle; 2],
    pixels: [&'static mut [Xrgb8888]; 2],
    stride: usize,
    pub width: u32,
    pub height: u32,
    back: usize,
    flip_pending: bool,
    web: Vec<WebBuffer>,
    shown: Shown,
    next: Option<Shown>,
}

impl Display {
    pub fn open(path: &str) -> io::Result<Self> {
        let opened = Instant::now();
        let card = Card(OpenOptions::new().read(true).write(true).open(path)?);
        let resources = card.resource_handles()?;

        let connector = resources
            .connectors()
            .iter()
            .filter_map(|&handle| card.get_connector(handle, true).ok())
            .find(|c| c.state() == connector::State::Connected)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no connected display"))?;
        let mode = *connector
            .modes()
            .first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "display has no mode"))?;
        let (width, height) = mode.size();

        let encoder_handle = connector
            .current_encoder()
            .or_else(|| connector.encoders().first().copied())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no encoder"))?;
        let encoder = card.get_encoder(encoder_handle)?;
        let crtc = encoder
            .crtc()
            .or_else(|| resources.filter_crtcs(encoder.possible_crtcs()).first().copied())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no CRTC"))?;

        let mut framebuffers = Vec::new();
        let mut pixels = Vec::new();
        let mut stride = 0;
        for _ in 0..2 {
            // The buffers live as long as the program, so they are leaked on
            // purpose; this keeps the memory mappings simple ('static).
            let buffer: &'static mut _ = Box::leak(Box::new(card.create_dumb_buffer(
                (width as u32, height as u32),
                DrmFourcc::Xrgb8888,
                32,
            )?));
            framebuffers.push(card.add_framebuffer(&*buffer, 24, 32)?);
            stride = buffer.pitch() as usize / 4;
            let mapping = Box::leak(Box::new(card.map_dumb_buffer(buffer)?));
            let bytes: &'static mut [u8] = &mut mapping[..];
            let len = bytes.len() / 4;
            // SAFETY: the mapping is page aligned and lives for the whole
            // program; Xrgb8888 is four plain bytes.
            let px = unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast::<Xrgb8888>(), len) };
            px.fill(Xrgb8888::from_rgb(0, 0, 0));
            pixels.push(px);
        }
        let framebuffers = [framebuffers[0], framebuffers[1]];
        let pixels: [&'static mut [Xrgb8888]; 2] = pixels.try_into().ok().unwrap();

        Ok(Self {
            card,
            crtc,
            connector: connector.handle(),
            mode,
            crtc_set: false,
            opened,
            first_frame_logged: false,
            framebuffers,
            pixels,
            stride,
            width: width as u32,
            height: height as u32,
            back: 1,
            flip_pending: false,
            web: Vec::new(),
            shown: Shown::Own,
            next: None,
        })
    }

    /// Creates `n` buffers for the web helper; returns each one's dma-buf and
    /// pitch in bytes. They live as long as the program.
    pub fn create_web_buffers(&mut self, n: usize) -> io::Result<Vec<(OwnedFd, u32)>> {
        let mut out = Vec::new();
        for _ in 0..n {
            let buffer: &'static mut _ =
                Box::leak(Box::new(self.card.create_dumb_buffer((self.width, self.height), DrmFourcc::Xrgb8888, 32)?));
            let framebuffer = self.card.add_framebuffer(&*buffer, 24, 32)?;
            let fd = self.card.buffer_to_prime_fd(buffer.handle(), drm::CLOEXEC | drm::RDWR)?;
            let pitch = buffer.pitch();
            let mapping = Box::leak(Box::new(self.card.map_dumb_buffer(buffer)?));
            let bytes: &'static mut [u8] = &mut mapping[..];
            // SAFETY: page aligned mapping that lives for the whole program.
            let pixels = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<Xrgb8888>(), bytes.len() / 4) };
            self.web.push(WebBuffer { framebuffer, pixels });
            out.push((fd, pitch));
        }
        Ok(out)
    }

    /// Shows `framebuffer` at the next vertical blank. The first time it sets
    /// the display (mode and buffer), then flips to the same buffer, so the
    /// usual page flip event follows.
    fn show(&mut self, framebuffer: framebuffer::Handle, next: Shown) -> io::Result<()> {
        if !self.crtc_set {
            self.card.set_crtc(self.crtc, Some(framebuffer), (0, 0), &[self.connector], Some(self.mode))?;
            self.crtc_set = true;
        }
        self.card.page_flip(self.crtc, framebuffer, PageFlipFlags::EVENT, None)?;
        self.flip_pending = true;
        self.next = Some(next);
        Ok(())
    }

    /// What is on the screen before the app's first frame (the boot splash's
    /// last picture): width, height and RGB rows top down, read from the
    /// display's buffer (as root the app may read another program's buffer).
    /// None when the display is off or its buffer cannot be read.
    pub fn picture_on_screen(&self) -> io::Result<Option<(u32, u32, Vec<u8>)>> {
        let Some(fb) = self.card.get_crtc(self.crtc)?.framebuffer() else { return Ok(None) };
        let info = self.card.get_framebuffer(fb)?;
        let Some(buffer) = info.buffer() else { return Ok(None) };
        let (width, height) = info.size();
        let read = if info.bpp() == 32 {
            self.card
                .buffer_to_prime_fd(buffer, drm::CLOEXEC)
                .map(|fd| read_dmabuf(&fd, width, height, info.pitch()).map(|rgb| (width, height, rgb)))
        } else {
            Ok(None)
        };
        let _ = self.card.close_buffer(buffer);
        read
    }

    /// Shows web buffer `i` at the next vertical blank.
    pub fn show_web(&mut self, i: usize) -> io::Result<()> {
        let framebuffer = self.web.get(i).ok_or_else(|| io::Error::other("no such web buffer"))?.framebuffer;
        self.show(framebuffer, Shown::Web(i))
    }

    /// The web buffer on screen, if one is.
    pub fn web_on_screen(&self) -> Option<usize> {
        match self.shown {
            Shown::Web(i) => Some(i),
            _ => None,
        }
    }

    /// A second descriptor of the DRM device (for the GPU renderer's GBM device).
    #[allow(dead_code)]
    pub fn dup_fd(&self) -> io::Result<OwnedFd> {
        Ok(OwnedFd::from(self.card.0.try_clone()?))
    }

    /// Shows framebuffer `fb` (a GPU renderer buffer, by its DRM id) at the next vertical blank.
    #[allow(dead_code)]
    pub fn flip_raw(&mut self, fb: u32) -> io::Result<()> {
        let handle: framebuffer::Handle =
            drm::control::from_u32(fb).ok_or_else(|| io::Error::other("invalid framebuffer id"))?;
        self.show(handle, Shown::Gbm)
    }

    /// Whether a GPU renderer buffer is on screen.
    #[allow(dead_code)]
    pub fn gbm_on_screen(&self) -> bool {
        self.shown == Shown::Gbm
    }

    pub fn fd(&self) -> RawFd {
        self.card.0.as_raw_fd()
    }

    pub fn flip_pending(&self) -> bool {
        self.flip_pending
    }

    /// The buffer that is not on screen, and its stride in pixels.
    pub fn back_buffer(&mut self) -> (&mut [Xrgb8888], usize) {
        let stride = self.stride;
        (&mut *self.pixels[self.back], stride)
    }

    /// Shows the back buffer at the next vertical blank.
    pub fn flip(&mut self) -> io::Result<()> {
        self.show(self.framebuffers[self.back], Shown::Own)
    }

    /// Writes the buffer that is on screen to a PPM file (development aid).
    pub fn dump_front(&self, path: &str) -> io::Result<()> {
        use std::io::Write;
        let (w, h, rgb) = self.front_rgb();
        let mut out = Vec::with_capacity(rgb.len() + 32);
        write!(out, "P6\n{w} {h}\n255\n")?;
        out.extend_from_slice(&rgb);
        std::fs::write(path, out)
    }

    /// What is on the screen now: width, height, RGB rows top down.
    pub fn front_rgb(&self) -> (u32, u32, Vec<u8>) {
        let front: &[Xrgb8888] = match self.shown {
            Shown::Web(i) => self.web[i].pixels,
            // GPU buffers are read back by the renderer (gpu::read_back_next_frame).
            Shown::Own | Shown::Gbm => &self.pixels[self.back ^ 1],
        };
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for px in &front[y * self.stride..y * self.stride + w] {
                out.extend_from_slice(&[px.r, px.g, px.b]);
            }
        }
        (self.width, self.height, out)
    }

    /// Reads DRM events after the fd became readable; returns the web
    /// buffer that left the screen, if one did.
    pub fn handle_events(&mut self) -> io::Result<Option<usize>> {
        let mut released = None;
        for event in self.card.receive_events()? {
            if let Event::PageFlip(_) = event {
                if !self.first_frame_logged {
                    self.first_frame_logged = true;
                    eprintln!(
                        "nspanel-app: first frame on screen {} ms after the display was opened",
                        self.opened.elapsed().as_millis()
                    );
                }
                self.flip_pending = false;
                let now = self.next.take().unwrap_or(Shown::Own);
                if now == Shown::Own {
                    // Only the UI's own flips swap its two buffers.
                    self.back ^= 1;
                }
                if let Shown::Web(old) = self.shown {
                    if now != Shown::Web(old) {
                        released = Some(old);
                    }
                }
                self.shown = now;
            }
        }
        Ok(released)
    }
}

/// What a scanout buffer shows, read through its dma-buf (XRGB8888, linear):
/// RGB rows top down. The buffer is not drawn into meanwhile (it is on screen,
/// or kept from drawing until the read ends).
pub fn read_dmabuf(fd: &OwnedFd, width: u32, height: u32, stride: u32) -> Option<Vec<u8>> {
    const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
    const SYNC_READ: u64 = 1;
    const SYNC_END: u64 = 4;
    let len = (stride * height) as usize;
    // SAFETY: a read-only shared mapping of the whole buffer, unmapped below.
    let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
    if ptr == libc::MAP_FAILED {
        return None;
    }
    let sync = |flags: u64| {
        // SAFETY: DMA_BUF_IOCTL_SYNC with a struct dma_buf_sync { u64 flags }.
        unsafe { libc::ioctl(fd.as_raw_fd(), DMA_BUF_IOCTL_SYNC as _, &flags as *const u64) };
    };
    sync(SYNC_READ);
    // One copy out of the (uncached) mapping, then the conversion in cached memory.
    let mut raw = vec![0u8; len];
    // SAFETY: the mapping is `len` bytes long and readable.
    raw.copy_from_slice(unsafe { std::slice::from_raw_parts(ptr as *const u8, len) });
    sync(SYNC_READ | SYNC_END);
    // SAFETY: unmaps the mapping made above.
    unsafe { libc::munmap(ptr, len) };
    let (w, h, s) = (width as usize, height as usize, stride as usize);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        // XRGB8888 little endian: B, G, R, X.
        for px in raw[y * s..y * s + w * 4].chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    Some(rgb)
}

/// The lit part of a picture on black: x, y, width, height and its pixels as
/// opaque RGBA rows. None when the picture is all black.
pub fn lit_part(width: u32, height: u32, rgb: &[u8]) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    let (w, h) = (width as usize, height as usize);
    if rgb.len() < w * h * 3 {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            if rgb[i] | rgb[i + 1] | rgb[i + 2] != 0 {
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
    }
    if x0 > x1 {
        return None;
    }
    let (pw, ph) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut rgba = Vec::with_capacity(pw * ph * 4);
    for y in y0..=y1 {
        for px in rgb[(y * w + x0) * 3..(y * w + x1 + 1) * 3].chunks_exact(3) {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
    }
    Some((x0 as u32, y0 as u32, pw as u32, ph as u32, rgba))
}

#[cfg(test)]
mod tests {
    use super::lit_part;

    #[test]
    fn lit_part_is_the_box_around_the_lit_pixels() {
        let (w, h) = (6u32, 4u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        let mut set = |x: usize, y: usize, c: [u8; 3]| rgb[(y * 6 + x) * 3..(y * 6 + x) * 3 + 3].copy_from_slice(&c);
        set(1, 1, [255, 74, 28]);
        set(3, 2, [0, 0, 1]);
        let (x, y, pw, ph, rgba) = lit_part(w, h, &rgb).unwrap();
        assert_eq!((x, y, pw, ph), (1, 1, 3, 2));
        assert_eq!(rgba.len(), 3 * 2 * 4);
        assert_eq!(&rgba[0..4], &[255, 74, 28, 255]);
        assert_eq!(&rgba[4..8], &[0, 0, 0, 255]);
        assert_eq!(&rgba[(3 + 2) * 4..(3 + 2) * 4 + 4], &[0, 0, 1, 255]);
    }

    #[test]
    fn an_all_black_screen_has_no_lit_part() {
        assert!(lit_part(4, 4, &[0u8; 48]).is_none());
        assert!(lit_part(4, 4, &[7u8; 10]).is_none());
    }
}
