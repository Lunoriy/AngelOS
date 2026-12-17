//! Internal padded picture state used by the slice decoder.

use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone)]
pub struct Picture {
    pub mbw: usize,
    pub mbh: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub qp: Vec<i32>,
    /// Per-MB luma nnz, indexed by block raster y*4+x.
    pub nnz_luma: Vec<[u8; 16]>,
    /// Per-MB chroma nnz: [plane 0=Cb,1=Cr][TL,TR,BL,BR raster].
    pub nnz_chroma: Vec<[[u8; 4]; 2]>,
    pub mb_intra: Vec<bool>,
    pub mb_i4x4: Vec<bool>,
    pub mb_decoded: Vec<bool>,
    pub mb_slice_id: Vec<u32>,
    /// Per-MB intra4x4 modes, indexed by block raster y*4+x.
    pub intra_modes: Vec<[u8; 16]>,
    /// Per-MB list0 motion vectors, indexed by block raster y*4+x.
    pub mv: Vec<[[i16; 2]; 16]>,
    /// Per-MB list0 reference index, indexed by block raster y*4+x; -1 = none.
    pub ref_idx: Vec<[i8; 16]>,
}

impl Picture {
    pub fn new(mbw: usize, mbh: usize) -> Self {
        let mb_num = mbw * mbh;
        let cw = mbw * 8;
        let ch = mbh * 8;
        Self {
            mbw,
            mbh,
            y: vec![0u8; mbw * 16 * mbh * 16],
            u: vec![128u8; cw * ch],
            v: vec![128u8; cw * ch],
            qp: vec![0i32; mb_num],
            nnz_luma: vec![[0u8; 16]; mb_num],
            nnz_chroma: vec![[[0u8; 4]; 2]; mb_num],
            mb_intra: vec![false; mb_num],
            mb_i4x4: vec![false; mb_num],
            mb_decoded: vec![false; mb_num],
            mb_slice_id: vec![u32::MAX; mb_num],
            intra_modes: vec![[2u8; 16]; mb_num],
            mv: vec![[[0i16; 2]; 16]; mb_num],
            ref_idx: vec![[-1i8; 16]; mb_num],
        }
    }

    pub fn width(&self) -> usize {
        self.mbw * 16
    }

    pub fn height(&self) -> usize {
        self.mbh * 16
    }

    pub fn cw(&self) -> usize {
        self.mbw * 8
    }

    pub fn ch(&self) -> usize {
        self.mbh * 8
    }

    pub fn mb_idx(&self, mbx: usize, mby: usize) -> usize {
        mby * self.mbw + mbx
    }
}
