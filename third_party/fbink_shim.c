#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdio.h>
#include "fbink/fbink.h"

static int g_fbfd = -1;
static unsigned char *g_fb_ptr = NULL;
static size_t g_fb_size = 0;
static FBInkState g_state;

int easydu_fb_open(int *width, int *height) {
    if (!width || !height) {
        return -1;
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

int easydu_fb_draw_y8(const uint8_t *buf, int width, int height, int flashing) {
    if (g_fbfd < 0 || !g_fb_ptr || !buf || width <= 0 || height <= 0) {
        return -1;
    }

    uint32_t stride = g_state.scanline_stride;
    if ((uint32_t)width > stride) {
        return -2;
    }
    if ((size_t)height * (size_t)stride > g_fb_size) {
        return -3;
    }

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

    FBInkConfig rcfg;
    memset(&rcfg, 0, sizeof(rcfg));
    rcfg.is_quiet = true;
    rcfg.is_flashing = (flashing != 0);
    rcfg.wfm_mode = (flashing != 0) ? WFM_GC16 : WFM_AUTO;

    int rc = fbink_refresh(g_fbfd, 0, 0, (uint32_t)width, (uint32_t)height, &rcfg);
    if (rc < 0) {
        fprintf(stderr, "[easydu-fb] fbink_refresh failed: %d\n", rc);
        return rc;
    }
    return 0;
}

static int draw_y8_region_with_wfm(const uint8_t *buf, int width, int height,
                                   int top_y, int region_h, int flashing,
                                   WFM_MODE_INDEX_T wfm_mode) {
    if (g_fbfd < 0 || !g_fb_ptr || !buf || width <= 0 || height <= 0) {
        return -1;
    }
    uint32_t stride = g_state.scanline_stride;
    if ((uint32_t)width > stride || (size_t)height * (size_t)stride > g_fb_size) {
        return -2;
    }

    if (top_y < 0) {
        region_h += top_y;
        top_y = 0;
    }
    if (top_y >= height || region_h <= 0) {
        return 0;
    }
    if (top_y + region_h > height) {
        region_h = height - top_y;
    }

    int end_y = top_y + region_h;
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

    FBInkConfig rcfg;
    memset(&rcfg, 0, sizeof(rcfg));
    rcfg.is_quiet = true;
    rcfg.is_flashing = (flashing != 0);
    rcfg.wfm_mode = wfm_mode;

    int rc = fbink_refresh(g_fbfd, (uint32_t)top_y, 0,
                           (uint32_t)width, (uint32_t)region_h, &rcfg);
    if (rc < 0) {
        fprintf(stderr, "[easydu-fb] fbink_refresh(region) failed: %d\n", rc);
        return rc;
    }
    return 0;
}

int easydu_fb_draw_y8_region(const uint8_t *buf, int width, int height,
                             int top_y, int region_h, int flashing) {
    return draw_y8_region_with_wfm(
        buf, width, height, top_y, region_h, flashing,
        (flashing != 0) ? WFM_GC16 : WFM_AUTO);
}

int easydu_fb_draw_y8_region_fast(const uint8_t *buf, int width, int height,
                                  int top_y, int region_h) {
    return draw_y8_region_with_wfm(buf, width, height, top_y, region_h, 0, WFM_AUTO);
}

void easydu_fb_close(void) {
    if (g_fbfd >= 0) {
        fbink_close(g_fbfd);
        g_fbfd = -1;
        g_fb_ptr = NULL;
        g_fb_size = 0;
    }
}
