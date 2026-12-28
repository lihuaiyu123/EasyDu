#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdio.h>
#include "fbink/fbink.h"

static int g_fbfd = -1;
static unsigned char *g_fb_ptr = NULL;
static size_t g_fb_size = 0;
static FBInkState g_state;
static int g_rotated_180 = 0;

void easydu_fb_close(void);

void easydu_fb_set_rotated_180(int rotated) {
    g_rotated_180 = rotated ? 1 : 0;
}

int easydu_fb_open(int *width, int *height) {
    if (!width || !height) {
        return -1;
    }
    if (g_fbfd >= 0) {
        easydu_fb_close();
    }
    FBInkConfig cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.is_quiet = true;

    g_fbfd = fbink_open();
    if (g_fbfd < 0) {
        fprintf(stderr, "[easydu-fb] fbink_open failed: %d\n", g_fbfd);
        return -2;
    }

    int rc = fbink_init(g_fbfd, &cfg);
    if (rc < 0) {
        fprintf(stderr, "[easydu-fb] fbink_init failed: %d\n", rc);
        fbink_close(g_fbfd);
        g_fbfd = -1;
        return -3;
    }

    memset(&g_state, 0, sizeof(g_state));
    fbink_get_state(&cfg, &g_state);

    if (g_state.bpp != 8) {
        fprintf(stderr, "[easydu-fb] unsupported bpp=%u (expected 8)\n", g_state.bpp);
        fbink_close(g_fbfd);
        g_fbfd = -1;
        return -4;
    }

    g_fb_size = 0;
    g_fb_ptr = fbink_get_fb_pointer(g_fbfd, &g_fb_size);
    if (!g_fb_ptr || g_fb_size == 0) {
        fprintf(stderr, "[easydu-fb] fbink_get_fb_pointer failed\n");
        fbink_close(g_fbfd);
        g_fbfd = -1;
        return -5;
    }

    *width = (int)g_state.view_width;
    *height = (int)g_state.view_height;
    fprintf(stderr, "[easydu-fb] open ok: %dx%d stride=%u bpp=%u inverted=%d\n",
            *width, *height, g_state.scanline_stride, g_state.bpp,
            g_state.inverted_grayscale ? 1 : 0);
    return 0;
}

/* Refresh modes shared with Rust (display::fbink::RefreshMode):
 * 0 = AUTO (partial, waveform chosen by FBInk)
 * 1 = GC16 partial (any-to-any waveform, no black flash; menus)
 * 2 = GC16 flashing (any-to-any waveform with black flash)
 * 3 = GL16 partial (from-white waveform; NOT for menus: over dark
 *     covers/menu text it under-drives pixels and the previous
 *     frame shows through, confirmed on device even full-screen
 *     with a wait fence)
 * 4 = DU partial (1-bit fast; user-local mode set)
 * 5 = A2 partial (1-bit fastest; user-local mode set)
 * Modes 1-3 are fenced with fbink_wait_for_complete and logged
 * to stderr (-> easydu.log) so on-device refreshes can be
 * read back: mode, region, refresh rc, wait rc. */
static void log_and_fence(int mode, const char *what, int top_y, int region_h, int rc) {
    int wait_rc = 0;
    if (rc >= 0 && mode >= 1 && mode <= 3) {
        wait_rc = fbink_wait_for_complete(g_fbfd, LAST_MARKER);
    }
    if (mode >= 1 && mode <= 3) {
        fprintf(stderr,
                "[easydu-fb] refresh %s mode=%d top=%d h=%d rc=%d wait_rc=%d\n",
                what, mode, top_y, region_h, rc, wait_rc);
        fflush(stderr);
    }
}

static void apply_refresh_mode(FBInkConfig *rcfg, int mode) {
    rcfg->is_quiet = true;
    rcfg->is_flashing = (mode == 2);
    rcfg->wfm_mode = (mode == 1 || mode == 2) ? WFM_GC16
                     : (mode == 3) ? WFM_GL16
                     : (mode == 4) ? WFM_DU
                     : (mode == 5) ? WFM_A2 : WFM_AUTO;
}

int easydu_fb_draw_y8_mode(const uint8_t *buf, int width, int height, int mode) {
    if (g_fbfd < 0 || !g_fb_ptr || !buf || width <= 0 || height <= 0) {
        return -1;
    }

    uint32_t stride = g_state.scanline_stride;
    if (stride == 0 || (uint32_t)width > stride) {
        return -2;
    }
    if ((size_t)height > g_fb_size / (size_t)stride) {
        return -3;
    }

    if (!g_rotated_180) {
        if (!g_state.inverted_grayscale) {
            for (int y = 0; y < height; y++) {
                memcpy(g_fb_ptr + (size_t)y * stride, buf + (size_t)y * (size_t)width, (size_t)width);
            }
        } else {
            for (int y = 0; y < height; y++) {
                unsigned char *dst = g_fb_ptr + (size_t)y * stride;
                const uint8_t *src = buf + (size_t)y * (size_t)width;
                for (int x = 0; x < width; x++) {
                    dst[x] = (unsigned char)(255u - src[x]);
                }
            }
        }
    } else if (!g_state.inverted_grayscale) {
        for (int y = 0; y < height; y++) {
            unsigned char *dst = g_fb_ptr + (size_t)(height - 1 - y) * stride;
            const uint8_t *src = buf + (size_t)y * (size_t)width;
            for (int x = 0; x < width; x++) {
                dst[width - 1 - x] = src[x];
            }
        }
    } else {
        for (int y = 0; y < height; y++) {
            unsigned char *dst = g_fb_ptr + (size_t)(height - 1 - y) * stride;
            const uint8_t *src = buf + (size_t)y * (size_t)width;
            for (int x = 0; x < width; x++) {
                dst[width - 1 - x] = (unsigned char)(255u - src[x]);
            }
        }
    }

    FBInkConfig rcfg;
    memset(&rcfg, 0, sizeof(rcfg));
    apply_refresh_mode(&rcfg, mode);

    int rc = fbink_refresh(g_fbfd, 0, 0, (uint32_t)width, (uint32_t)height, &rcfg);
    log_and_fence(mode, "full", 0, height, rc);
    if (rc < 0) {
        fprintf(stderr, "[easydu-fb] fbink_refresh failed: %d\n", rc);
        return rc;
    }
    return 0;
}

static int draw_y8_region_with_wfm(const uint8_t *buf, int width, int height,
                                   int top_y, int region_h, int mode) {
    if (g_fbfd < 0 || !g_fb_ptr || !buf || width <= 0 || height <= 0) {
        return -1;
    }
    uint32_t stride = g_state.scanline_stride;
    if (stride == 0 || (uint32_t)width > stride || (size_t)height > g_fb_size / (size_t)stride) {
        return -2;
    }

    if (region_h <= 0) {
        return 0;
    }
    if (top_y < 0) {
        if (region_h <= -top_y) {
            return 0;
        }
        region_h += top_y;
        top_y = 0;
    }
    if (top_y >= height || region_h <= 0) {
        return 0;
    }
    if (region_h > height - top_y) {
        region_h = height - top_y;
    }

    int end_y = top_y + region_h;
    int phys_top_y = g_rotated_180 ? (height - end_y) : top_y;
    if (!g_rotated_180) {
        if (!g_state.inverted_grayscale) {
            for (int y = top_y; y < end_y; y++) {
                memcpy(g_fb_ptr + (size_t)y * stride,
                       buf + (size_t)y * (size_t)width,
                       (size_t)width);
            }
        } else {
            for (int y = top_y; y < end_y; y++) {
                unsigned char *dst = g_fb_ptr + (size_t)y * stride;
                const uint8_t *src = buf + (size_t)y * (size_t)width;
                for (int x = 0; x < width; x++) {
                    dst[x] = (unsigned char)(255u - src[x]);
                }
            }
        }
    } else if (!g_state.inverted_grayscale) {
        for (int y = top_y; y < end_y; y++) {
            unsigned char *dst = g_fb_ptr + (size_t)(height - 1 - y) * stride;
            const uint8_t *src = buf + (size_t)y * (size_t)width;
            for (int x = 0; x < width; x++) {
                dst[width - 1 - x] = src[x];
            }
        }
    } else {
        for (int y = top_y; y < end_y; y++) {
            unsigned char *dst = g_fb_ptr + (size_t)(height - 1 - y) * stride;
            const uint8_t *src = buf + (size_t)y * (size_t)width;
            for (int x = 0; x < width; x++) {
                dst[width - 1 - x] = (unsigned char)(255u - src[x]);
            }
        }
    }

    FBInkConfig rcfg;
    memset(&rcfg, 0, sizeof(rcfg));
    apply_refresh_mode(&rcfg, mode);

    int rc = fbink_refresh(g_fbfd, (uint32_t)phys_top_y, 0,
                           (uint32_t)width, (uint32_t)region_h, &rcfg);
    log_and_fence(mode, "region", phys_top_y, region_h, rc);
    if (rc < 0) {
        fprintf(stderr, "[easydu-fb] fbink_refresh(region) failed: %d\n", rc);
        return rc;
    }
    return 0;
}

int easydu_fb_draw_y8_region_mode(const uint8_t *buf, int width, int height,
                                  int top_y, int region_h, int mode) {
    return draw_y8_region_with_wfm(buf, width, height, top_y, region_h, mode);
}



void easydu_fb_close(void) {
    if (g_fbfd >= 0) {
        fbink_close(g_fbfd);
        g_fbfd = -1;
        g_fb_ptr = NULL;
        g_fb_size = 0;
        g_rotated_180 = 0;
    }
}
