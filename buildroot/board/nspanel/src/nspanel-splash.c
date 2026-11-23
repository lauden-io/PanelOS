// nspanel-splash: boot animation and boot sound of the NSPanel Pro open firmware.
//
// Plays splash.bin (made by tools/splash/storyboard.py, pixel-exact) straight
// to the display through a DRM dumb buffer, from the first second of user
// space: the sequence, then the start-up part to the finished picture, then
// the waiting loop, at least once and on while the panel app is not ready.
// A child process plays the start-up tone from the same file on the same
// clock (boot_sound), at its own volume, unless the panel's settings switch
// it off or set its volume to 0.
//
// Hand-over, in two steps:
// 1. The panel app sends SIGUSR1 when it wants the display. Once Wi-Fi is up
//    (a default route on wlan0; the panel is no use without the network, so
//    the app may wait for it), or CAP seconds after the start without Wi-Fi,
//    the splash gives up DRM master and creates DONE_FILE ("<ms until it may
//    end the waiting> <fade-back ms>"). The app opens the display and starts
//    up while this buffer stays on the screen and the splash plays on (the
//    app sets the display only for its first frame).
// 2. The app sends SIGUSR2 when its first frame is ready. The splash ends the
//    start-up part and the waiting loop's first pass, fades from wherever the
//    waiting loop is back to the finished picture and creates STILL_FILE. The
//    app's first frame is that picture, so nothing jumps.
// The splash keeps the picture until SIGTERM (the app's start-up picture has
// gone) or KEEP seconds; without a request from the app it gives up after
// GIVE_UP seconds.
//
// splash.bin v5: "NSPA", u16 version (5), u16 fps, u16 sequence records,
// u16 part records, u16 fade-in records, u16 loop records, u16 fade-back
// ticks, u16 rest ticks, u32 sound start (microseconds from the start of the
// play at which the tone's first frame is due at the speaker), u32 silent
// frames at the tone's start (not stored), u32 tone frames; then the records
// in that order, each u16 hold (ticks of 1/fps), u32 bytes, then spans of
// changed pixels against the previous picture: u16 y, u16 x, u16 n, n x RGB;
// then the tone frames (48 kHz mono s16). The part ends on the finished
// picture, which holds the rest ticks before the waiting starts; the loop
// starts and ends on the same (dimmed) picture, its last record is its pause.
//
// Static binary, no libdrm or alsa-lib: plain DRM and ALSA ioctls.
// SPDX-License-Identifier: AGPL-3.0-or-later

#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <drm/drm.h>
#include <drm/drm_mode.h>
#include <sound/asound.h>

#define DONE_FILE "/var/run/nspanel-splash.done"
#define STILL_FILE "/var/run/nspanel-splash.still"
#define CAP 30.0      /* seconds from the start: hand over even without Wi-Fi */
#define GIVE_UP 300.0 /* seconds from the start without a request from the app */
#define KEEP 15.0     /* seconds the last picture stays without SIGTERM */
#define SETTINGS "/mnt/persist/nspanel/settings.json" /* the app's settings (app/src/settings.rs) */
#define BOOT_VOLUME 30                                /* percent, the app's default of boot_volume */
#define PERSIST "/mnt/persist"                        /* mounted by S10persist */
#define SOUND_RATE 48000
#define SOUND_SETUP 0.5 /* seconds before the tone's start: settings, mixer, speaker */
#define SOUND_FILL 0.02 /* seconds before it: its first part goes into the speaker's buffer */

static volatile sig_atomic_t handoff, ready, quit;
static void on_usr1(int s) { (void)s; handoff = 1; }
static void on_usr2(int s) { (void)s; ready = 1; }
static void on_term(int s) { (void)s; quit = 1; }

static uint32_t *fb;
static size_t fb_size;
static uint32_t pitch_px, fb_w, fb_h;
static uint32_t *shadow; // what fb shows (fb_w x fb_h): the fade back starts from it

struct rec {
	const uint8_t *p;
	uint32_t len;
	unsigned hold;
};

static uint16_t rd16(const uint8_t *p) { return (uint16_t)(p[0] | p[1] << 8); }
static uint32_t rd32(const uint8_t *p) { return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24; }

static int drm_setup(int fd)
{
	uint32_t conns[8], crtcs[8], encs[8];
	struct drm_mode_card_res res = {0};
	if (ioctl(fd, DRM_IOCTL_MODE_GETRESOURCES, &res) || res.count_connectors > 8 || res.count_crtcs > 8 ||
	    res.count_encoders > 8 || res.count_crtcs == 0)
		return -1;
	res.count_fbs = 0;
	res.connector_id_ptr = (uintptr_t)conns;
	res.crtc_id_ptr = (uintptr_t)crtcs;
	res.encoder_id_ptr = (uintptr_t)encs;
	if (ioctl(fd, DRM_IOCTL_MODE_GETRESOURCES, &res))
		return -1;
	for (uint32_t i = 0; i < res.count_connectors; i++) {
		struct drm_mode_modeinfo modes[16];
		uint32_t enc_ids[8], props[64];
		uint64_t values[64];
		struct drm_mode_get_connector c = {0};
		c.connector_id = conns[i];
		if (ioctl(fd, DRM_IOCTL_MODE_GETCONNECTOR, &c) || c.connection != 1 || c.count_modes == 0)
			continue;
		if (c.count_modes > 16) c.count_modes = 16;
		if (c.count_encoders > 8) c.count_encoders = 8;
		if (c.count_props > 64) c.count_props = 64;
		c.modes_ptr = (uintptr_t)modes;
		c.encoders_ptr = (uintptr_t)enc_ids;
		c.props_ptr = (uintptr_t)props;
		c.prop_values_ptr = (uintptr_t)values;
		if (ioctl(fd, DRM_IOCTL_MODE_GETCONNECTOR, &c))
			continue;
		struct drm_mode_modeinfo *m = &modes[0];
		for (uint32_t k = 0; k < c.count_modes; k++)
			if (modes[k].type & DRM_MODE_TYPE_PREFERRED)
				m = &modes[k];
		uint32_t crtc = crtcs[0];
		if (c.encoder_id) {
			struct drm_mode_get_encoder e = {0};
			e.encoder_id = c.encoder_id;
			if (!ioctl(fd, DRM_IOCTL_MODE_GETENCODER, &e) && e.crtc_id)
				crtc = e.crtc_id;
		}
		struct drm_mode_create_dumb cd = {0};
		cd.width = m->hdisplay;
		cd.height = m->vdisplay;
		cd.bpp = 32;
		if (ioctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &cd))
			return -1;
		struct drm_mode_fb_cmd f = {0};
		f.width = cd.width;
		f.height = cd.height;
		f.pitch = cd.pitch;
		f.bpp = 32;
		f.depth = 24;
		f.handle = cd.handle;
		if (ioctl(fd, DRM_IOCTL_MODE_ADDFB, &f))
			return -1;
		struct drm_mode_map_dumb md = {0};
		md.handle = cd.handle;
		if (ioctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &md))
			return -1;
		fb = mmap(NULL, cd.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, md.offset);
		if (fb == MAP_FAILED)
			return -1;
		memset(fb, 0, cd.size);
		fb_size = cd.size;
		pitch_px = cd.pitch / 4;
		fb_w = cd.width;
		fb_h = cd.height;
		struct drm_mode_crtc sc = {0};
		sc.crtc_id = crtc;
		sc.fb_id = f.fb_id;
		sc.set_connectors_ptr = (uintptr_t)&conns[i];
		sc.count_connectors = 1;
		sc.mode = *m;
		sc.mode_valid = 1;
		return ioctl(fd, DRM_IOCTL_MODE_SETCRTC, &sc) ? -1 : 0;
	}
	return -1;
}

// Checks one record's spans against the display (draw = 0) or draws them.
static int spans(const struct rec *r, int draw)
{
	const uint8_t *p = r->p, *end = r->p + r->len;
	while (p + 6 <= end) {
		uint32_t y = rd16(p), x = rd16(p + 2), n = rd16(p + 4);
		p += 6;
		if (p + 3 * n > end || y >= fb_h || x + n > fb_w)
			return -1;
		if (draw) {
			uint32_t *row = fb + (size_t)y * pitch_px + x, *mirror = shadow + (size_t)y * fb_w + x;
			for (uint32_t i = 0; i < n; i++)
				row[i] = mirror[i] = (uint32_t)p[3 * i] << 16 | (uint32_t)p[3 * i + 1] << 8 | p[3 * i + 2];
		}
		p += 3 * n;
	}
	return p == end ? 0 : -1;
}

static double now(void)
{
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return ts.tv_sec + ts.tv_nsec / 1e9;
}

static void klogf(const char *fmt, ...)
{
	char buf[192];
	int k = open("/dev/kmsg", O_WRONLY | O_CLOEXEC);
	if (k < 0)
		return;
	int n = snprintf(buf, sizeof buf, "nspanel-splash: ");
	va_list ap;
	va_start(ap, fmt);
	int m = vsnprintf(buf + n, sizeof buf - n - 1, fmt, ap);
	va_end(ap);
	if (m > 0) {
		n += m < (int)(sizeof buf - n - 1) ? m : (int)(sizeof buf - n - 2);
		buf[n++] = '\n';
		if (write(k, buf, (size_t)n) < 0) {
			/* nothing to do */
		}
	}
	close(k);
}

static void klog(const char *msg, double t) { klogf("%s after %.1f s", msg, t); }

static int wifi_up(void)
{
	char line[256];
	int up = 0;
	FILE *f = fopen("/proc/net/route", "r");
	if (!f)
		return 0;
	while (!up && fgets(line, sizeof line, f))
		up = !strncmp(line, "wlan0\t00000000\t", 15);
	fclose(f);
	return up;
}

// Written whole under another name, then renamed: the app never reads half a file.
static void create(const char *path, const char *text)
{
	char tmp[64];
	snprintf(tmp, sizeof tmp, "%s.new", path);
	int d = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
	if (d < 0)
		return;
	if (text && write(d, text, strlen(text)) < 0) {
		/* the file says enough without its text */
	}
	close(d);
	rename(tmp, path);
}

static int drm_fd;
static unsigned fps, back_ticks;
static double t0, tick;   // the start; the time of the next picture
static double finished_at; // when the start-up part reaches the finished picture
static double first_pass_at; // when the waiting loop's first pass is over (the waiting may end from then)
static int given, waiting; // the display is handed over; the waiting part plays (SIGUSR2 ends it)
static int passed;         // the light band has run across the name once
static double wifi_checked;

// The first step of the hand-over, as soon as the app has asked and Wi-Fi is
// up (or CAP has passed).
static void maybe_give(void)
{
	if (given || !handoff || now() - wifi_checked < 0.1)
		return;
	wifi_checked = now();
	int wifi = wifi_up();
	if (!wifi && now() - t0 < CAP)
		return;
	klog(wifi ? "display handed over, Wi-Fi up," : "display handed over without Wi-Fi", now() - t0);
	ioctl(drm_fd, DRM_IOCTL_DROP_MASTER, 0);
	double left = first_pass_at - now();
	char text[32];
	snprintf(text, sizeof text, "%u %u\n", left > 0 ? (unsigned)(left * 1000 + 0.5) : 0u,
		 (unsigned)(back_ticks * 1000.0 / fps + 0.5));
	create(DONE_FILE, text);
	given = 1;
}

static int stop(void) { return quit || (waiting && passed && given && ready); }

static void wait_until(double t)
{
	// in short steps: the hand-over is checked meanwhile (a signal cuts a sleep short)
	for (double d; !stop() && (d = t - now()) > 0;) {
		if (d > 0.02)
			d = 0.02;
		struct timespec ts = {0, (long)(d * 1e9)};
		nanosleep(&ts, NULL);
		maybe_give();
	}
}

static void play(const struct rec *r, unsigned n)
{
	for (unsigned i = 0; i < n && !stop(); i++) {
		spans(&r[i], 1);
		wait_until(tick += (double)(r[i].hold ? r[i].hold : 1) / fps);
	}
}

static unsigned ticks(const struct rec *r, unsigned n)
{
	unsigned t = 0;
	for (unsigned i = 0; i < n; i++)
		t += r[i].hold ? r[i].hold : 1;
	return t;
}

// From the picture on the screen back to `to` (smoothstep) over `n` pictures;
// only the box around the pixels that differ is redrawn.
static void fade_to(const uint32_t *to, unsigned n)
{
	uint32_t x0 = fb_w, y0 = fb_h, x1 = 0, y1 = 0;
	for (uint32_t y = 0; y < fb_h; y++)
		for (uint32_t x = 0; x < fb_w; x++)
			if (shadow[(size_t)y * fb_w + x] != to[(size_t)y * fb_w + x]) {
				if (x < x0) x0 = x;
				if (x > x1) x1 = x;
				if (y < y0) y0 = y;
				if (y > y1) y1 = y;
			}
	if (x0 > x1)
		return;
	tick = now();
	for (unsigned f = 1; f <= n && !quit; f++) {
		double t = (double)f / n;
		int k = f == n ? 256 : (int)(t * t * (3 - 2 * t) * 256 + 0.5);
		for (uint32_t y = y0; y <= y1; y++) {
			const uint32_t *a = shadow + (size_t)y * fb_w, *b = to + (size_t)y * fb_w;
			uint32_t *row = fb + (size_t)y * pitch_px;
			for (uint32_t x = x0; x <= x1; x++) {
				uint32_t px = 0;
				for (int sh = 0; sh <= 16; sh += 8) {
					int ca = a[x] >> sh & 0xff, cb = b[x] >> sh & 0xff;
					px |= (uint32_t)(ca + ((cb - ca) * k + (cb >= ca ? 128 : -128)) / 256) << sh;
				}
				row[x] = px;
			}
		}
		wait_until(tick += 1.0 / fps);
	}
	for (uint32_t y = y0; y <= y1; y++)
		memcpy(shadow + (size_t)y * fb_w + x0, to + (size_t)y * fb_w + x0, (x1 - x0 + 1) * sizeof *shadow);
}

// ---------- the boot sound ----------

static void sleep_until(double t)
{
	struct timespec ts = {(time_t)t, (long)((t - (double)(time_t)t) * 1e9)};
	while (clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &ts, NULL) == EINTR) {
		/* again */
	}
}

// The value text of a key of the settings' top-level object, or NULL.
static const char *json_key(const char *s, const char *key)
{
	size_t n = strlen(key);
	int depth = 0;
	for (const char *p = s; *p; p++) {
		if (*p == '{' || *p == '[') {
			depth++;
		} else if (*p == '}' || *p == ']') {
			depth--;
		} else if (*p == '"') {
			const char *q = p + 1;
			while (*q && *q != '"')
				q += q[0] == '\\' && q[1] ? 2 : 1;
			if (!*q)
				return NULL;
			const char *v = q + 1;
			while (isspace((unsigned char)*v))
				v++;
			if (depth == 1 && *v == ':' && (size_t)(q - p - 1) == n && !memcmp(p + 1, key, n)) {
				for (v++; isspace((unsigned char)*v); v++) {
					/* to the value */
				}
				return v;
			}
			p = q;
		}
	}
	return NULL;
}

static int persist_mounted(void)
{
	char line[512], dir[256];
	int found = 0;
	FILE *f = fopen("/proc/self/mounts", "r");
	while (f && !found && fgets(line, sizeof line, f))
		found = sscanf(line, "%*s %255s", dir) == 1 && !strcmp(dir, PERSIST);
	if (f)
		fclose(f);
	return found;
}

#define SOUND_OFF (-1)     /* switched off in the settings */
#define SOUND_UNKNOWN (-2) /* the settings cannot be read */

// The boot sound's volume (percent), from the app's settings: boot_sound (on
// by default) and boot_volume (the boot sound's own level, BOOT_VOLUME by
// default; no other volume of the panel changes it). No settings file on the
// mounted settings partition (a new panel): the defaults. Settings that cannot
// be read (the partition not mounted, an unreadable or odd file):
// SOUND_UNKNOWN, no sound then.
static int sound_volume(void)
{
	if (!persist_mounted())
		return SOUND_UNKNOWN;
	int fd = open(SETTINGS, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return errno == ENOENT ? BOOT_VOLUME : SOUND_UNKNOWN;
	struct stat st;
	char *text = NULL;
	ssize_t got = -1;
	if (!fstat(fd, &st) && st.st_size > 0 && st.st_size < (1 << 22) && (text = malloc((size_t)st.st_size + 1)))
		got = read(fd, text, (size_t)st.st_size);
	close(fd);
	int volume = SOUND_UNKNOWN;
	if (got == st.st_size) {
		text[got] = 0;
		const char *start = text;
		while (isspace((unsigned char)*start))
			start++;
		const char *on = *start == '{' ? json_key(start, "boot_sound") : NULL;
		const char *v = *start == '{' ? json_key(start, "boot_volume") : NULL;
		if (*start != '{' || (on && strncmp(on, "true", 4) && strncmp(on, "false", 5)))
			volume = SOUND_UNKNOWN;
		else if (on && !strncmp(on, "false", 5))
			volume = SOUND_OFF;
		else if (!v)
			volume = BOOT_VOLUME;
		else if (isdigit((unsigned char)*v))
			volume = (int)(strtol(v, NULL, 10) > 100 ? 100 : strtol(v, NULL, 10));
	}
	free(text);
	return volume;
}

// The codec's digital volume for a percentage, as the app sets it (app/src/hw.rs
// set_volume: 0..255 = -95..0 dB in 0.375 dB steps, 100 % = 0 dB, every
// percent 0.4 dB less): 255 - round((100 - p) * 16 / 15).
static long codec_volume(int percent)
{
	long v = 255 - ((100 - percent) * 16L + 7) / 15;
	return percent <= 0 ? 0 : v < 1 ? 1 : v;
}

// The card number of the rk809 codec (/proc/asound/cards), or -1.
static int sound_card(void)
{
	char line[256], id[32];
	int card = -1, n;
	FILE *f = fopen("/proc/asound/cards", "r");
	while (f && card < 0 && fgets(line, sizeof line, f))
		if (sscanf(line, " %d [%31[^] ]", &n, id) == 2 && !strcmp(id, "rk809"))
			card = n;
	if (f)
		fclose(f);
	return card;
}

// Sets every channel of a mixer control: to `value`, or for an enumeration to
// the item named `item`.
static int ctl_set(int fd, const char *name, long value, const char *item)
{
	struct snd_ctl_elem_info info;
	memset(&info, 0, sizeof info);
	info.id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
	snprintf((char *)info.id.name, sizeof info.id.name, "%s", name);
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_INFO, &info) || info.count == 0 || info.count > 128)
		return -1;
	struct snd_ctl_elem_value v;
	memset(&v, 0, sizeof v);
	v.id = info.id;
	if (item) {
		unsigned i, n = info.value.enumerated.items;
		if (info.type != SNDRV_CTL_ELEM_TYPE_ENUMERATED)
			return -1;
		for (i = 0; i < n; i++) {
			struct snd_ctl_elem_info e = info;
			e.value.enumerated.item = i;
			if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_INFO, &e))
				return -1;
			if (!strcmp(e.value.enumerated.name, item))
				break;
		}
		if (i == n)
			return -1;
		for (unsigned c = 0; c < info.count; c++)
			v.value.enumerated.item[c] = i;
	} else {
		if (info.type != SNDRV_CTL_ELEM_TYPE_INTEGER)
			return -1;
		if (value < info.value.integer.min)
			value = info.value.integer.min;
		if (value > info.value.integer.max)
			value = info.value.integer.max;
		for (unsigned c = 0; c < info.count; c++)
			v.value.integer.value[c] = value;
	}
	return ioctl(fd, SNDRV_CTL_IOCTL_ELEM_WRITE, &v);
}

// The values of an integer mixer control in *v (its id filled in): the number
// of channels, or -1.
static int ctl_get(int fd, const char *name, struct snd_ctl_elem_value *v)
{
	struct snd_ctl_elem_info info;
	memset(&info, 0, sizeof info);
	info.id.iface = SNDRV_CTL_ELEM_IFACE_MIXER;
	snprintf((char *)info.id.name, sizeof info.id.name, "%s", name);
	if (ioctl(fd, SNDRV_CTL_IOCTL_ELEM_INFO, &info) || info.type != SNDRV_CTL_ELEM_TYPE_INTEGER || info.count == 0 ||
	    info.count > 128)
		return -1;
	memset(v, 0, sizeof *v);
	v->id = info.id;
	return ioctl(fd, SNDRV_CTL_IOCTL_ELEM_READ, v) ? -1 : (int)info.count;
}

static struct snd_mask *hw_mask(struct snd_pcm_hw_params *p, int n) { return &p->masks[n - SNDRV_PCM_HW_PARAM_FIRST_MASK]; }
static struct snd_interval *hw_iv(struct snd_pcm_hw_params *p, int n) { return &p->intervals[n - SNDRV_PCM_HW_PARAM_FIRST_INTERVAL]; }

static void hw_bit(struct snd_pcm_hw_params *p, int n, unsigned bit)
{
	struct snd_mask *m = hw_mask(p, n);
	memset(m, 0, sizeof *m);
	m->bits[bit >> 5] = 1u << (bit & 31);
}

static void hw_int(struct snd_pcm_hw_params *p, int n, unsigned v)
{
	struct snd_interval *i = hw_iv(p, n);
	memset(i, 0, sizeof *i);
	i->min = i->max = v;
	i->integer = 1;
}

// The whole value in the interval nearest to v.
static unsigned hw_near(struct snd_pcm_hw_params *p, int n, unsigned v)
{
	const struct snd_interval *i = hw_iv(p, n);
	unsigned lo = i->min + (i->openmin ? 1 : 0), hi = i->max - (i->openmax ? 1 : 0);
	return v < lo ? lo : v > hi ? hi : v;
}

// The speaker as the app opens it (48 kHz, 16 bits, two channels): periods of
// about 1024 frames, a buffer of about a quarter second, started by hand
// (SNDRV_PCM_IOCTL_START), stopped by an underrun. Its buffer size in frames
// in *buffer. While the app holds the speaker the boot sound gives way (the
// open does not wait); the app's own open waits until the tone is over.
static int pcm_open(int card, unsigned *period, unsigned *buffer)
{
	char path[32];
	snprintf(path, sizeof path, "/dev/snd/pcmC%dD0p", card);
	int fd = open(path, O_RDWR | O_CLOEXEC | O_NONBLOCK);
	if (fd < 0)
		return -1;
	int fl = fcntl(fd, F_GETFL);
	if (fl < 0 || fcntl(fd, F_SETFL, fl & ~O_NONBLOCK))
		goto fail;
	struct snd_pcm_hw_params hw;
	memset(&hw, 0, sizeof hw);
	for (int n = SNDRV_PCM_HW_PARAM_FIRST_MASK; n <= SNDRV_PCM_HW_PARAM_LAST_MASK; n++)
		memset(hw_mask(&hw, n), 0xff, sizeof(struct snd_mask));
	for (int n = SNDRV_PCM_HW_PARAM_FIRST_INTERVAL; n <= SNDRV_PCM_HW_PARAM_LAST_INTERVAL; n++)
		hw_iv(&hw, n)->max = ~0u;
	hw_bit(&hw, SNDRV_PCM_HW_PARAM_ACCESS, SNDRV_PCM_ACCESS_RW_INTERLEAVED);
	hw_bit(&hw, SNDRV_PCM_HW_PARAM_FORMAT, SNDRV_PCM_FORMAT_S16_LE);
	hw_bit(&hw, SNDRV_PCM_HW_PARAM_SUBFORMAT, SNDRV_PCM_SUBFORMAT_STD);
	hw_int(&hw, SNDRV_PCM_HW_PARAM_SAMPLE_BITS, 16);
	hw_int(&hw, SNDRV_PCM_HW_PARAM_FRAME_BITS, 32);
	hw_int(&hw, SNDRV_PCM_HW_PARAM_CHANNELS, 2);
	hw_int(&hw, SNDRV_PCM_HW_PARAM_RATE, SOUND_RATE);
	hw.rmask = ~0u;
	if (ioctl(fd, SNDRV_PCM_IOCTL_HW_REFINE, &hw))
		goto fail;
	hw_int(&hw, SNDRV_PCM_HW_PARAM_PERIOD_SIZE, hw_near(&hw, SNDRV_PCM_HW_PARAM_PERIOD_SIZE, 1024));
	hw.rmask = ~0u;
	if (ioctl(fd, SNDRV_PCM_IOCTL_HW_REFINE, &hw))
		goto fail;
	*period = hw_iv(&hw, SNDRV_PCM_HW_PARAM_PERIOD_SIZE)->min;
	hw_int(&hw, SNDRV_PCM_HW_PARAM_PERIODS, hw_near(&hw, SNDRV_PCM_HW_PARAM_PERIODS, (SOUND_RATE / 4 + *period - 1) / *period));
	hw.rmask = ~0u;
	if (ioctl(fd, SNDRV_PCM_IOCTL_HW_PARAMS, &hw))
		goto fail;
	*period = hw_iv(&hw, SNDRV_PCM_HW_PARAM_PERIOD_SIZE)->min;
	*buffer = hw_iv(&hw, SNDRV_PCM_HW_PARAM_BUFFER_SIZE)->min;
	struct snd_pcm_sw_params sw;
	memset(&sw, 0, sizeof sw);
	sw.tstamp_mode = SNDRV_PCM_TSTAMP_NONE;
	sw.period_step = 1;
	sw.avail_min = *period;
	sw.start_threshold = (snd_pcm_uframes_t)*buffer * 2; // more than it holds: never starts by itself
	sw.stop_threshold = *buffer;
	if (*period == 0 || *buffer < *period || ioctl(fd, SNDRV_PCM_IOCTL_SW_PARAMS, &sw) || ioctl(fd, SNDRV_PCM_IOCTL_PREPARE))
		goto fail;
	return fd;
fail:;
	int e = errno;
	close(fd);
	errno = e;
	return -1;
}

// The tone file's frames from `at` on, as stereo frames (its silent start is not stored).
static void tone_frames(int16_t *out, const uint8_t *tone, uint32_t lead, uint32_t frames, uint32_t at, unsigned n)
{
	for (unsigned i = 0; i < n; i++, at++) {
		int16_t s = at >= lead && at - lead < frames ? (int16_t)rd16(tone + 2 * (size_t)(at - lead)) : 0;
		out[2 * i] = out[2 * i + 1] = s;
	}
}

static int pcm_write(int fd, const int16_t *frames, unsigned n)
{
	struct snd_xferi x;
	memset(&x, 0, sizeof x);
	x.buf = (void *)frames;
	x.frames = n;
	return ioctl(fd, SNDRV_PCM_IOCTL_WRITEI_FRAMES, &x) || x.result != (snd_pcm_sframes_t)n ? -1 : 0;
}

// The tone on the opened speaker: the tone file plays from its first frame at
// `start` (CLOCK_MONOTONIC, the clock of the pictures), its tail left out. The
// speaker is started by hand at that moment; a late start drops as much of the
// tone's silent start, so the tone stays on time. Logged with how far off the
// start was.
static void play_tone(int fd, unsigned period, unsigned buffer, const uint8_t *tone, uint32_t lead, uint32_t frames,
		      double start, int volume)
{
	int16_t *chunk = malloc((size_t)period * 4);
	uint32_t total = lead + frames;
	sleep_until(start - SOUND_FILL);
	double t = now();
	// woken late: the silent start absorbs it (the tone itself is never cut)
	uint32_t at = t > start ? (uint32_t)((t - start) * SOUND_RATE + 0.5) : 0, from = at;
	if (!chunk || at >= lead) {
		klogf("boot sound: %s", chunk ? "too late, not played" : "no memory");
		free(chunk);
		return;
	}
	for (unsigned n; at < total && at - from < buffer; at += n) {
		n = total - at < period ? total - at : period;
		if (n > buffer - (at - from))
			n = buffer - (at - from);
		tone_frames(chunk, tone, lead, frames, at, n);
		if (pcm_write(fd, chunk, n))
			break;
	}
	double due = start + (double)from / SOUND_RATE;
	sleep_until(due);
	int started = !ioctl(fd, SNDRV_PCM_IOCTL_START);
	double off = now() - due;
	int broke = !started;
	for (unsigned n; started && at < total; at += n) {
		n = total - at < period ? total - at : period;
		tone_frames(chunk, tone, lead, frames, at, n);
		if ((broke = pcm_write(fd, chunk, n)))
			break;
	}
	if (started && !broke)
		ioctl(fd, SNDRV_PCM_IOCTL_DRAIN);
	free(chunk);
	if (broke)
		klogf("boot sound broke off (%s)", strerror(errno));
	else
		klogf("boot sound at %d %%: started %.1f ms after its time (%.0f ms of its silent start dropped), buffer %u frames",
		      volume, off * 1e3, from * 1e3 / SOUND_RATE, buffer);
}

// The boot sound, in a child process (the pictures go on meanwhile), set up
// SOUND_SETUP before `start`. The speaker plays it at the boot sound's own
// level: the codec's volume is set to it for the tone and set back afterwards
// to what it was (S30audio's or the app's), unless something changed it
// meanwhile (then that stays).
static void boot_sound(const uint8_t *tone, uint32_t lead, uint32_t frames, double start)
{
	sleep_until(start - SOUND_SETUP);
	int volume = sound_volume(), card = -1, fd = -1;
	if (volume == 0 || volume == SOUND_OFF) {
		klogf(volume ? "boot sound switched off" : "boot sound: volume 0");
		return;
	}
	if (volume == SOUND_UNKNOWN) {
		klogf("boot sound: the settings cannot be read, no sound");
		return;
	}
	if ((card = sound_card()) < 0) {
		klogf("boot sound: no sound card");
		return;
	}
	unsigned period = 0, buffer = 0;
	if ((fd = pcm_open(card, &period, &buffer)) < 0) {
		klogf("boot sound: the speaker cannot be opened (%s)", strerror(errno));
		return;
	}
	// the speaker path (S30audio sets it too, a moment after the start) and the boot sound's level
	char path[32];
	snprintf(path, sizeof path, "/dev/snd/controlC%d", card);
	int ctl = open(path, O_RDWR | O_CLOEXEC);
	struct snd_ctl_elem_value before, now_set;
	long level = codec_volume(volume);
	int channels = ctl >= 0 ? ctl_get(ctl, "Master Playback Volume", &before) : -1;
	if (channels < 0 || ctl_set(ctl, "Playback Mux", 0, "SPK") || ctl_set(ctl, "Master Playback Volume", level, NULL)) {
		klogf("boot sound: the mixer cannot be set");
	} else {
		play_tone(fd, period, buffer, tone, lead, frames, start, volume);
		int same = ctl_get(ctl, "Master Playback Volume", &now_set) == channels;
		for (int c = 0; same && c < channels; c++)
			same = now_set.value.integer.value[c] == level;
		if (same && ioctl(ctl, SNDRV_CTL_IOCTL_ELEM_WRITE, &before))
			klogf("boot sound: the volume cannot be set back");
	}
	if (ctl >= 0)
		close(ctl);
	close(fd);
}

int main(int argc, char **argv)
{
	t0 = now();
	const char *path = argc > 1 ? argv[1] : "/usr/share/nspanel/splash.bin";
	int df = open(path, O_RDONLY);
	struct stat st;
	if (df < 0 || fstat(df, &st) || st.st_size < 32) {
		fprintf(stderr, "nspanel-splash: cannot read %s\n", path);
		return 1;
	}
	const uint8_t *data = mmap(NULL, st.st_size, PROT_READ, MAP_PRIVATE, df, 0);
	if (data == MAP_FAILED || memcmp(data, "NSPA", 4) || rd16(data + 4) != 5) {
		fprintf(stderr, "nspanel-splash: bad data file %s\n", path);
		return 1;
	}
	fps = rd16(data + 6) ? rd16(data + 6) : 30;
	unsigned n_seq = rd16(data + 8), n_part = rd16(data + 10), n_in = rd16(data + 12), n_loop = rd16(data + 14);
	back_ticks = rd16(data + 16);
	unsigned rest_ticks = rd16(data + 18);
	uint32_t sound_us = rd32(data + 20), sound_lead = rd32(data + 24), sound_frames = rd32(data + 28);
	unsigned total = n_seq + n_part + n_in + n_loop;
	struct rec *recs = calloc(total ? total : 1, sizeof *recs);
	const uint8_t *p = data + 32, *end = data + st.st_size;
	unsigned got = 0;
	for (; got < total && p + 6 <= end; got++) {
		recs[got].hold = rd16(p);
		recs[got].len = rd32(p + 2);
		recs[got].p = p + 6;
		if (recs[got].len > (size_t)(end - p - 6))
			break;
		p += 6 + recs[got].len;
	}
	// the tone follows the records
	const uint8_t *tone = got == total && sound_frames && (size_t)(end - p) >= 2 * (size_t)sound_frames ? p : NULL;

	signal(SIGUSR1, on_usr1);
	signal(SIGUSR2, on_usr2);
	signal(SIGTERM, on_term);
	signal(SIGINT, on_term);
	unlink(DONE_FILE);
	unlink(STILL_FILE);
	drm_fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
	if (drm_fd < 0 || drm_setup(drm_fd) || !(shadow = calloc((size_t)fb_w * fb_h, sizeof *shadow))) {
		fprintf(stderr, "nspanel-splash: no display\n");
		return 1;
	}
	// Only consistent records are played: a broken part ends the play there, a
	// broken waiting part means no waiting loop.
	for (unsigned i = 0; i < got; i++)
		if (spans(&recs[i], 0)) {
			got = i;
			break;
		}
	if (got < total) {
		n_in = n_loop = 0;
		if (got < n_seq + n_part)
			n_part = got > n_seq ? got - n_seq : 0;
		if (got < n_seq)
			n_seq = got;
	}
	const struct rec *seq = recs, *part = seq + n_seq, *fade_in = part + n_part, *loop = fade_in + n_in;

	signal(SIGCHLD, SIG_IGN); // the sound's process ends on its own (no zombie)
	tick = now();
	if (tone && fork() == 0) {
		signal(SIGUSR1, SIG_IGN);
		signal(SIGUSR2, SIG_IGN);
		signal(SIGTERM, SIG_DFL);
		signal(SIGINT, SIG_DFL);
		munmap(fb, fb_size);
		close(drm_fd);
		boot_sound(tone, sound_lead, sound_frames, tick + sound_us / 1e6);
		_exit(0);
	}
	finished_at = tick + (double)(ticks(seq, n_seq) + ticks(part, n_part)) / fps;
	// the waiting may end once the light band has run across the name (the loop
	// without its pause), or at once without a waiting loop
	first_pass_at = n_loop > 1 ? finished_at + (double)(rest_ticks + ticks(fade_in, n_in) + ticks(loop, n_loop - 1)) / fps
				   : finished_at;
	play(seq, n_seq);
	play(part, n_part);
	// The finished picture: it is what the app starts from.
	uint32_t *finished = malloc((size_t)fb_w * fb_h * sizeof *finished);
	if (finished)
		memcpy(finished, shadow, (size_t)fb_w * fb_h * sizeof *finished);
	passed = !(n_loop > 1 && finished);
	waiting = 1;
	wait_until(tick += (double)rest_ticks / fps);
	if (!passed) {
		// at least once, also when the app is ready
		play(fade_in, n_in);
		play(loop, n_loop - 1);
		passed = 1;
		play(loop + n_loop - 1, 1);
		while (!stop() && now() - t0 < GIVE_UP)
			play(loop, n_loop);
	}
	while (!stop() && now() - t0 < GIVE_UP)
		wait_until(now() + 0.05);
	waiting = 0;
	if (given && !quit) {
		if (finished)
			fade_to(finished, back_ticks);
		create(STILL_FILE, NULL);
		klog("hand-over picture still", now() - t0);
		// Keep the picture (and this buffer) until the app has drawn its own.
		for (double until = now() + KEEP; !quit && now() < until;)
			usleep(50000);
	}
	unlink(DONE_FILE);
	unlink(STILL_FILE);
	return 0;
}
