//! Apache Parquet: one view per file, captured through Arrow (see
//! [`super::arrow`]). Values keep the datatypes Parquet's physical and
//! logical types define. Local files and S3 objects (ranged GETs, see
//! [`super::ranged`]) are both read through `ChunkReader`.

use {
    super::arrow::{BATCH_ROWS, RecordBatches},
    crate::emit::SourceEmitter,
    parquet::{
        arrow::arrow_reader::ParquetRecordBatchReaderBuilder,
        file::reader::ChunkReader,
    },
};

pub async fn read<T: ChunkReader + 'static>(
    input: T,
    emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    tokio::task::spawn_blocking(move || {
        let reader = ParquetRecordBatchReaderBuilder::try_new(input)?
            .with_batch_size(BATCH_ROWS)
            .build()?;
        let schema = arrow_array::RecordBatchReader::schema(&reader);
        RecordBatches::new(schema, reader.map(|b| Ok(b?))).emit_into(emitter)
    })
    .await?
}
