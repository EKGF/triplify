//! Compressed sources: a file such as `orders.csv.gz` is the source as it is
//! stored, so its checksum and size are those of the compressed bytes. Its
//! content is decompressed as it is read, and the file records
//! `dcat:compressFormat` beside the `dcat:mediaType` of what it contains.
//!
//! Only formats that are read as a stream can be compressed (CSV, TSV and
//! SQL dumps); Parquet, Avro, ORC and workbooks need random access.

/// How a source file is compressed, from its name's last extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Gzip,
    Zstd,
}

impl Compression {
    /// The compression of `name` and the name without its extension:
    /// `orders.csv.gz` is gzip-compressed `orders.csv`.
    pub fn of_name(name: &str) -> Option<(Self, &str)> {
        let (stem, ext) = name.rsplit_once('.')?;
        let compression = match ext.to_ascii_lowercase().as_str() {
            "gz" => Self::Gzip,
            "zst" => Self::Zstd,
            _ => return None,
        };
        Some((compression, stem))
    }

    /// The IANA media type recorded as `dcat:compressFormat`.
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Gzip => "application/gzip",
            Self::Zstd => "application/zstd",
        }
    }
}

#[cfg(feature = "standalone")]
impl Compression {
    /// `input` decompressed as it is read. Concatenated members, such as
    /// Triplify's own checksum trailer, are read as one stream.
    pub fn decoder<'a>(
        self,
        input: impl tokio::io::AsyncRead + Unpin + Send + 'a,
    ) -> Box<dyn tokio::io::AsyncRead + Unpin + Send + 'a> {
        use async_compression::tokio::bufread::{GzipDecoder, ZstdDecoder};
        let input = tokio::io::BufReader::new(input);
        match self {
            Self::Gzip => {
                let mut d = GzipDecoder::new(input);
                d.multiple_members(true);
                Box::new(d)
            },
            Self::Zstd => {
                let mut d = ZstdDecoder::new(input);
                d.multiple_members(true);
                Box::new(d)
            },
        }
    }

    /// Up to `limit` decompressed bytes from the start of `compressed`,
    /// which may itself be only the start of the file.
    pub fn head(self, compressed: &[u8], limit: usize) -> Vec<u8> {
        use std::io::Read;
        let mut out = Vec::with_capacity(limit);
        let reader: Box<dyn Read + '_> = match self {
            Self::Gzip => {
                Box::new(flate2::read::MultiGzDecoder::new(compressed))
            },
            Self::Zstd => {
                match zstd::stream::read::Decoder::new(compressed) {
                    Ok(d) => Box::new(d),
                    Err(_) => return out,
                }
            },
        };
        // A truncated stream ends in an error once its bytes run out; what
        // was decoded until then is the head.
        let mut buf = [0u8; 4096];
        let mut reader = reader.take(limit as u64);
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        out
    }
}

#[cfg(all(test, feature = "standalone"))]
mod tests {
    use {super::*, std::io::Write, tokio::io::AsyncReadExt};

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        );
        gz.write_all(data).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn the_last_extension_names_the_compression() {
        assert_eq!(
            Compression::of_name("a.csv.gz"),
            Some((Compression::Gzip, "a.csv"))
        );
        assert_eq!(
            Compression::of_name("A.TSV.ZST"),
            Some((Compression::Zstd, "A.TSV"))
        );
        assert_eq!(Compression::of_name("a.csv"), None);
    }

    #[tokio::test]
    async fn concatenated_gzip_members_read_as_one_stream() {
        let mut bytes = gzip(b"a,b\n");
        bytes.extend(gzip(b"1,2\n"));
        let mut text = String::new();
        Compression::Gzip
            .decoder(&bytes[..])
            .read_to_string(&mut text)
            .await
            .unwrap();
        assert_eq!(text, "a,b\n1,2\n");
        let z = zstd::encode_all(&b"x;y\n"[..], 3).unwrap();
        let mut text = String::new();
        Compression::Zstd
            .decoder(&z[..])
            .read_to_string(&mut text)
            .await
            .unwrap();
        assert_eq!(text, "x;y\n");
    }

    #[test]
    fn the_head_of_a_truncated_stream_is_what_decodes() {
        let data = "-- PostgreSQL database dump\n".repeat(2000);
        let bytes = gzip(data.as_bytes());
        let head = Compression::Gzip.head(&bytes[..bytes.len() / 2], 4096);
        assert!(head.starts_with(b"-- PostgreSQL database dump\n"));
        assert!(head.len() <= 4096);
    }
}
