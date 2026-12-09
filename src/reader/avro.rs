//! Apache Avro object container files: one view per file, captured through
//! Arrow (see [`super::arrow`]). Columns are the writer schema's top-level
//! record fields; values keep the datatypes Avro's primitive and logical
//! types define, and the null branch of a union is a `raw:NullValue`.
//!
//! A container file is a header followed by blocks, read front to back, so
//! an S3 object streams through a single GET.

use {
    super::arrow::{BATCH_ROWS, RecordBatches},
    crate::emit::SourceEmitter,
    std::io::BufRead,
};

pub async fn read<R: BufRead + Send + 'static>(
    input: R,
    emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    tokio::task::spawn_blocking(move || {
        let reader = arrow_avro::reader::ReaderBuilder::new()
            .with_batch_size(BATCH_ROWS)
            .build(input)?;
        let schema = reader.schema();
        RecordBatches::new(schema, reader.map(|b| Ok(b?))).emit_into(emitter)
    })
    .await?
}
