#include "video_codec.h"

/* This small intra-frame format exercises the ring-3 transport. It is not
 * H.264 or MP4 support. The parser stays in the unprivileged ELF image. */
#define MAX_FILE (50UL * 1024UL * 1024UL)
#define MAX_FRAMES 4096U

static u32 field16(const unsigned char *data) {
    return (u32)data[0] | ((u32)data[1] << 8);
}

int video_probe(const unsigned char *data, u64 size, struct video_clip *clip) {
    if (!data || !clip || size < 10) return VIDEO_MALFORMED;
    if (data[0] != 'A' || data[1] != 'W' || data[2] != 'V' || data[3] != '1')
        return VIDEO_UNKNOWN_CODEC;
    if (size > MAX_FILE) return VIDEO_LIMIT;
    u32 width = field16(data + 4);
    u32 height = field16(data + 6);
    u32 fps = data[8];
    u32 frames = data[9];
    if (!width || !height || width > 1280 || height > 800 || !fps || fps > 30 ||
        !frames || frames > MAX_FRAMES) return VIDEO_LIMIT;
    u64 offset = 10;
    u64 count = (u64)width * height;
    for (u32 frame = 0; frame < frames; frame++) {
        if (size - offset < 2) return VIDEO_MALFORMED;
        u32 length = field16(data + offset);
        offset += 2;
        if (length == 0 || (length & 1) || length > size - offset)
            return VIDEO_MALFORMED;
        u64 decoded = 0;
        for (u32 at = 0; at < length; at += 2) {
            u32 run = data[offset + at];
            if (run == 0 || decoded + run > count) return VIDEO_MALFORMED;
            decoded += run;
        }
        if (decoded != count) return VIDEO_MALFORMED;
        offset += length;
    }
    if (offset != size) return VIDEO_MALFORMED;
    clip->width = width;
    clip->height = height;
    clip->fps = fps;
    clip->frames = frames;
    return VIDEO_OK;
}

int video_frame(const unsigned char *data, u64 size, u32 index,
                u32 *pixels, u64 capacity_pixels) {
    struct video_clip clip;
    int result = video_probe(data, size, &clip);
    if (result != VIDEO_OK) return result;
    if (!pixels || index >= clip.frames) return VIDEO_MALFORMED;
    u64 count = (u64)clip.width * clip.height;
    if (capacity_pixels < count) return VIDEO_BUFFER;
    u64 offset = 10;
    for (u32 frame = 0; frame < index; frame++) {
        u32 length = field16(data + offset);
        offset += 2 + length;
    }
    u32 length = field16(data + offset);
    offset += 2;
    u64 at = 0;
    for (u32 pair = 0; pair < length; pair += 2) {
        u32 run = data[offset + pair];
        u32 gray = data[offset + pair + 1];
        u32 color = 0xFF000000U | (gray << 16) | (gray << 8) | gray;
        for (u32 pixel = 0; pixel < run; pixel++) pixels[at++] = color;
    }
    return VIDEO_OK;
}
