#ifndef ANGEL_VIDEO_CODEC_H
#define ANGEL_VIDEO_CODEC_H

#include "runtime.h"

struct video_clip {
    u32 width;
    u32 height;
    u32 fps;
    u32 frames;
};

enum video_decode_error {
    VIDEO_OK = 0,
    VIDEO_UNKNOWN_CODEC = -1,
    VIDEO_MALFORMED = -2,
    VIDEO_LIMIT = -3,
    VIDEO_BUFFER = -4,
};

int video_probe(const unsigned char *data, u64 size, struct video_clip *clip);
int video_frame(const unsigned char *data, u64 size, u32 index,
                u32 *pixels, u64 capacity_pixels);

#endif
