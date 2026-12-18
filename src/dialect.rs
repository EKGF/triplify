//! How a delimited text file is written: its character encoding, delimiter
//! and quote character, recorded as a `csvw:Dialect`.
//!
//! Nothing is guessed that cannot be read from the file. A byte-order mark
//! names UTF-8 or UTF-16; otherwise the text must be UTF-8 unless
//! `--encoding` names another encoding. Text that is invalid in its encoding
//! fails the source with the byte offset: replacing it would silently
//! change the captured values. The delimiter of a `.csv` file is the one of
//! `,` `;` tab `|` that every sampled record has the same, non-zero number
//! of; `.tsv` files are tab-delimited. `--delimiter` overrides both.

use {
    anyhow::Context as _,
    encoding_rs::{DecoderResult, Encoding, UTF_8},
    std::{
        pin::Pin,
        task::{Context, Poll},
    },
    tokio::io::{AsyncRead, ReadBuf},
};

/// A character encoding, by its WHATWG name (`utf-8`, `windows-1252`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextEncoding(&'static Encoding);

impl TextEncoding {
    pub const UTF_8: Self = Self(UTF_8);

    /// Any WHATWG label: `latin1`, `cp1252`, `utf-16le`, `shift_jis`, ...
    pub fn from_label(label: &str) -> anyhow::Result<Self> {
        Encoding::for_label(label.trim().as_bytes())
            .map(Self)
            .with_context(|| format!("unknown character encoding {label:?}"))
    }

    /// The canonical name, as recorded in `csvw:encoding`.
    pub fn name(self) -> String { self.0.name().to_ascii_lowercase() }

    fn encoding(self) -> &'static Encoding { self.0 }
}

impl std::str::FromStr for TextEncoding {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> { Self::from_label(s) }
}

/// A field delimiter: one ASCII character other than a quote or line break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delimiter(u8);

impl Delimiter {
    const CANDIDATES: [u8; 4] = *b",;\t|";
    pub const COMMA: Self = Self(b',');
    pub const TAB: Self = Self(b'\t');

    pub fn byte(self) -> u8 { self.0 }
}

impl std::str::FromStr for Delimiter {
    type Err = anyhow::Error;

    /// One ASCII character, or `tab`/`\t`.
    fn from_str(s: &str) -> anyhow::Result<Self> {
        let b = match s {
            "tab" | "\\t" | "\t" => b'\t',
            s if s.len() == 1 && s.is_ascii() => s.as_bytes()[0],
            _ => {
                anyhow::bail!(
                    "a delimiter is one ASCII character or `tab`, not {s:?}"
                )
            },
        };
        anyhow::ensure!(
            !matches!(b, b'"' | b'\n' | b'\r'),
            "{s:?} cannot be a delimiter"
        );
        Ok(Self(b))
    }
}

/// What the user fixed instead of letting the file say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CsvOptions {
    pub encoding:  Option<TextEncoding>,
    pub delimiter: Option<Delimiter>,
}

/// The dialect of one delimited text file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsvDialect {
    pub encoding:  TextEncoding,
    pub delimiter: Delimiter,
    pub quote:     u8,
}

impl CsvDialect {
    /// How many leading bytes are sampled.
    pub const HEAD_BYTES: usize = 64 * 1024;
    const SAMPLE_RECORDS: usize = 50;

    /// The dialect of a file that starts with `head`. `default` is the
    /// delimiter of its extension; `sniff` whether the extension leaves the
    /// delimiter open (`.csv`) or fixes it (`.tsv`).
    pub fn sniff(
        head: &[u8],
        default: Delimiter,
        sniff: bool,
        options: CsvOptions,
    ) -> anyhow::Result<Self> {
        let bom = Encoding::for_bom(head).map(|(e, _)| TextEncoding(e));
        let encoding = match (bom, options.encoding) {
            (Some(b), Some(o))
                if b.0 != o.0 && !(b.0 == UTF_8 && o.0 == UTF_8) =>
            {
                anyhow::bail!(
                    "the byte-order mark says {}, not the --encoding {}",
                    b.name(),
                    o.name()
                )
            },
            (Some(b), _) => b,
            (None, Some(o)) => o,
            (None, None) => TextEncoding::UTF_8,
        };
        let delimiter = match options.delimiter {
            Some(d) => d,
            None if sniff => {
                let (text, _) =
                    encoding.encoding().decode_with_bom_removal(head);
                let complete = head.len() < Self::HEAD_BYTES;
                sniff_delimiter(&text, complete).unwrap_or(default)
            },
            None => default,
        };
        Ok(Self { encoding, delimiter, quote: b'"' })
    }
}

impl CsvDialect {
    /// `<file> csvw:dialect <dialect>`, with its encoding, delimiter, quote
    /// character and whether the first record is a header.
    pub fn describe(
        &self,
        file: &oxrdf::NamedNode,
        node: &oxrdf::NamedNode,
        header: bool,
        out: &mut crate::emit::GraphEmitter,
    ) {
        use {
            crate::vocab::{csvw, rdf},
            oxrdf::Literal,
        };
        let text = |b: u8| Literal::new_simple_literal((b as char).to_string());
        out.quad(file.clone(), csvw::DIALECT, node.clone());
        out.quad(node.clone(), rdf::TYPE, csvw::DIALECT_CLASS);
        out.quad(
            node.clone(),
            csvw::ENCODING,
            Literal::new_simple_literal(self.encoding.name()),
        );
        out.quad(
            node.clone(),
            csvw::DELIMITER,
            text(self.delimiter.byte()),
        );
        out.quad(node.clone(), csvw::QUOTE_CHAR, text(self.quote));
        out.quad(node.clone(), csvw::HEADER, Literal::from(header));
    }
}

/// The candidate that every sampled record has the same, non-zero number of,
/// the most frequent one if several do. Quoted text is skipped; a record may
/// span lines inside quotes. The last record is left out unless the sample
/// is the complete file, as it may be cut off.
fn sniff_delimiter(text: &str, complete: bool) -> Option<Delimiter> {
    let mut records: Vec<[usize; 4]> = Vec::new();
    let mut counts = [0usize; 4];
    let mut quoted = false;
    let mut open = false;
    for c in text.chars() {
        if records.len() == CsvDialect::SAMPLE_RECORDS {
            break;
        }
        match c {
            '"' => quoted = !quoted,
            '\n' if !quoted => {
                if open {
                    records.push(counts);
                }
                counts = [0; 4];
                open = false;
                continue;
            },
            '\r' if !quoted => continue,
            _ if !quoted => {
                if let Some(i) =
                    Delimiter::CANDIDATES.iter().position(|&d| d as char == c)
                {
                    counts[i] += 1;
                }
            },
            _ => {},
        }
        open = true;
    }
    if complete && open && !quoted {
        records.push(counts);
    }
    let first = *records.first()?;
    (0..4)
        .filter(|&i| first[i] > 0 && records.iter().all(|r| r[i] == first[i]))
        .max_by_key(|&i| first[i])
        .map(|i| Delimiter(Delimiter::CANDIDATES[i]))
}

/// Decode a prefix of a file into UTF-8, removing a byte-order mark. Unless
/// `complete`, the prefix may end inside a character, which is not an error.
pub fn decode_prefix(
    bytes: &[u8],
    encoding: TextEncoding,
    complete: bool,
) -> anyhow::Result<String> {
    let mut decoder = encoding.encoding().new_decoder_with_bom_removal();
    let mut text = String::with_capacity(
        decoder
            .max_utf8_buffer_length_without_replacement(bytes.len())
            .unwrap_or(bytes.len()),
    );
    match decoder
        .decode_to_string_without_replacement(bytes, &mut text, complete)
    {
        (DecoderResult::InputEmpty, _) => Ok(text),
        (DecoderResult::Malformed(bad, extra), read) => {
            anyhow::bail!(
                "invalid {} at byte {}; pass the file's encoding, such as \
                 windows-1252",
                encoding.name(),
                read - usize::from(bad) - usize::from(extra)
            )
        },
        (DecoderResult::OutputFull, _) => {
            anyhow::bail!("decoded header exceeds its buffer")
        },
    }
}

/// Decodes a byte stream into UTF-8, removing a byte-order mark, and fails
/// on bytes that are invalid in the encoding.
pub struct Decoding<R> {
    inner:    R,
    decoder:  encoding_rs::Decoder,
    encoding: TextEncoding,
    raw:      Box<[u8]>,
    raw_len:  usize,
    raw_pos:  usize,
    out:      Box<[u8]>,
    out_len:  usize,
    out_pos:  usize,
    /// Bytes of the source consumed before `raw`.
    offset:   u64,
    eof:      bool,
    done:     bool,
}

impl<R> Decoding<R> {
    pub fn new(inner: R, encoding: TextEncoding) -> Self {
        Self {
            inner,
            decoder: encoding.encoding().new_decoder_with_bom_removal(),
            encoding,
            raw: vec![0; 64 * 1024].into_boxed_slice(),
            raw_len: 0,
            raw_pos: 0,
            // Decoding can grow text up to 3x (a UTF-16 code unit to 3 bytes).
            out: vec![0; 3 * 64 * 1024 + 16].into_boxed_slice(),
            out_len: 0,
            out_pos: 0,
            offset: 0,
            eof: false,
            done: false,
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for Decoding<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        loop {
            if this.out_pos < this.out_len {
                let n = buf.remaining().min(this.out_len - this.out_pos);
                buf.put_slice(&this.out[this.out_pos..this.out_pos + n]);
                this.out_pos += n;
                return Poll::Ready(Ok(()));
            }
            if this.done {
                return Poll::Ready(Ok(()));
            }
            if this.raw_pos == this.raw_len && !this.eof {
                this.offset += this.raw_len as u64;
                let mut rb = ReadBuf::new(&mut this.raw);
                match Pin::new(&mut this.inner).poll_read(cx, &mut rb) {
                    Poll::Ready(Ok(())) => {
                        this.raw_len = rb.filled().len();
                        this.raw_pos = 0;
                        this.eof = this.raw_len == 0;
                    },
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Pending => return Poll::Pending,
                }
            }
            let (result, read, written) =
                this.decoder.decode_to_utf8_without_replacement(
                    &this.raw[this.raw_pos..this.raw_len],
                    &mut this.out,
                    this.eof,
                );
            this.raw_pos += read;
            this.out_len = written;
            this.out_pos = 0;
            match result {
                DecoderResult::InputEmpty => {
                    if this.eof {
                        this.done = true;
                    }
                },
                DecoderResult::OutputFull => {},
                DecoderResult::Malformed(bad, extra) => {
                    let at = this.offset + this.raw_pos as u64 -
                        u64::from(bad) -
                        u64::from(extra);
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "invalid {} at byte {at}; pass --encoding with \
                             the file's encoding, such as windows-1252",
                            this.encoding.name()
                        ),
                    )));
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use {super::*, tokio::io::AsyncReadExt};

    fn sniff(text: &[u8]) -> CsvDialect {
        CsvDialect::sniff(
            text,
            Delimiter::COMMA,
            true,
            CsvOptions::default(),
        )
        .unwrap()
    }

    #[test]
    fn the_delimiter_is_the_one_every_record_has_equally() {
        assert_eq!(
            sniff(b"a;b;c\n1;2,5;3\n4;5;6\n").delimiter.byte(),
            b';'
        );
        assert_eq!(sniff(b"a,b\n1,2\n").delimiter.byte(), b',');
        assert_eq!(sniff(b"a|b|c\n1|2|3").delimiter.byte(), b'|');
        assert_eq!(sniff(b"a\tb\n1\t2\n").delimiter.byte(), b'\t');
        // Quoted delimiters, including across lines, do not count.
        assert_eq!(
            sniff(b"a;b\n\"x,y\n,z\";2\n3;4\n").delimiter.byte(),
            b';'
        );
        // A single column, or no consistent candidate: the extension's.
        assert_eq!(sniff(b"name\nAcme\n").delimiter.byte(), b',');
        assert_eq!(sniff(b"a,b;c;d\n1;2\n").delimiter.byte(), b',');
    }

    #[test]
    fn a_tsv_and_an_override_are_not_sniffed() {
        let tsv = CsvDialect::sniff(
            b"a;b\n",
            Delimiter::TAB,
            false,
            CsvOptions::default(),
        );
        assert_eq!(tsv.unwrap().delimiter, Delimiter::TAB);
        let fixed = CsvOptions {
            delimiter: Some("|".parse().unwrap()),
            ..Default::default()
        };
        assert_eq!(
            CsvDialect::sniff(b"a;b\n", Delimiter::COMMA, true, fixed)
                .unwrap()
                .delimiter
                .byte(),
            b'|'
        );
    }

    #[test]
    fn a_byte_order_mark_names_the_encoding() {
        assert_eq!(
            sniff(b"\xEF\xBB\xBFa,b\n").encoding.name(),
            "utf-8"
        );
        assert_eq!(
            sniff(b"\xFF\xFEa\0,\0b\0\n\0").encoding.name(),
            "utf-16le"
        );
        assert_eq!(
            sniff(b"\xFF\xFEa\0;\0b\0\n\0").delimiter.byte(),
            b';'
        );
        let latin = CsvOptions {
            encoding: Some("latin1".parse().unwrap()),
            ..Default::default()
        };
        assert!(
            CsvDialect::sniff(b"\xFF\xFEa\0", Delimiter::COMMA, true, latin)
                .is_err()
        );
        assert_eq!(
            "cp1252".parse::<TextEncoding>().unwrap().name(),
            "windows-1252"
        );
        assert!("klingon".parse::<TextEncoding>().is_err());
    }

    async fn decode(bytes: &[u8], encoding: &str) -> std::io::Result<String> {
        let mut out = String::new();
        Decoding::new(bytes, encoding.parse().unwrap())
            .read_to_string(&mut out)
            .await?;
        Ok(out)
    }

    #[tokio::test]
    async fn decoding_converts_to_utf8_and_fails_on_invalid_bytes() {
        assert_eq!(
            decode(b"\xEF\xBB\xBFcaf\xC3\xA9", "utf-8").await.unwrap(),
            "café"
        );
        assert_eq!(
            decode(b"caf\xE9 \x80", "windows-1252").await.unwrap(),
            "café €"
        );
        assert_eq!(
            decode(b"\xFF\xFEa\0\xE9\0", "utf-16le").await.unwrap(),
            "aé"
        );
        let e = decode(b"ab\ncaf\xE9", "utf-8").await.unwrap_err();
        assert!(
            e.to_string().contains("invalid utf-8 at byte 6"),
            "{e}"
        );
    }

    #[tokio::test]
    async fn decoding_streams_across_buffer_boundaries() {
        let text = "é".repeat(100_000);
        let bytes = vec![0xE9; 100_000];
        assert_eq!(decode(&bytes, "latin1").await.unwrap(), text);
        assert_eq!(
            decode(text.as_bytes(), "utf-8").await.unwrap(),
            text
        );
    }
}
