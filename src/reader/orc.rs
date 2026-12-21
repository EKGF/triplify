//! Apache ORC: one view per file, captured through Arrow (see
//! [`super::arrow`]). Columns are the root struct's fields; values keep the
//! datatypes ORC's types define, and an ORC null is a `raw:NullValue`.
//! `timestamp` is a zone-less wall-clock value and `timestamp with local
//! time zone` a UTC instant.
//!
//! ORC locates stripes from its footer, so an S3 object is read with ranged
//! GETs (see [`super::ranged`]).

use {
    super::arrow::{BATCH_ROWS, RecordBatches},
    crate::emit::SourceEmitter,
    arrow_array::{
        RecordBatchReader,
        ffi_stream::{FFI_ArrowArrayStream, RecordBatchStreamReader},
    },
    async_fs_io::{BlockingFs, with_blocking_fs},
    orc_rust::{ArrowReaderBuilder, reader::ChunkReader},
};

/// Read the file `open` gives, on a thread of its own.
pub async fn read<T: ChunkReader + Send + 'static>(
    open: impl FnOnce(&BlockingFs) -> anyhow::Result<T> + Send + 'static,
    emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    with_blocking_fs(move |fs| {
        let reader = ArrowReaderBuilder::try_new(open(fs)?)?
            .with_batch_size(BATCH_ROWS)
            .build();
        let reader = bridge(reader)?;
        let schema = reader.schema();
        RecordBatches::new(schema, reader.map(|b| Ok(b?))).emit_into(emitter)
    })
    .await
}

/// orc-rust decodes into its own Arrow major version; its batches cross
/// into ours, without copying, through the Arrow C stream interface.
fn bridge<R>(reader: R) -> anyhow::Result<RecordBatchStreamReader>
where R: orc_arrow::record_batch::RecordBatchReader + Send + 'static {
    let mut theirs =
        orc_arrow::ffi_stream::FFI_ArrowArrayStream::new(Box::new(reader));
    let ours = std::ptr::from_mut(&mut theirs).cast::<FFI_ArrowArrayStream>();
    // SAFETY: both types are the `#[repr(C)]` `ArrowArrayStream` of the Arrow
    // C stream interface. `from_raw` moves the stream out and leaves an empty
    // (released) one behind, whose drop is a no-op.
    Ok(unsafe { RecordBatchStreamReader::from_raw(ours) }?)
}
