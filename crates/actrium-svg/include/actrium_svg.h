#pragma once
#include <stddef.h>
#include <stdbool.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* An accepted request receives exactly one worker-thread callback. The borrowed
 * premultiplied RGBA8 pixels are valid only inside the callback. NULL means
 * failure or cancellation. A zero ticket means rejected, with no callback. */
typedef void (*ActriumSvgCallback)(void *context, const uint8_t *pixels, size_t length);
/* align: 0 = left, 1 = center, 2 = right. The content is aspect-fitted. */
uint64_t actrium_svg_submit(const uint8_t *xml, size_t length, uint32_t width,
    uint32_t height, uint8_t align, void *context, ActriumSvgCallback completion);
/* In-flight work may still complete. Clients must verify the current request. */
void actrium_svg_cancel(uint64_t ticket);
#ifdef __APPLE__
void actrium_svg_apple_fonts(const char *paths);
void actrium_svg_text_callback(size_t (*callback)(const uint8_t *, size_t, double, double, double, double, bool, uint8_t *, size_t));
#endif
#ifdef __cplusplus
}
#endif
