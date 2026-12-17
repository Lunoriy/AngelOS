//! From-scratch H.264 baseline (AVC) decoder and ISO BMFF MP4 reader.
//!
//! Supports 8-bit 4:2:0 CAVLC streams with I and P slices (no B-frames,
//! interlacing, CABAC, weighted prediction or 8x8 transforms).

pub mod bitreader;
pub mod cavlc;
pub mod deblock;
pub mod decoder;
pub mod intra;
pub mod motion;
pub mod mp4;
pub mod picture;
pub mod sps;
pub mod tables;
pub mod yuv;

pub type Result<T> = core::result::Result<T, &'static str>;

pub use decoder::Decoder;
pub use yuv::YuvFrame;
