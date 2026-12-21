//! Apache Parquet: one view per file or partitioned dataset, captured
//! through Arrow (see [`super::arrow`]). Values keep the datatypes
//! Parquet's physical and logical types define. The parts of a partitioned
//! dataset are read in order into the same view and must share the first
//! part's field names and types. Local files and S3 objects (ranged GETs,
//! see [`super::ranged`]) are both read through `ChunkReader`.

use {
    super::{
        PartInput,
        arrow::{BATCH_ROWS, Batches, PartBatches, emit_parts},
        native::FileRanges,
        ranged::S3Ranges,
    },
    crate::{emit::SourceEmitter, s3::S3Store, source::Origin},
    anyhow::Context,
    async_fs_io::{BlockingFs, with_blocking_fs},
    parquet::{
        arrow::arrow_reader::ParquetRecordBatchReaderBuilder,
        file::reader::ChunkReader,
    },
    std::sync::Arc,
};

/// Read Parquet parts, in order, into one view. A single file is one part.
pub async fn read(
    parts: Vec<PartInput>,
    store: Arc<S3Store>,
    emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    with_blocking_fs(move |fs| {
        let batches = parts.iter().map(|part| open(fs, part, &store));
        emit_parts(batches, emitter)
    })
    .await
}

/// One part's schema and record batches.
fn open(
    fs: &BlockingFs,
    part: &PartInput,
    store: &Arc<S3Store>,
) -> anyhow::Result<PartBatches> {
    match part.source().origin() {
        Origin::Local { path, .. } | Origin::Member { path, .. } => {
            let file = FileRanges::open(fs, path)
                .with_context(|| format!("cannot open {}", path.display()))?;
            batches(file, part)
        },
        Origin::S3 { url, meta } => {
            let ranges =
                S3Ranges::new(Arc::clone(store), url.clone(), (**meta).clone());
            batches(ranges, part)
        },
    }
}

fn batches<T: ChunkReader + 'static>(
    input: T,
    part: &PartInput,
) -> anyhow::Result<PartBatches> {
    let reader = ParquetRecordBatchReaderBuilder::try_new(input)
        .with_context(|| part.label())?
        .with_batch_size(BATCH_ROWS)
        .build()?;
    let schema = arrow_array::RecordBatchReader::schema(&reader);
    Ok(PartBatches {
        node: part.node(),
        label: part.label(),
        schema,
        batches: Box::new(reader.map(|b| Ok(b?))) as Batches,
    })
}
