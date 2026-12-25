//! VibeTree core: scanners, the file-tree model, analysis and layout.

pub mod analyze;
pub mod apps;
pub mod cleanup;
pub mod dupes;
pub mod mft;
pub mod model;
pub mod perf;
pub mod plan;
pub mod protect;
pub mod regcheck;
pub mod findings;
pub mod history;
pub mod leftovers;
pub mod snapshot;
pub mod treemap;
pub mod vdisk;
pub mod walk;
pub mod win;

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Mutex;

pub use model::{ScanMeta, Tree};

/// Live counters a scan updates while it runs. Cheap to read from another thread.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    /// Allocated bytes counted so far.
    pub bytes: AtomicU64,
    pub denied: AtomicU64,
    /// For the fast scan: file-table records read and the total to read.
    pub records: AtomicU64,
    pub records_total: AtomicU64,
    pub cancel: AtomicBool,
    pub current: Mutex<String>,
}
