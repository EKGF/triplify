//! An S3 object read with ranged GETs from a blocking thread, for formats
//! that locate their data from a footer (Parquet, ORC): the footer first,
//! then only the byte ranges it points at.

use {
    crate::s3::{S3ObjectMeta, S3Store, S3Url},
    bytes::{Buf, Bytes},
    std::sync::Arc,
};

pub struct S3Ranges {
    store:  Arc<S3Store>,
    url:    S3Url,
    meta:   S3ObjectMeta,
    handle: tokio::runtime::Handle,
}

impl S3Ranges {
    /// Must be called on the runtime; the reads block on it later.
    pub fn new(store: Arc<S3Store>, url: S3Url, meta: S3ObjectMeta) -> Self {
        Self {
            store,
            url,
            meta,
            handle: tokio::runtime::Handle::current(),
        }
    }

    /// `length` bytes from `start`. Blocks: call from a blocking thread.
    pub fn fetch(&self, start: u64, length: u64) -> anyhow::Result<Bytes> {
        if length == 0 {
            return Ok(Bytes::new());
        }
        let end = start
            .checked_add(length)
            .filter(|end| *end <= self.meta.size)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{}: range {start}+{length} is beyond its {} bytes",
                    self.url,
                    self.meta.size
                )
            })?;
        self.handle.block_on(async {
            let body = self
                .store
                .get(&self.url, &self.meta, Some((start, end)))
                .await?;
            anyhow::Ok(body.collect().await?.into_bytes())
        })
    }

    /// Everything from `start` to the end of the object.
    pub fn fetch_from(&self, start: u64) -> anyhow::Result<Bytes> {
        self.fetch(start, self.meta.size.saturating_sub(start))
    }
}

impl parquet::file::reader::Length for S3Ranges {
    fn len(&self) -> u64 { self.meta.size }
}

impl parquet::file::reader::ChunkReader for S3Ranges {
    type T = bytes::buf::Reader<Bytes>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        Ok(self.fetch_from(start).map_err(parquet_error)?.reader())
    }

    fn get_bytes(
        &self,
        start: u64,
        length: usize,
    ) -> parquet::errors::Result<Bytes> {
        self.fetch(start, length as u64).map_err(parquet_error)
    }
}

fn parquet_error(e: anyhow::Error) -> parquet::errors::ParquetError {
    parquet::errors::ParquetError::External(e.into())
}

impl orc_rust::reader::ChunkReader for S3Ranges {
    type T = bytes::buf::Reader<Bytes>;

    fn len(&self) -> u64 { self.meta.size }

    fn get_read(&self, start: u64) -> std::io::Result<Self::T> {
        Ok(self
            .fetch_from(start)
            .map_err(std::io::Error::other)?
            .reader())
    }

    fn get_bytes(&self, start: u64, length: u64) -> std::io::Result<Bytes> {
        self.fetch(start, length).map_err(std::io::Error::other)
    }
}
