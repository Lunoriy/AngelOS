#include "runtime.h"

int main(void) {
    static const u32 pixel = 0xFFFFFFFFU;
    if (user_video_frame(&pixel, 1, 1, 0) == -1) {
        puts("[video-attacker] sandbox rejected frame\n");
        return 0;
    }
    puts("[video-attacker] ERROR unauthorized frame accepted\n");
    return 1;
}
