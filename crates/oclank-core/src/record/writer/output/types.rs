//! Immutable source facts and current-view limits.

use crate::capture::RangeInfo;
use crate::record::{CaptureStream, Op, OutputStream};

/// Historical source facts plus limits of the current screened excerpt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub op: Op,
    pub stream: OutputStream,
    pub capture: CaptureStream,
    pub view: RangeInfo,
}
