#include "../user/video_codec.h"

static int checks;
static int failures;

static void check(int condition) {
    checks++;
    if (!condition) failures++;
}

int main(void) {
    const unsigned char good[] = {'A','W','V','1', 2,0, 1,0, 30,1, 2,0, 2,88};
    unsigned char bad[sizeof good];
    struct video_clip info = {0,0,0,0};
    u32 pixels[2] = {0,0};
    check(video_probe(good, sizeof good, &info) == VIDEO_OK);
    check(info.width == 2 && info.height == 1 && info.fps == 30 && info.frames == 1);
    check(video_frame(good, sizeof good, 0, pixels, 2) == VIDEO_OK);
    check(pixels[0] == 0xFF585858U && pixels[1] == pixels[0]);
    check(video_frame(good, sizeof good, 0, pixels, 1) == VIDEO_BUFFER);
    check(video_frame(good, sizeof good, 1, pixels, 2) == VIDEO_MALFORMED);
    memcpy(bad, good, sizeof good);
    bad[0] = 'X';
    check(video_probe(bad, sizeof bad, &info) == VIDEO_UNKNOWN_CODEC);
    memcpy(bad, good, sizeof good);
    bad[12] = 3;
    check(video_probe(bad, sizeof bad, &info) == VIDEO_MALFORMED);
    memcpy(bad, good, sizeof good);
    bad[8] = 31;
    check(video_probe(bad, sizeof bad, &info) == VIDEO_LIMIT);
    check(video_probe(good, sizeof good - 1, &info) == VIDEO_MALFORMED);
    return failures ? 1 : 0;
}
