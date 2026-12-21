//! A local file for decoders that only read synchronously (Parquet, ORC,
//! Avro, workbooks). They run inside [`async_fs_io::with_blocking_fs`], one
//! job for the whole source, where every read goes straight to the file.

use {
    async_fs_io::{BlockingFile, BlockingFs, FsError},
    bytes::Bytes,
    std::{
        io::{BufReader, Read as _, Seek as _, SeekFrom},
        path::Path,
    },
};

/// A local file that decoders locating their data from a footer (Parquet,
/// ORC) read ranges of. Each reader seeks first: duplicates share a position,
/// and a decoder uses one reader at a time.
pub(super) struct FileRanges {
    file: BlockingFile,
    len:  u64,
}

impl FileRanges {
    pub(super) fn open(fs: &BlockingFs, path: &Path) -> Result<Self, FsError> {
        let file = fs.open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, len })
    }

    fn reader_at(&self, start: u64) -> std::io::Result<BlockingFile> {
        let mut file = self.file.try_clone()?;
        file.seek(SeekFrom::Start(start))?;
        Ok(file)
    }

    fn range(&self, start: u64, length: u64) -> std::io::Result<Bytes> {
        // Checked first, so a corrupt footer cannot make us allocate more
        // than the file holds.
        if start.checked_add(length).is_none_or(|end| end > self.len) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(
                    "range {start}+{length} is beyond the file's {} bytes",
                    self.len
                ),
            ));
        }
        let length = usize::try_from(length).map_err(std::io::Error::other)?;
        let mut bytes = vec![0; length];
        self.reader_at(start)?.read_exact(&mut bytes)?;
        Ok(bytes.into())
    }
}

impl parquet::file::reader::Length for FileRanges {
    fn len(&self) -> u64 { self.len }
}

impl parquet::file::reader::ChunkReader for FileRanges {
    type T = BufReader<BlockingFile>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        Ok(BufReader::new(self.reader_at(start)?))
    }

    fn get_bytes(
        &self,
        start: u64,
        length: usize,
    ) -> parquet::errors::Result<Bytes> {
        Ok(self.range(start, length as u64)?)
    }
}

impl orc_rust::reader::ChunkReader for FileRanges {
    type T = BufReader<BlockingFile>;

    fn len(&self) -> u64 { self.len }

    fn get_read(&self, start: u64) -> std::io::Result<Self::T> {
        Ok(BufReader::new(self.reader_at(start)?))
    }

    fn get_bytes(&self, start: u64, length: u64) -> std::io::Result<Bytes> {
        self.range(start, length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ranges_are_read_in_any_order_and_never_past_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        async_fs_io::write_bytes(&path, b"0123456789")
            .await
            .unwrap();
        async_fs_io::with_blocking_fs(move |fs| {
            let file = FileRanges::open(fs, &path)?;
            assert_eq!(file.range(8, 2).unwrap(), "89");
            assert_eq!(file.range(0, 3).unwrap(), "012");
            assert_eq!(file.range(10, 0).unwrap(), "");
            for (start, length) in [(9, 2), (0, u64::MAX), (u64::MAX, 1)] {
                let e = file.range(start, length).unwrap_err();
                assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof);
            }
            Ok::<_, FsError>(())
        })
        .await
        .unwrap();
    }
}
