//! Sealed publication of a reserved screened stream. Positive metadata is
//! returned only after both the file and final name are synced.

use std::ffi::OsString;
use std::io;
use std::sync::Arc;

use super::{OutputStream, ReservedCapture};
use crate::record::{CaptureState, CaptureStream, Effects, Layout, Op, Writer};

#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod types;
pub use types::{
    CapturePublicationFailure, CapturePublicationStage, PublishedCapture, PublishedInfo,
};

#[derive(Debug)]
struct Origin {
    epoch: Arc<()>,
    op: Op,
    stream: OutputStream,
}

impl PublishedCapture {
    pub(in crate::record::writer) fn belongs_to(
        &self,
        writer: &Writer,
        op: Op,
        stream: OutputStream,
    ) -> bool {
        self.origin.op == op
            && self.origin.stream == stream
            && Arc::ptr_eq(&self.origin.epoch, &writer.captures.epoch)
    }
}

impl OutputStream {
    /// The engine-generated suffix used by capture payload keys.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

impl ReservedCapture<'_> {
    /// Seals retained text before positive metadata can reference it. A typed
    /// stage failure yields failed/zero retention metadata and leaves the
    /// record writer usable; its inline sample remains available for the result.
    pub fn publish(self) -> PublishedCapture {
        let info = self.prepared.into_info();
        let failure = publish(
            self.writer.effects.as_ref(),
            &self.writer.layout,
            self.op,
            self.stream,
            info.retained.text.as_bytes(),
        )
        .err();
        let state = if info.failed || failure.is_some() {
            CaptureState::Failed
        } else if info.retained.omitted_bytes > 0 {
            CaptureState::Sampled
        } else {
            CaptureState::Complete
        };
        let bytes_retained = if failure.is_none() {
            info.retained.text.len() as u64
        } else {
            0
        };
        PublishedCapture {
            origin: Origin {
                epoch: Arc::clone(&self.writer.captures.epoch),
                op: self.op,
                stream: self.stream,
            },
            info: PublishedInfo {
                capture: CaptureStream {
                    state,
                    bytes_total: info.bytes_total,
                    bytes_retained,
                },
                replaced: info.replaced,
                withheld: info.inline.withheld || info.retained.withheld,
                inline: info.inline,
                failure,
            },
        }
    }
}

const fn failure(stage: CapturePublicationStage, source: io::Error) -> CapturePublicationFailure {
    CapturePublicationFailure { stage, source }
}

fn publish(
    effects: &dyn Effects,
    layout: &Layout,
    op: Op,
    stream: OutputStream,
    bytes: &[u8],
) -> Result<(), CapturePublicationFailure> {
    use CapturePublicationStage as Stage;

    let name = OsString::from(format!("{}-{}", op.0, stream.name()));
    let pending_name = OsString::from(format!("{}-{}.pending", op.0, stream.name()));
    let names = effects
        .list(&layout.payloads())
        .map_err(|error| failure(Stage::Inspect, error))?;
    if names
        .iter()
        .any(|existing| existing == &name || existing == &pending_name)
    {
        return Err(failure(
            Stage::Inspect,
            io::Error::new(io::ErrorKind::AlreadyExists, "capture name already exists"),
        ));
    }
    if bytes.is_empty() {
        return Ok(());
    }
    let pending = layout.payloads().join(pending_name);
    let final_path = layout.payloads().join(name);
    let mut file = effects
        .create(&pending)
        .map_err(|error| failure(Stage::Create, error))?;
    file.write_all(bytes)
        .map_err(|error| failure(Stage::Write, error))?;
    let size = file.size().map_err(|error| failure(Stage::Length, error))?;
    if size != bytes.len() as u64 {
        return Err(failure(
            Stage::Length,
            io::Error::new(
                io::ErrorKind::WriteZero,
                format!("wrote {size} of {} bytes", bytes.len()),
            ),
        ));
    }
    file.sync_data()
        .map_err(|error| failure(Stage::FileSync, error))?;
    effects
        .rename(&pending, &final_path)
        .map_err(|error| failure(Stage::Rename, error))?;
    effects
        .sync_dir(&layout.payloads())
        .map_err(|error| failure(Stage::DirectorySync, error))
}
