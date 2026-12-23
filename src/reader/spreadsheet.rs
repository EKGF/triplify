//! XLSX / XLSM / XLSB / XLS / ODS via calamine. Cell types are the ones the
//! workbook stores; we do not reinterpret text.

use {
    super::TableBuilder,
    crate::{
        emit::{CellValue, SourceEmitter},
        formula::Formula,
        iri::ViewNumber,
        temporal::{SinceEpoch, Written},
    },
    anyhow::Context,
    async_fs_io::{BlockingFile, BlockingFs, FsError, with_blocking_fs},
    calamine::{
        Data,
        DataRef,
        Ods,
        Reader,
        Sheets,
        Xls,
        Xlsb,
        Xlsx,
        open_workbook_auto_from_rs,
    },
    std::{
        collections::BTreeMap,
        io::{BufReader, Read, Seek},
        path::{Path, PathBuf},
    },
    tracing::warn,
};

type Formulas = BTreeMap<(u64, u32), Formula>;

/// All formulas of a sheet keyed by absolute 0-based position.
fn formulas<RS: Read + Seek>(
    workbook: &mut Sheets<RS>,
    sheet: &str,
) -> Formulas {
    let range = match workbook.worksheet_formula(sheet) {
        Ok(r) => r,
        Err(e) => {
            warn!("formulas of sheet {sheet:?} not readable: {e}");
            return Formulas::new();
        },
    };
    let (row0, col0) = range.start().unwrap_or((0, 0));
    range
        .used_cells()
        .filter_map(|(r, c, text)| {
            let pos = (u64::from(row0) + r as u64, col0 + c as u32);
            Formula::new(text.as_str()).map(|f| (pos, f))
        })
        .collect()
}

/// Emit a cell, with its formula when it has one. Formula cells the value
/// stream skips (no cached value) are emitted in their place, before it, so
/// that cells stay in row-major order.
fn put(
    table: &mut TableBuilder<'_, '_>,
    formulas: &mut Formulas,
    row: u64,
    col: u32,
    value: Option<CellValue>,
) -> anyhow::Result<()> {
    while let Some(entry) = formulas.first_entry() &&
        *entry.key() < (row, col)
    {
        let ((r, c), f) = entry.remove_entry();
        table.formula_cell(r, c, None, f)?;
    }
    match (formulas.remove(&(row, col)), value) {
        (Some(f), cached) => table.formula_cell(row, col, cached, f),
        (None, Some(v)) => table.cell(row, col, v),
        (None, None) => Ok(()),
    }
}

/// A workbook on disk, or fully buffered (from S3).
pub enum Input {
    Path(PathBuf),
    Bytes(bytes::Bytes),
}

pub async fn read(
    input: Input,
    emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    with_blocking_fs(move |fs| {
        match input {
            Input::Path(path) => {
                let workbook = open_file(fs, &path).with_context(|| {
                    format!("cannot open {}", path.display())
                })?;
                read_blocking(workbook, emitter)
            },
            Input::Bytes(bytes) => {
                let workbook =
                    open_workbook_auto_from_rs(std::io::Cursor::new(bytes))
                        .context("cannot open workbook")?;
                read_blocking(workbook, emitter)
            },
        }
    })
    .await
}

/// Open the workbook at `path` as the format its extension names, as
/// calamine does for a file it opens itself; any other spelling of the
/// extension is tried as each format.
fn open_file(
    fs: &BlockingFs,
    path: &Path,
) -> anyhow::Result<Sheets<BufReader<BlockingFile>>> {
    let file = || Ok::<_, FsError>(BufReader::new(fs.open(path)?));
    Ok(match path.extension().and_then(|e| e.to_str()) {
        Some("xls") => Sheets::Xls(Xls::new(file()?)?),
        Some("xlsx" | "xlsm") => Sheets::Xlsx(Xlsx::new(file()?)?),
        Some("xlsb") => Sheets::Xlsb(Xlsb::new(file()?)?),
        Some("ods") => Sheets::Ods(Ods::new(file()?)?),
        _ => {
            if let Ok(xls) = Xls::new(file()?) {
                Sheets::Xls(xls)
            } else if let Ok(xlsx) = Xlsx::new(file()?) {
                Sheets::Xlsx(xlsx)
            } else if let Ok(xlsb) = Xlsb::new(file()?) {
                Sheets::Xlsb(xlsb)
            } else if let Ok(ods) = Ods::new(file()?) {
                Sheets::Ods(ods)
            } else {
                anyhow::bail!("not a workbook")
            }
        },
    })
}

fn read_blocking<RS: Read + Seek>(
    mut workbook: Sheets<RS>,
    mut emitter: SourceEmitter,
) -> anyhow::Result<SourceEmitter> {
    let names = workbook.sheet_names();
    for (index, name) in names.iter().enumerate() {
        let number = ViewNumber(u32::try_from(index + 1)?);
        let mut view = emitter.view(number, Some(name))?;
        let mut formulas = formulas(&mut workbook, name);
        let header = view.header();
        let mut table = TableBuilder::new(&mut view, header);
        match &mut workbook {
            // XLSX: true streaming, one cell at a time.
            Sheets::Xlsx(xlsx) => {
                let mut cells = xlsx.worksheet_cells_reader(name)?;
                while let Some(cell) = cells.next_cell()? {
                    let (row, col) = cell.get_position();
                    let value = CellValue::from_data_ref(cell.get_value());
                    put(
                        &mut table,
                        &mut formulas,
                        u64::from(row),
                        col,
                        value,
                    )?;
                    table.view().flush_if_full_blocking()?;
                }
            },
            other => {
                let range = other.worksheet_range(name)?;
                let (row0, col0) = range.start().unwrap_or((0, 0));
                for (r, cells) in range.rows().enumerate() {
                    for (c, data) in cells.iter().enumerate() {
                        put(
                            &mut table,
                            &mut formulas,
                            u64::from(row0) + r as u64,
                            col0 + u32::try_from(c)?,
                            CellValue::from_data(data),
                        )?;
                    }
                    table.view().flush_if_full_blocking()?;
                }
            },
        }
        // Formula cells the value stream never reported (no cached value).
        for ((row, col), f) in std::mem::take(&mut formulas) {
            table.formula_cell(row, col, None, f)?;
            table.view().flush_if_full_blocking()?;
        }
        table.finish_blocking()?;
        view.emit_suggestions_blocking()?;
    }
    emitter.out().flush_blocking()?;
    Ok(emitter)
}

impl CellValue {
    fn from_data(d: &Data) -> Option<Self> {
        Some(match d {
            Data::Empty => return None,
            Data::String(s) => Self::Text(s.clone()),
            Data::Int(i) => Self::Integer(*i),
            Data::Float(f) => Self::Double(*f),
            Data::Bool(b) => Self::Boolean(*b),
            Data::DateTime(dt) => Self::excel_date_time(dt),
            Data::DateTimeIso(s) => Self::iso_date_time(s),
            Data::DurationIso(s) => Self::Duration(s.clone()),
            Data::Error(e) => Self::Null { source_text: Some(e.to_string()) },
        })
    }

    fn from_data_ref(d: &DataRef<'_>) -> Option<Self> {
        Some(match d {
            DataRef::Empty => return None,
            DataRef::String(s) => Self::Text(s.clone()),
            DataRef::SharedString(s) => Self::Text((*s).to_owned()),
            DataRef::Int(i) => Self::Integer(*i),
            DataRef::Float(f) => Self::Double(*f),
            DataRef::Bool(b) => Self::Boolean(*b),
            DataRef::DateTime(dt) => Self::excel_date_time(dt),
            DataRef::DateTimeIso(s) => Self::iso_date_time(s),
            DataRef::DurationIso(s) => Self::Duration(s.clone()),
            DataRef::Error(e) => {
                Self::Null { source_text: Some(e.to_string()) }
            },
        })
    }

    fn excel_date_time(dt: &calamine::ExcelDateTime) -> Self {
        if dt.is_duration() {
            // Excel durations are fractional days; keep the serial number.
            return Self::Double(dt.as_f64());
        }
        // calamine counts whole milliseconds; its value crosses to the
        // cell model as that count, not as a date type.
        dt.as_datetime()
            .map(|wall_clock| wall_clock.and_utc().timestamp_millis())
            .and_then(|millis| SinceEpoch::ticks(millis, 1_000).date_time())
            .map_or_else(|| Self::Double(dt.as_f64()), Self::DateTime)
    }

    fn iso_date_time(s: &str) -> Self {
        Written::new(s)
            .spaced_date_time()
            .map_or_else(|| Self::Text(s.to_owned()), Self::DateTime)
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        calamine::{ExcelDateTime, ExcelDateTimeType},
    };

    /// The literal lexical form of a typed value; `None` when it stays text.
    fn lexical(cell: CellValue) -> Option<String> {
        match cell {
            CellValue::Text(_) => None,
            c => Some(c.literal().unwrap().lexical().to_owned()),
        }
    }

    #[test]
    fn iso_date_time_lexical_forms_and_leniency_are_pinned() {
        let cases: &[(&str, Option<&str>)] = &[
            ("2026-12-07T09:30:00", Some("2026-12-07T09:30:00")),
            (
                "2026-12-07T09:30:00.5",
                Some("2026-12-07T09:30:00.500"),
            ),
            (
                "2026-12-07T09:30:00.000250",
                Some("2026-12-07T09:30:00.000250"),
            ),
            (
                "2026-12-07T09:30:00 ",
                Some("2026-12-07T09:30:00"),
            ),
            (
                "2026-12-07 T09:30:00",
                Some("2026-12-07T09:30:00"),
            ),
            (
                " 2026 - 12 - 07 T 09 : 30 : 00",
                Some("2026-12-07T09:30:00"),
            ),
            ("2026-1-2T3:4:5", Some("2026-01-02T03:04:05")),
            (
                "-0044-03-15T12:00:00",
                Some("-0044-03-15T12:00:00"),
            ),
            ("2026-12-07 09:30:00", None),
            ("2026-12-07t09:30:00", None),
            ("2026-12-07T09:30:00Z", None),
            ("2026-12-07T09:30:00+01:00", None),
            ("2026-12-07T09:30:00. 5", None),
            ("2026-12-07T09:30:00.5 x", None),
            ("2026-12-07T09:30", None),
            ("2026-12-07T24:00:00", None),
            ("2026-02-30T00:00:00", None),
            ("2026-12-07", None),
        ];
        for (text, expected) in cases {
            assert_eq!(
                lexical(CellValue::iso_date_time(text)).as_deref(),
                *expected,
                "{text:?}"
            );
        }
    }

    #[test]
    fn excel_serial_date_times_have_pinned_lexical_forms() {
        let cases: &[(f64, bool, &str)] = &[
            (46_363.0, false, "2026-12-07T00:00:00"),
            (
                46_363.395_833_333_336,
                false,
                "2026-12-07T09:30:00",
            ),
            (
                46_363.999_999_99,
                false,
                "2026-12-07T23:59:59.999",
            ),
            (46_363.000_011_6, false, "2026-12-07T00:00:01.002"),
            (61.0, false, "1900-03-01T00:00:00"),
            (60.0, false, "1900-02-28T00:00:00"),
            (59.0, false, "1900-02-28T00:00:00"),
            (1.0, false, "1900-01-01T00:00:00"),
            (0.5, false, "1899-12-31T12:00:00"),
            (0.0, true, "1904-01-01T00:00:00"),
            (44_901.25, true, "2026-12-07T06:00:00"),
            (2_958_465.0, false, "9999-12-31T00:00:00"),
        ];
        for (serial, is_1904, expected) in cases {
            let dt = ExcelDateTime::new(
                *serial,
                ExcelDateTimeType::DateTime,
                *is_1904,
            );
            assert_eq!(
                lexical(CellValue::excel_date_time(&dt)).as_deref(),
                Some(*expected),
                "{serial}"
            );
        }
    }

    #[test]
    fn excel_durations_keep_the_serial_number() {
        let dt = ExcelDateTime::new(1.5, ExcelDateTimeType::TimeDelta, false);
        assert_eq!(
            CellValue::excel_date_time(&dt),
            CellValue::Double(1.5)
        );
    }

    /// A leap second is not a date-time the cell model can hold.
    #[test]
    fn leap_seconds_stay_text() {
        assert_eq!(
            lexical(CellValue::iso_date_time("2016-12-31T23:59:60")),
            None
        );
    }

    /// An extension in capitals is as good, whatever the format inside.
    #[tokio::test]
    async fn the_format_is_found_for_any_spelling_of_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("BOOK.XLS");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        workbook.add_worksheet().write_string(0, 0, "a").unwrap();
        let bytes = workbook.save_to_buffer().unwrap();
        async_fs_io::write_bytes(&path, &bytes).await.unwrap();
        let found = with_blocking_fs(move |fs| {
            anyhow::Ok(matches!(open_file(fs, &path)?, Sheets::Xlsx(_)))
        });
        assert!(found.await.unwrap());
        let missing = dir.path().join("gone.xlsx");
        let error =
            with_blocking_fs(move |fs| open_file(fs, &missing).map(|_| ()))
                .await
                .unwrap_err();
        assert!(error.to_string().contains("gone.xlsx"), "{error}");
    }
}
