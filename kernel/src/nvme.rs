//! NVMe entry point. The driver lives in `kernel/src/storage/nvme/`; this
//! shim keeps `crate::nvme` working without changing the module list in main.

#[path = "storage/mod.rs"]
mod storage;

pub use storage::nvme::*;
