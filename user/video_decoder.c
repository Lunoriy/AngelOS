#include "video_codec.h"

/* 64x40, 30 fps, three complete RLE frames. This is a local transport
 * fixture, selected explicitly by the shell's `video demo` command. */
#define RUN(g) 255, g, 255, g, 255, g, 255, g, 255, g, \
               255, g, 255, g, 255, g, 255, g, 255, g, 10, g
static const unsigned char clip[] = {
    'A','W','V','1', 64,0, 40,0, 30,3,
    22,0, RUN(88),
    22,0, RUN(152),
    22,0, RUN(208),
};
static u32 pixels[64 * 40];

static int same(const char *a, const char *b) {
    while (*a && *a == *b) { a++; b++; }
    return *a == *b;
}

int main(int argc, char **argv, char **envp) {
    (void)envp;
    const char *mode = argc > 0 ? argv[0] : "good";
    user_sleep(100); /* allow the display owner to register this process */
    struct video_clip info;
    unsigned char bad[sizeof clip];
    const unsigned char *media = clip;
    if (same(mode, "bad")) {
        memcpy(bad, clip, sizeof clip);
        bad[0] = 'X';
        media = bad;
    } else if (same(mode, "malformed")) {
        memcpy(bad, clip, sizeof clip);
        bad[12] = 0;
        media = bad;
    }
    int result = video_probe(media, sizeof clip, &info);
    if (result != VIDEO_OK) {
        puts("[video-decoder] unsupported codec or malformed file\n");
        user_video_fail(result == VIDEO_UNKNOWN_CODEC ? 1 : 2);
        return 1;
    }
    for (u32 frame = 0; frame < info.frames; frame++) {
        result = video_frame(media, sizeof clip, frame, pixels, 64 * 40);
        if (result != VIDEO_OK) {
            puts("[video-decoder] malformed frame\n");
            user_video_fail(2);
            return 2;
        }
        if (user_video_frame(pixels, info.width, info.height,
                             (u64)frame * 1000 / info.fps) != 0) {
            puts("[video-decoder] frame refused (budget or sandbox)\n");
            user_video_fail(same(mode, "lowmem") ? 3 : 2);
            return 3;
        }
        if (same(mode, "crash")) __asm__ volatile("ud2");
        if (!same(mode, "drop")) user_sleep(34);
    }
    puts("[video-decoder] frames submitted\n");
    return 0;
}
