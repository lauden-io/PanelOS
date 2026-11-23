// nspanel-splash: boot animation of the NSPanel Pro open firmware.
//
// Plays splash.bin (made by tools/splash/storyboard.py, pixel-exact) straight
// to the display through a DRM dumb buffer, from the first second of user
// space: the sequence, then the start-up part to the finished picture, then,
// while the panel app is not ready, the waiting loop.
//
// Hand-over, in two steps:
// 1. The panel app sends SIGUSR1 when it wants the display. Once Wi-Fi is up
//    (a default route on wlan0; the panel is no use without the network, so
//    the app may wait for it), or CAP seconds after the start without Wi-Fi,
//    the splash gives up DRM master and creates DONE_FILE ("<ms until the
//    finished picture> <fade-back ms>"). The app opens the display and starts
//    up while this buffer stays on the screen and the splash plays on (the
//    app sets the display only for its first frame).
// 2. The app sends SIGUSR2 when its first frame is ready. The splash ends the
//    start-up part, fades from wherever the waiting loop is back to the
//    finished picture and creates STILL_FILE. The app's first frame is that
//    picture, so nothing jumps.
// The splash keeps the picture until SIGTERM (the app's start-up picture has
// gone) or KEEP seconds; without a request from the app it gives up after
// GIVE_UP seconds.
//
// splash.bin v4: "NSPA", u16 version (4), u16 fps, u16 sequence records,
// u16 part records, u16 fade-in records, u16 loop records, u16 fade-back
// ticks, u16 rest ticks; then the records in that order, each u16 hold
// (ticks of 1/fps), u32 bytes, then spans of changed pixels against the
// previous picture: u16 y, u16 x, u16 n, n x RGB. The part ends on the
// finished picture, which holds the rest ticks before the waiting starts;
// the loop starts and ends on the same (dimmed) picture.
//
// Static binary, no libdrm: plain DRM ioctls.
// SPDX-License-Identifier: AGPL-3.0-or-later

#include <fcntl.h>
#include <signal.h>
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

#define DONE_FILE "/var/run/nspanel-splash.done"
#define STILL_FILE "/var/run/nspanel-splash.still"
#define CAP 30.0      /* seconds from the start: hand over even without Wi-Fi */
#define GIVE_UP 300.0 /* seconds from the start without a request from the app */
#define KEEP 15.0     /* seconds the last picture stays without SIGTERM */

static volatile sig_atomic_t handoff, ready, quit;
static void on_usr1(int s) { (void)s; handoff = 1; }
static void on_usr2(int s) { (void)s; ready = 1; }
static void on_term(int s) { (void)s; quit = 1; }

static uint32_t *fb;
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

static void klog(const char *msg, double t)
{
	char buf[128];
	int k = open("/dev/kmsg", O_WRONLY | O_CLOEXEC);
	if (k < 0)
		return;
	int n = snprintf(buf, sizeof buf, "nspanel-splash: %s after %.1f s\n", msg, t);
	if (n > 0 && write(k, buf, (size_t)n) < 0) {
		/* nothing to do */
	}
	close(k);
}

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
static int given, waiting; // the display is handed over; the waiting part plays (SIGUSR2 ends it)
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
	double left = finished_at - now();
	char text[32];
	snprintf(text, sizeof text, "%u %u\n", left > 0 ? (unsigned)(left * 1000 + 0.5) : 0u,
		 (unsigned)(back_ticks * 1000.0 / fps + 0.5));
	create(DONE_FILE, text);
	given = 1;
}

static int stop(void) { return quit || (waiting && given && ready); }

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

int main(int argc, char **argv)
{
	t0 = now();
	const char *path = argc > 1 ? argv[1] : "/usr/share/nspanel/splash.bin";
	int df = open(path, O_RDONLY);
	struct stat st;
	if (df < 0 || fstat(df, &st) || st.st_size < 20) {
		fprintf(stderr, "nspanel-splash: cannot read %s\n", path);
		return 1;
	}
	const uint8_t *data = mmap(NULL, st.st_size, PROT_READ, MAP_PRIVATE, df, 0);
	if (data == MAP_FAILED || memcmp(data, "NSPA", 4) || rd16(data + 4) != 4) {
		fprintf(stderr, "nspanel-splash: bad data file %s\n", path);
		return 1;
	}
	fps = rd16(data + 6) ? rd16(data + 6) : 30;
	unsigned n_seq = rd16(data + 8), n_part = rd16(data + 10), n_in = rd16(data + 12), n_loop = rd16(data + 14);
	back_ticks = rd16(data + 16);
	unsigned rest_ticks = rd16(data + 18);
	unsigned total = n_seq + n_part + n_in + n_loop;
	struct rec *recs = calloc(total ? total : 1, sizeof *recs);
	const uint8_t *p = data + 20, *end = data + st.st_size;
	unsigned got = 0;
	for (; got < total && p + 6 <= end; got++) {
		recs[got].hold = rd16(p);
		recs[got].len = rd32(p + 2);
		recs[got].p = p + 6;
		if (recs[got].len > (size_t)(end - p - 6))
			break;
		p += 6 + recs[got].len;
	}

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

	tick = now();
	finished_at = tick + (double)(ticks(seq, n_seq) + ticks(part, n_part)) / fps;
	play(seq, n_seq);
	play(part, n_part);
	// The finished picture: it is what the app starts from.
	uint32_t *finished = malloc((size_t)fb_w * fb_h * sizeof *finished);
	if (finished)
		memcpy(finished, shadow, (size_t)fb_w * fb_h * sizeof *finished);
	waiting = 1;
	wait_until(tick += (double)rest_ticks / fps);
	if (!stop() && n_loop && finished) {
		play(fade_in, n_in);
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
