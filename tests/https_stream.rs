//! Host tests for the streamed HTTPS response decoder in
//! `kernel/src/https_stream.rs`: small and large (>256 KiB) bodies, chunked
//! framing split across feeds, sink aborts and truncated connections.

extern crate alloc;

#[path = "../kernel/src/browser/http.rs"]
pub mod http;

mod browser {
    pub use super::http;
}

#[path = "../kernel/src/https_stream.rs"]
mod https_stream;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use https_stream::{Flow, ResponseStream};

fn head(status: &str, extra: &str) -> Vec<u8> {
    format!("HTTP/1.1 {}\r\n{}\r\n\r\n", status, extra).into_bytes()
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

fn feed_in_pieces(
    stream: &mut ResponseStream,
    bytes: &[u8],
    piece: usize,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), &'static str>,
) -> (bool, Option<String>) {
    for chunk in bytes.chunks(piece) {
        match stream.feed(chunk, sink) {
            Ok(Flow::Complete) => return (true, None),
            Ok(Flow::NeedMore) => {}
            Ok(Flow::Aborted(message)) => return (false, Some(String::from(message))),
            Err(error) => return (false, Some(error)),
        }
    }
    (stream.is_complete(), None)
}

#[test]
fn small_content_length_response_is_delivered_exactly() {
    let body = pattern(577);
    let mut response = head("200 OK", "Content-Length: 577\r\nContent-Type: text/html");
    response.extend_from_slice(&body);
    let mut stream = ResponseStream::new();
    let mut out = Vec::new();
    let (complete, error) = feed_in_pieces(&mut stream, &response, 7, &mut |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    });
    assert!(error.is_none(), "{error:?}");
    assert!(complete);
    assert_eq!(out, body);
    assert_eq!(stream.emitted(), 577);
    assert_eq!(stream.head().unwrap().status, 200);
    assert_eq!(stream.content_length(), Some(577));
}

#[test]
fn large_content_length_response_streams_past_256_kib_without_buffering() {
    let size = 600_000usize;
    let body = pattern(size);
    let mut response = head("200 OK", &format!("Content-Length: {size}"));
    response.extend_from_slice(&body);
    let mut stream = ResponseStream::new();
    let mut delimiter = u64::MAX;
    let mut max_chunk = 0usize;
    let mut received: u64 = 0;
    let mut out_hash: u64 = 0;
    let (complete, error) = feed_in_pieces(&mut stream, &response, 16 * 1024, &mut |chunk| {
        // The body is split into 16 KiB TLS-sized slices, never into one
        // 600,000-byte buffer.
        delimiter = delimiter.min(chunk.len() as u64);
        max_chunk = max_chunk.max(chunk.len());
        received += chunk.len() as u64;
        for byte in chunk {
            out_hash = out_hash.wrapping_mul(131).wrapping_add(*byte as u64);
        }
        Ok(())
    });
    assert!(error.is_none(), "{error:?}");
    assert!(complete);
    assert!(received > 256 * 1024, "body streamed in full: {received}");
    assert_eq!(received, size as u64);
    assert!(max_chunk <= 16 * 1024, "sink got a bounded slice: {max_chunk}");
    assert!(delimiter > 0);
    let mut expected_hash: u64 = 0;
    for byte in &body {
        expected_hash = expected_hash.wrapping_mul(131).wrapping_add(*byte as u64);
    }
    assert_eq!(out_hash, expected_hash, "streamed bytes keep order and content");
    assert_eq!(stream.emitted(), size as u64);
}

#[test]
fn chunked_response_handles_split_sizes_data_and_trailers() {
    let first = pattern(1000);
    let second = pattern(300);
    let mut response = head(
        "200 OK",
        "Transfer-Encoding: chunked\r\nContent-Type: text/plain",
    );
    response.extend_from_slice(b"3e8;ext=1\r\n");
    response.extend_from_slice(&first);
    response.extend_from_slice(b"\r\n12c\r\n");
    response.extend_from_slice(&second);
    response.extend_from_slice(b"\r\n0\r\nX-Trailer: yes\r\n\r\n");
    let mut stream = ResponseStream::new();
    let mut out = Vec::new();
    // Three-byte feeds split chunk sizes, CRLF pairs and the trailer.
    let (complete, error) = feed_in_pieces(&mut stream, &response, 3, &mut |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    });
    assert!(error.is_none(), "{error:?}");
    assert!(complete);
    let mut expected = first.clone();
    expected.extend_from_slice(&second);
    assert_eq!(out, expected);
    assert_eq!(stream.emitted(), 1300);
    assert!(stream.head().unwrap().chunked);
}

#[test]
fn sink_abort_stops_the_stream_and_reports_delivered_bytes() {
    let body = pattern(300_000);
    let mut response = head("200 OK", "Content-Length: 300000");
    response.extend_from_slice(&body);
    let mut stream = ResponseStream::new();
    let mut delivered = 0u64;
    let result = stream.feed(&response, &mut |chunk| {
        if delivered + chunk.len() as u64 > 100 {
            return Err("disk full");
        }
        delivered += chunk.len() as u64;
        Ok(())
    });
    match result {
        Ok(Flow::Aborted("disk full")) => {}
        other => panic!("unexpected result: {:?}", other),
    }
    assert_eq!(stream.emitted(), 0, "a refused slice is not counted");
    assert_eq!(delivered, 0);
    // With smaller feeds some slices are accepted before the abort.
    let mut stream = ResponseStream::new();
    let mut response = head("200 OK", "Content-Length: 300000");
    response.extend_from_slice(&body);
    let mut accepted = 0u64;
    let mut aborted = None;
    for piece in response.chunks(4096) {
        match stream.feed(piece, &mut |chunk| {
            if accepted + chunk.len() as u64 > 100_000 {
                return Err("disk full");
            }
            accepted += chunk.len() as u64;
            Ok(())
        }) {
            Ok(Flow::Aborted(message)) => {
                aborted = Some(message);
                break;
            }
            Ok(Flow::NeedMore) => {}
            other => panic!("unexpected result: {:?}", other),
        }
    }
    assert_eq!(aborted, Some("disk full"));
    assert!(accepted > 80 * 1024 && accepted <= 100_000, "accepted {accepted}");
    assert_eq!(stream.emitted(), accepted);
    assert!(!stream.is_complete());
}

#[test]
fn truncated_content_length_never_reports_complete() {
    let body = pattern(5000);
    let mut response = head("200 OK", "Content-Length: 5000");
    response.extend_from_slice(&body[..4000]);
    let mut stream = ResponseStream::new();
    let mut out = 0u64;
    let (complete, error) = feed_in_pieces(&mut stream, &response, 1000, &mut |chunk| {
        out += chunk.len() as u64;
        Ok(())
    });
    assert!(error.is_none());
    assert!(!complete);
    assert!(!stream.is_complete());
    assert_eq!(out, 4000);
    assert_eq!(stream.emitted(), 4000);
}

#[test]
fn truncated_chunked_and_bad_chunks_are_reported() {
    let mut response = head("200 OK", "Transfer-Encoding: chunked");
    response.extend_from_slice(b"a\r\n0123456789\r\n5\r\nabc");
    let mut stream = ResponseStream::new();
    let mut out = Vec::new();
    let (complete, error) = feed_in_pieces(&mut stream, &response, 2, &mut |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    });
    assert!(error.is_none());
    assert!(!complete);
    assert_eq!(out, b"0123456789abc");

    let mut stream = ResponseStream::new();
    let mut bad = head("200 OK", "Transfer-Encoding: chunked");
    bad.extend_from_slice(b"zz\r\n");
    assert!(stream.feed(&bad, &mut |_| Ok(())).is_err());
}

#[test]
fn missing_framing_is_rejected_after_the_head() {
    let mut stream = ResponseStream::new();
    let response = head("200 OK", "Content-Type: text/plain");
    let error = stream.feed(&response, &mut |_| Ok(())).unwrap_err();
    assert!(error.contains("no length or chunked framing"), "{error}");
}

#[test]
fn oversized_head_is_rejected_before_parsing() {
    let mut stream = ResponseStream::new();
    let mut response = b"HTTP/1.1 200 OK\r\n".to_vec();
    response.extend_from_slice(&vec![b'x'; 40 * 1024]);
    let error = stream.feed(&response, &mut |_| Ok(())).unwrap_err();
    assert!(error.contains("headers exceed limit"), "{error}");
}
