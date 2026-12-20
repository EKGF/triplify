//! Arrow record batches to cells, shared by every reader whose format
//! decodes to Arrow (Parquet, Avro, ORC): one view per file; the schema's
//! top-level field names are the header; values keep the datatype the
//! format's schema defines. A null is an explicit source null and becomes a
//! `raw:NullValue`.
//!
//! A union value is its selected branch's value. Lists, structs and maps
//! are composite values (`raw:ListValue`, `raw:StructValue`,
//! `raw:MapValue`) whose members keep their own types; intervals and
//! durations are captured as their Arrow display text.

use {
    super::TableBuilder,
    crate::{
        emit::{CellValue, Header, Node, SourceEmitter},
        iri::ViewNumber,
        temporal::{SinceEpoch, UtcDateTime},
    },
    anyhow::Context,
    arrow_array::{
        Array,
        ArrayRef,
        RecordBatch,
        cast::AsArray,
        types::{
            Date32Type,
            Date64Type,
            Decimal32Type,
            Decimal64Type,
            Decimal128Type,
            Decimal256Type,
            Float16Type,
            Float32Type,
            Float64Type,
            Int8Type,
            Int16Type,
            Int32Type,
            Int64Type,
            Time32MillisecondType,
            Time32SecondType,
            Time64MicrosecondType,
            Time64NanosecondType,
            TimestampMicrosecondType,
            TimestampMillisecondType,
            TimestampNanosecondType,
            TimestampSecondType,
            UInt8Type,
            UInt16Type,
            UInt32Type,
            UInt64Type,
        },
    },
    arrow_cast::display::{ArrayFormatter, FormatOptions},
    arrow_schema::{DataType, Field, SchemaRef, TimeUnit},
    std::sync::Arc,
};

/// Rows per decoded batch for every Arrow-based reader.
pub const BATCH_ROWS: usize = 8 * 1024;

/// A file's record batches with the schema that describes them; captured
/// as the file's single view.
pub struct RecordBatches<I> {
    schema:  SchemaRef,
    batches: I,
}

impl<I> RecordBatches<I>
where I: Iterator<Item = anyhow::Result<RecordBatch>> + 'static
{
    pub fn new(schema: SchemaRef, batches: I) -> Self {
        Self { schema, batches }
    }

    /// Emit the view, its header and every row. Runs on a blocking thread.
    pub fn emit_into(
        self,
        emitter: SourceEmitter,
    ) -> anyhow::Result<SourceEmitter> {
        let part = PartBatches {
            node:    None,
            label:   String::new(),
            schema:  self.schema,
            batches: Box::new(self.batches) as Batches,
        };
        emit_parts(std::iter::once(Ok(part)), emitter)
    }
}

/// Record batches of any reader.
pub type Batches = Box<dyn Iterator<Item = anyhow::Result<RecordBatch>>>;

/// One part of a view: a file on its own, or one part file of a
/// partitioned dataset (`node`), with the label errors name it by.
pub struct PartBatches {
    pub node:    Option<Node>,
    pub label:   String,
    pub schema:  SchemaRef,
    pub batches: Batches,
}

/// The field names and types of a schema; nullability may differ between
/// the parts of one dataset.
fn shape(schema: &SchemaRef) -> Vec<String> {
    schema
        .fields()
        .iter()
        .map(|f| format!("{}: {}", f.name(), f.data_type()))
        .collect()
}

/// Emit one view from parts read in order: the first part's schema is the
/// header, and every later part must have the same field names and types.
/// Rows of a dataset part record it (`raw:fromPart`). Runs on a blocking
/// thread.
pub fn emit_parts(
    parts: impl Iterator<Item = anyhow::Result<PartBatches>>,
    mut emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    {
        let mut view = emitter.view(ViewNumber(1), None)?;
        let mut table = TableBuilder::new(&mut view, Header::FirstRow);
        let mut first: Option<SchemaRef> = None;
        let mut row: u64 = 1;
        for part in parts {
            let part = part?;
            match &first {
                None => {
                    for (c, field) in part.schema.fields().iter().enumerate() {
                        table.cell(
                            0,
                            u32::try_from(c)?,
                            CellValue::Text(field.name().clone()),
                        )?;
                    }
                    first = Some(Arc::clone(&part.schema));
                },
                Some(first) => {
                    let (want, got) = (shape(first), shape(&part.schema));
                    anyhow::ensure!(
                        want == got,
                        "{}: schema {got:?} differs from the first part's \
                         {want:?}",
                        part.label
                    );
                },
            }
            table.set_part(part.node.clone())?;
            for batch in part.batches {
                let batch = batch.map_err(|e| {
                    if part.label.is_empty() {
                        e
                    } else {
                        e.context(part.label.clone())
                    }
                })?;
                let columns = batch
                    .columns()
                    .iter()
                    .zip(part.schema.fields())
                    .map(|(array, field)| Column::new(array, field))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                for i in 0..batch.num_rows() {
                    for (c, column) in columns.iter().enumerate() {
                        table.cell(row, u32::try_from(c)?, column.cell(i)?)?;
                    }
                    row += 1;
                    table.view().out().flush_if_full_blocking()?;
                }
            }
        }
        table.set_part(None)?;
        table.finish()?;
        let mut pending = view.take_suggestions();
        while view.emit_suggestions(&mut pending)? {
            view.out().flush_if_full_blocking()?;
        }
    }
    emitter.out().flush_blocking()?;
    Ok(emitter)
}

/// One Arrow column, normalised (dictionaries decoded) for cell access.
struct Column {
    array: ArrayRef,
    /// The schema declares the column a UUID (Avro's `uuid` logical type,
    /// Arrow's `arrow.uuid` extension): its 16 bytes are a UUID, not binary.
    uuid:  bool,
}

impl Column {
    fn new(array: &ArrayRef, field: &Field) -> anyhow::Result<Self> {
        let array = match array.data_type() {
            DataType::Dictionary(_, value) => arrow_cast::cast(array, value)?,
            _ => array.clone(),
        };
        let metadata = field.metadata();
        let uuid = matches!(array.data_type(), DataType::FixedSizeBinary(16)) &&
            (metadata.get("logicalType").map(String::as_str) ==
                Some("uuid") ||
                field.extension_type_name() == Some("arrow.uuid"));
        Ok(Self { array, uuid })
    }

    /// A child or union branch: no field metadata of its own.
    fn nested(array: &ArrayRef) -> anyhow::Result<Self> {
        Self::new(
            array,
            &Field::new("", array.data_type().clone(), true),
        )
    }

    fn cell(&self, i: usize) -> anyhow::Result<CellValue> {
        let a = &self.array;
        if a.is_null(i) {
            return Ok(CellValue::Null { source_text: None });
        }
        Ok(match a.data_type() {
            DataType::Null => CellValue::Null { source_text: None },
            DataType::Boolean => CellValue::Boolean(a.as_boolean().value(i)),
            DataType::Int8 => int(a.as_primitive::<Int8Type>().value(i)),
            DataType::Int16 => int(a.as_primitive::<Int16Type>().value(i)),
            DataType::Int32 => int(a.as_primitive::<Int32Type>().value(i)),
            DataType::Int64 => {
                CellValue::Integer(a.as_primitive::<Int64Type>().value(i))
            },
            DataType::UInt8 => int(a.as_primitive::<UInt8Type>().value(i)),
            DataType::UInt16 => int(a.as_primitive::<UInt16Type>().value(i)),
            DataType::UInt32 => int(a.as_primitive::<UInt32Type>().value(i)),
            DataType::UInt64 => {
                let v = a.as_primitive::<UInt64Type>().value(i);
                i64::try_from(v).map_or_else(
                    |_| CellValue::Decimal(v.to_string()),
                    CellValue::Integer,
                )
            },
            DataType::Float16 => {
                CellValue::Double(f64::from(
                    a.as_primitive::<Float16Type>().value(i),
                ))
            },
            DataType::Float32 => {
                CellValue::Double(f64::from(
                    a.as_primitive::<Float32Type>().value(i),
                ))
            },
            DataType::Float64 => {
                CellValue::Double(a.as_primitive::<Float64Type>().value(i))
            },
            DataType::Utf8 => {
                CellValue::Text(a.as_string::<i32>().value(i).to_owned())
            },
            DataType::LargeUtf8 => {
                CellValue::Text(a.as_string::<i64>().value(i).to_owned())
            },
            DataType::Utf8View => {
                CellValue::Text(a.as_string_view().value(i).to_owned())
            },
            DataType::Binary => {
                CellValue::Binary(a.as_binary::<i32>().value(i).to_vec())
            },
            DataType::LargeBinary => {
                CellValue::Binary(a.as_binary::<i64>().value(i).to_vec())
            },
            DataType::BinaryView => {
                CellValue::Binary(a.as_binary_view().value(i).to_vec())
            },
            DataType::FixedSizeBinary(_) if self.uuid => {
                CellValue::Text(
                    uuid::Uuid::from_slice(a.as_fixed_size_binary().value(i))?
                        .hyphenated()
                        .to_string(),
                )
            },
            DataType::FixedSizeBinary(_) => {
                CellValue::Binary(a.as_fixed_size_binary().value(i).to_vec())
            },
            // A union value is the value of its selected branch, typed by
            // that branch; Avro's `null` branch is an explicit null.
            DataType::Union(..) => {
                let union = a.as_union();
                let branch = union.child(union.type_id(i));
                Self::nested(branch)?.cell(union.value_offset(i))?
            },
            DataType::Date32 => {
                CellValue::Date(
                    SinceEpoch::date(a.as_primitive::<Date32Type>().value(i))
                        .context("Date32 out of range")?,
                )
            },
            DataType::Date64 => {
                // Milliseconds since the epoch; the date is the day they
                // fall on.
                CellValue::Date(
                    SinceEpoch::ticks(
                        a.as_primitive::<Date64Type>().value(i),
                        1_000,
                    )
                    .date_time()
                    .context("Date64 out of range")?
                    .date(),
                )
            },
            DataType::Timestamp(unit, tz) => {
                let count = match unit {
                    TimeUnit::Second => {
                        a.as_primitive::<TimestampSecondType>().value(i)
                    },
                    TimeUnit::Millisecond => {
                        a.as_primitive::<TimestampMillisecondType>().value(i)
                    },
                    TimeUnit::Microsecond => {
                        a.as_primitive::<TimestampMicrosecondType>().value(i)
                    },
                    TimeUnit::Nanosecond => {
                        a.as_primitive::<TimestampNanosecondType>().value(i)
                    },
                };
                let wall_clock = SinceEpoch::ticks(count, per_second(unit))
                    .date_time()
                    .context("timestamp out of range")?;
                // A declared timezone makes the value a UTC instant;
                // without one it is a zone-less wall clock.
                if tz.is_some() {
                    CellValue::DateTimeUtc(UtcDateTime::new(wall_clock))
                } else {
                    CellValue::DateTime(wall_clock)
                }
            },
            DataType::Time32(unit) => {
                let count = match unit {
                    TimeUnit::Second => {
                        a.as_primitive::<Time32SecondType>().value(i)
                    },
                    _ => a.as_primitive::<Time32MillisecondType>().value(i),
                };
                time(i64::from(count), unit)?
            },
            DataType::Time64(unit) => {
                let count = match unit {
                    TimeUnit::Nanosecond => {
                        a.as_primitive::<Time64NanosecondType>().value(i)
                    },
                    _ => a.as_primitive::<Time64MicrosecondType>().value(i),
                };
                time(count, unit)?
            },
            DataType::Decimal32(..) => {
                CellValue::Decimal(
                    a.as_primitive::<Decimal32Type>().value_as_string(i),
                )
            },
            DataType::Decimal64(..) => {
                CellValue::Decimal(
                    a.as_primitive::<Decimal64Type>().value_as_string(i),
                )
            },
            DataType::Decimal128(..) => {
                CellValue::Decimal(
                    a.as_primitive::<Decimal128Type>().value_as_string(i),
                )
            },
            DataType::Decimal256(..) => {
                CellValue::Decimal(
                    a.as_primitive::<Decimal256Type>().value_as_string(i),
                )
            },
            DataType::List(_) => Self::list(a.as_list::<i32>().value(i))?,
            DataType::LargeList(_) => Self::list(a.as_list::<i64>().value(i))?,
            DataType::FixedSizeList(..) => {
                Self::list(a.as_fixed_size_list().value(i))?
            },
            DataType::Struct(fields) => {
                let s = a.as_struct();
                let mut members = Vec::with_capacity(fields.len());
                for (child, field) in s.columns().iter().zip(fields) {
                    let value = Self::new(child, field)?.cell(i)?;
                    members.push((field.name().clone(), value));
                }
                CellValue::Struct(members)
            },
            DataType::Map(..) => {
                let entries = a.as_map().value(i);
                let keys = Self::nested(entries.column(0))?;
                let values = Self::nested(entries.column(1))?;
                let mut members = Vec::with_capacity(entries.len());
                for j in 0..entries.len() {
                    members.push((keys.cell(j)?, values.cell(j)?));
                }
                CellValue::Map(members)
            },
            _ => CellValue::Text(self.display(i)?),
        })
    }

    /// A list's items as a `raw:ListValue`, in order.
    fn list(items: ArrayRef) -> anyhow::Result<CellValue> {
        let column = Self::nested(&items)?;
        (0..items.len())
            .map(|j| column.cell(j))
            .collect::<anyhow::Result<_>>()
            .map(CellValue::List)
    }

    fn display(&self, i: usize) -> anyhow::Result<String> {
        let options = FormatOptions::default();
        let formatter = ArrayFormatter::try_new(self.array.as_ref(), &options)?;
        Ok(formatter.value(i).try_to_string()?)
    }
}

fn int(v: impl Into<i64>) -> CellValue { CellValue::Integer(v.into()) }

/// How many of a unit make a second.
const fn per_second(unit: &TimeUnit) -> u32 {
    match unit {
        TimeUnit::Second => 1,
        TimeUnit::Millisecond => 1_000,
        TimeUnit::Microsecond => 1_000_000,
        TimeUnit::Nanosecond => 1_000_000_000,
    }
}

/// A time of day stored as a count of `unit`s since midnight.
fn time(count: i64, unit: &TimeUnit) -> anyhow::Result<CellValue> {
    SinceEpoch::ticks(count, per_second(unit))
        .time()
        .map(CellValue::Time)
        .context("time out of range")
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        arrow_array::{
            Date32Array,
            Date64Array,
            Time32MillisecondArray,
            Time32SecondArray,
            Time64MicrosecondArray,
            Time64NanosecondArray,
            TimestampMicrosecondArray,
            TimestampMillisecondArray,
            TimestampNanosecondArray,
            TimestampSecondArray,
        },
    };

    /// The literal lexical form of the first value; `None` when the value
    /// is out of range.
    fn lexical(array: ArrayRef) -> Option<String> {
        let field = Field::new("c", array.data_type().clone(), true);
        let cell = Column::new(&array, &field).unwrap().cell(0).ok()?;
        Some(cell.literal().unwrap().value().to_owned())
    }

    fn some(s: &str) -> Option<String> { Some(s.to_owned()) }

    #[test]
    fn dates_have_pinned_lexical_forms() {
        let d32 = |v: i32| lexical(Arc::new(Date32Array::from(vec![v])));
        assert_eq!(d32(0), some("1970-01-01"));
        assert_eq!(d32(20_794), some("2026-12-07"));
        assert_eq!(d32(-1), some("1969-12-31"));
        assert_eq!(d32(-719_528), some("0000-01-01"));
        assert_eq!(d32(-719_529), some("-0001-12-31"));
        assert_eq!(d32(2_932_896), some("9999-12-31"));
        let d64 = |v: i64| lexical(Arc::new(Date64Array::from(vec![v])));
        assert_eq!(d64(0), some("1970-01-01"));
        assert_eq!(d64(1_796_601_600_000), some("2026-12-07"));
        assert_eq!(
            d64(1_796_601_600_000 + 86_399_999),
            some("2026-12-07")
        );
        assert_eq!(d64(-1), some("1969-12-31"));
        assert_eq!(d64(i64::MAX), None);
    }

    #[test]
    fn wall_clock_timestamps_have_pinned_lexical_forms() {
        let s = |v: i64| lexical(Arc::new(TimestampSecondArray::from(vec![v])));
        assert_eq!(s(0), some("1970-01-01T00:00:00"));
        assert_eq!(s(1_796_635_800), some("2026-12-07T09:30:00"));
        assert_eq!(s(-1), some("1969-12-31T23:59:59"));
        assert_eq!(s(253_402_300_799), some("9999-12-31T23:59:59"));
        assert_eq!(s(-62_167_219_201), some("-0001-12-31T23:59:59"));
        assert_eq!(s(i64::MAX), None);
        let ms = |v: i64| {
            lexical(Arc::new(TimestampMillisecondArray::from(vec![v])))
        };
        assert_eq!(ms(1_796_635_800_000), some("2026-12-07T09:30:00"));
        assert_eq!(
            ms(1_796_635_800_500),
            some("2026-12-07T09:30:00.500")
        );
        assert_eq!(ms(-1), some("1969-12-31T23:59:59.999"));
        let us = |v: i64| {
            lexical(Arc::new(TimestampMicrosecondArray::from(vec![v])))
        };
        assert_eq!(
            us(1_796_635_800_500_000),
            some("2026-12-07T09:30:00.500")
        );
        assert_eq!(
            us(1_796_635_800_000_001),
            some("2026-12-07T09:30:00.000001")
        );
        assert_eq!(us(-1), some("1969-12-31T23:59:59.999999"));
        let ns =
            |v: i64| lexical(Arc::new(TimestampNanosecondArray::from(vec![v])));
        assert_eq!(
            ns(1_796_635_800_000_001_000),
            some("2026-12-07T09:30:00.000001")
        );
        assert_eq!(
            ns(1_796_635_800_000_000_001),
            some("2026-12-07T09:30:00.000000001")
        );
        assert_eq!(ns(-1), some("1969-12-31T23:59:59.999999999"));
        assert_eq!(
            ns(i64::MIN),
            some("1677-09-21T00:12:43.145224192")
        );
        assert_eq!(
            ns(i64::MAX),
            some("2262-04-11T23:47:16.854775807")
        );
    }

    #[test]
    fn zoned_timestamps_are_utc_instants() {
        let s = |v: i64| {
            lexical(Arc::new(
                TimestampSecondArray::from(vec![v]).with_timezone("UTC"),
            ))
        };
        assert_eq!(s(1_796_635_800), some("2026-12-07T09:30:00Z"));
        assert_eq!(s(253_402_300_799), some("9999-12-31T23:59:59Z"));
        assert_eq!(s(-62_167_219_201), some("-0001-12-31T23:59:59Z"));
        let ms = |v: i64| {
            lexical(Arc::new(
                TimestampMillisecondArray::from(vec![v])
                    .with_timezone("Europe/Amsterdam"),
            ))
        };
        assert_eq!(
            ms(1_796_635_800_250),
            some("2026-12-07T09:30:00.250Z")
        );
        let us = |v: i64| {
            lexical(Arc::new(
                TimestampMicrosecondArray::from(vec![v])
                    .with_timezone("+05:30"),
            ))
        };
        assert_eq!(us(-1), some("1969-12-31T23:59:59.999999Z"));
        let ns = |v: i64| {
            lexical(Arc::new(
                TimestampNanosecondArray::from(vec![v]).with_timezone("UTC"),
            ))
        };
        assert_eq!(ns(1), some("1970-01-01T00:00:00.000000001Z"));
    }

    #[test]
    fn times_have_pinned_lexical_forms() {
        let s = |v: i32| lexical(Arc::new(Time32SecondArray::from(vec![v])));
        assert_eq!(s(0), some("00:00:00"));
        assert_eq!(s(34_200), some("09:30:00"));
        assert_eq!(s(86_399), some("23:59:59"));
        assert_eq!(s(86_400), None);
        assert_eq!(s(-1), None);
        let ms =
            |v: i32| lexical(Arc::new(Time32MillisecondArray::from(vec![v])));
        assert_eq!(ms(34_200_250), some("09:30:00.250"));
        assert_eq!(ms(86_399_999), some("23:59:59.999"));
        assert_eq!(ms(86_400_000), None);
        assert_eq!(ms(-1), None);
        assert_eq!(ms(-1000), None);
        let us =
            |v: i64| lexical(Arc::new(Time64MicrosecondArray::from(vec![v])));
        assert_eq!(us(34_200_000_000), some("09:30:00"));
        assert_eq!(us(34_200_500_000), some("09:30:00.500"));
        assert_eq!(us(34_200_000_001), some("09:30:00.000001"));
        assert_eq!(us(86_400_000_000), None);
        assert_eq!(us(-1), None);
        let ns =
            |v: i64| lexical(Arc::new(Time64NanosecondArray::from(vec![v])));
        assert_eq!(ns(34_200_000_000_001), some("09:30:00.000000001"));
        assert_eq!(ns(86_399_999_999_999), some("23:59:59.999999999"));
        assert_eq!(ns(86_400_000_000_000), None);
        assert_eq!(ns(-1), None);
    }

    /// The cell model holds years `-9999..=9999`; a value beyond them
    /// fails the read.
    #[test]
    fn years_beyond_four_digits_are_out_of_range() {
        let d32 = |v: i32| lexical(Arc::new(Date32Array::from(vec![v])));
        assert_eq!(d32(2_932_897), None);
        assert_eq!(d32(-4_371_587), some("-9999-01-01"));
        assert_eq!(d32(-4_371_588), None);
        assert_eq!(d32(i32::MAX), None);
        assert_eq!(d32(i32::MIN), None);
        let s = |v: i64| lexical(Arc::new(TimestampSecondArray::from(vec![v])));
        assert_eq!(s(253_402_300_800), None);
        assert_eq!(s(i64::MIN), None);
    }
}
