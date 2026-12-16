extern crate alloc;

#[path = "../kernel/src/wallpaper/video.rs"]
mod video;

use video::{validate_stream, VideoError, VideoQueue};

#[test]
fn stream_limits_and_codec_errors() {
    assert_eq!(validate_stream(b"avc1", 66, 1280, 800, 30, 50 * 1024 * 1024), Ok(()));
    assert_eq!(validate_stream(b"hev1", 66, 640, 480, 30, 100), Err(VideoError::UnsupportedCodec));
    assert_eq!(validate_stream(b"avc1", 100, 640, 480, 30, 100), Err(VideoError::UnsupportedCodec));
    assert_eq!(validate_stream(b"avc1", 66, 1281, 800, 30, 100), Err(VideoError::TooLarge));
    assert_eq!(validate_stream(b"avc1", 66, 640, 480, 31, 100), Err(VideoError::TooLarge));
}

#[test]
fn malformed_frames_do_not_change_queue() {
    let mut queue = VideoQueue::new(1024);
    assert_eq!(queue.submit(2, 2, 0, &[0; 3]), Err(VideoError::MalformedFrame));
    assert_eq!(queue.submit(0, 2, 0, &[]), Err(VideoError::MalformedFrame));
    assert_eq!(queue.stats().buffered_bytes, 0);
    assert_eq!(queue.stats().rejected, 2);
}

#[test]
fn newest_due_frame_wins_and_drop_is_counted() {
    let mut queue = VideoQueue::new(1024);
    queue.submit(1, 1, 0, &[0xFFFF_0000]).unwrap();
    queue.submit(1, 1, 33, &[0xFF00_FF00]).unwrap();
    let (_, _, pixels) = queue.take_due(70).unwrap();
    assert_eq!(pixels, vec![0xFFB6_B6B6]);
    assert_eq!(queue.stats().dropped, 1);
    assert_eq!(queue.stats().presented, 1);
    assert_eq!(queue.stats().buffered_bytes, 0);
}

#[test]
fn queue_pressure_discards_oldest_without_blocking() {
    let mut queue = VideoQueue::new(8);
    for index in 0..5 {
        queue.submit(1, 1, index * 33, &[0xFF00_0000]).unwrap();
    }
    assert_eq!(queue.stats().dropped, 3);
    assert_eq!(queue.stats().buffered_bytes, 8);
    assert_eq!(queue.take_due(200).is_some(), true);
    assert_eq!(queue.stats().dropped, 4);
}

#[test]
fn low_memory_preserves_existing_frame() {
    let mut queue = VideoQueue::new(4);
    queue.submit(1, 1, 0, &[0xFF00_0000]).unwrap();
    assert_eq!(queue.submit(2, 1, 33, &[0; 2]), Err(VideoError::LowMemory));
    assert_eq!(queue.take_due(0).unwrap().2, vec![0xFF00_0000]);
}

#[test]
fn pause_and_resume_keep_media_time_stable() {
    let mut queue = VideoQueue::new(1024);
    queue.submit(1, 1, 150, &[0]).unwrap();
    queue.pause(100);
    assert_eq!(queue.media_time(1_000), 100);
    assert!(queue.take_due(1_000).is_none());
    queue.resume(1_000);
    assert_eq!(queue.media_time(1_000), 100);
    assert!(queue.take_due(1_049).is_none());
    assert!(queue.take_due(1_050).is_some());
}

#[test]
fn repeated_or_out_of_order_timestamp_is_rejected() {
    let mut queue = VideoQueue::new(1024);
    queue.submit(1, 1, 33, &[0]).unwrap();
    assert_eq!(queue.submit(1, 1, 33, &[0]), Err(VideoError::TimestampOrder));
    assert_eq!(queue.submit(1, 1, 32, &[0]), Err(VideoError::TimestampOrder));
}
