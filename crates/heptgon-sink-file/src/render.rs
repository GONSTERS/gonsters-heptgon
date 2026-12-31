//! The lines of the spool, and the two file formats made from them.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, BufWriter, Write as _};
use std::path::Path;
use std::sync::Arc;

use heptgon_core::time::UtcTime;
use heptgon_sink_json::row::{Row, RowValue};
use parquet::basic::Compression;
use parquet::data_type::{BoolType, ByteArray, ByteArrayType, DataType, DoubleType, Int64Type};
use parquet::errors::ParquetError;
use parquet::file::properties::WriterProperties;
use parquet::file::writer::{SerializedFileWriter, SerializedRowGroupWriter};
use parquet::schema::parser::parse_message_type;
use serde::{Deserialize, Serialize};

/// Rows in one Parquet row group, so that a large file is not held in memory at once.
const ROW_GROUP: usize = 50_000;

const SCHEMA: &str = "message sample {
  required int64 time (TIMESTAMP(MILLIS,true));
  required binary asset (UTF8);
  required binary point (UTF8);
  optional double value;
  optional boolean value_bool;
  optional binary value_text (UTF8);
  required binary quality (UTF8);
  required int64 seq;
  required binary epoch (UTF8);
}";

/// One sample as a line of the spool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Line {
    t: i64,
    a: String,
    p: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    b: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s: Option<String>,
    q: String,
    n: i64,
    e: String,
}

impl From<Row> for Line {
    fn from(r: Row) -> Self {
        let (v, b, s) = match r.value {
            RowValue::Number(n) => (Some(n), None, None),
            RowValue::Bool(b) => (None, Some(b), None),
            RowValue::Text(s) => (None, None, Some(s)),
            RowValue::Null => (None, None, None),
        };
        Self {
            t: r.ts_ms,
            a: r.asset,
            p: r.point,
            v,
            b,
            s,
            q: r.quality,
            n: r.seq,
            e: r.epoch,
        }
    }
}

/// The lines of a spool file. A line cut off by a crash was never acknowledged and is left out.
fn lines(path: &Path) -> io::Result<impl Iterator<Item = io::Result<Line>>> {
    Ok(BufReader::new(File::open(path)?)
        .lines()
        .filter_map(|line| match line {
            Ok(text) => serde_json::from_str(&text).ok().map(Ok),
            Err(e) => Some(Err(e)),
        }))
}

/// A field of a CSV line, quoted when it has to be.
fn field(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\"")).into()
    } else {
        text.into()
    }
}

/// A text from a device that a spreadsheet would run as a formula gets a `'` in front.
fn inert(text: &str) -> std::borrow::Cow<'_, str> {
    if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}").into()
    } else {
        text.into()
    }
}

pub(crate) fn csv(spool: &Path, to: &Path) -> io::Result<()> {
    let mut out = BufWriter::new(File::create(to)?);
    out.write_all(b"time,asset,point,value,value_bool,value_text,quality,seq,epoch\n")?;
    for line in lines(spool)? {
        let l = line?;
        let time = UtcTime::from_unix_nanos(i128::from(l.t) * 1_000_000)
            .map_err(|_| io::Error::other("a time out of range"))?;
        writeln!(
            out,
            "{},{},{},{},{},{},{},{},{}",
            time.to_rfc3339_millis(),
            field(&l.a),
            field(&l.p),
            l.v.map(|v| v.to_string()).unwrap_or_default(),
            l.b.map(|b| b.to_string()).unwrap_or_default(),
            field(&inert(l.s.as_deref().unwrap_or_default())),
            field(&l.q),
            l.n,
            field(&l.e),
        )?;
    }
    out.into_inner()?.sync_all()
}

fn column<T: DataType>(
    group: &mut SerializedRowGroupWriter<'_, File>,
    values: &[T::T],
    present: Option<&[i16]>,
) -> Result<(), ParquetError> {
    let Some(mut column) = group.next_column()? else {
        return Err(ParquetError::General("a column too many".into()));
    };
    column.typed::<T>().write_batch(values, present, None)?;
    column.close()
}

/// The values that are there, and for each row whether it has one.
fn optional<T>(rows: &[Line], get: impl Fn(&Line) -> Option<T>) -> (Vec<T>, Vec<i16>) {
    let mut present = Vec::with_capacity(rows.len());
    let values = rows
        .iter()
        .filter_map(|row| {
            let value = get(row);
            present.push(i16::from(value.is_some()));
            value
        })
        .collect();
    (values, present)
}

fn text(rows: &[Line], get: impl Fn(&Line) -> &str) -> Vec<ByteArray> {
    rows.iter().map(|r| ByteArray::from(get(r))).collect()
}

fn group(writer: &mut SerializedFileWriter<File>, rows: &[Line]) -> Result<(), ParquetError> {
    let mut group = writer.next_row_group()?;
    let times: Vec<i64> = rows.iter().map(|r| r.t).collect();
    column::<Int64Type>(&mut group, &times, None)?;
    column::<ByteArrayType>(&mut group, &text(rows, |r| &r.a), None)?;
    column::<ByteArrayType>(&mut group, &text(rows, |r| &r.p), None)?;
    let (values, present) = optional(rows, |r| r.v);
    column::<DoubleType>(&mut group, &values, Some(&present))?;
    let (values, present) = optional(rows, |r| r.b);
    column::<BoolType>(&mut group, &values, Some(&present))?;
    let (values, present) = optional(rows, |r| r.s.as_deref().map(ByteArray::from));
    column::<ByteArrayType>(&mut group, &values, Some(&present))?;
    column::<ByteArrayType>(&mut group, &text(rows, |r| &r.q), None)?;
    let seqs: Vec<i64> = rows.iter().map(|r| r.n).collect();
    column::<Int64Type>(&mut group, &seqs, None)?;
    column::<ByteArrayType>(&mut group, &text(rows, |r| &r.e), None)?;
    group.close().map(drop)
}

pub(crate) fn parquet(spool: &Path, to: &Path) -> io::Result<()> {
    let other = |e: ParquetError| io::Error::other(e.to_string());
    let schema = Arc::new(parse_message_type(SCHEMA).map_err(other)?);
    let properties = Arc::new(
        WriterProperties::builder()
            .set_compression(Compression::SNAPPY)
            .build(),
    );
    let mut writer =
        SerializedFileWriter::new(File::create(to)?, schema, properties).map_err(other)?;
    let mut rows = Vec::new();
    for line in lines(spool)? {
        rows.push(line?);
        if rows.len() == ROW_GROUP {
            group(&mut writer, &rows).map_err(other)?;
            rows.clear();
        }
    }
    if !rows.is_empty() {
        group(&mut writer, &rows).map_err(other)?;
    }
    writer.into_inner().map_err(other)?.sync_all()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use parquet::file::reader::{FileReader as _, SerializedFileReader};
    use parquet::record::Field;

    use super::*;

    fn spool(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("hg-render-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spool");
        let row = |value| {
            serde_json::to_string(&Line::from(Row {
                ts_ms: 1_765_526_400_250,
                asset: "e/s".into(),
                point: "p".into(),
                value,
                quality: "good".into(),
                seq: 7,
                epoch: "ab".into(),
            }))
            .unwrap()
        };
        let text = format!(
            "{}\n{}\n{}\n{{\"t\":1,\"a",
            row(RowValue::Number(2.5)),
            row(RowValue::Text("=1+1,\"x\"".into())),
            row(RowValue::Null),
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn csv_quotes_text_and_disarms_formulas_and_leaves_out_a_cut_line() {
        let from = spool("csv");
        let to = from.with_extension("csv");
        csv(&from, &to).unwrap();
        let at = "2025-12-12T08:00:00.250Z,e/s,p";
        assert_eq!(
            std::fs::read_to_string(&to).unwrap(),
            format!(
                "time,asset,point,value,value_bool,value_text,quality,seq,epoch\n\
                 {at},2.5,,,good,7,ab\n\
                 {at},,,\"'=1+1,\"\"x\"\"\",good,7,ab\n\
                 {at},,,,good,7,ab\n"
            )
        );
    }

    #[test]
    fn parquet_holds_every_row_with_its_value_as_it_was() {
        let from = spool("parquet");
        let to = from.with_extension("parquet");
        parquet(&from, &to).unwrap();
        let reader = SerializedFileReader::new(File::open(&to).unwrap()).unwrap();
        let rows: Vec<_> = reader
            .get_row_iter(None)
            .unwrap()
            .map(|row| {
                let columns: Vec<Field> = row
                    .unwrap()
                    .get_column_iter()
                    .map(|(_, field)| field.clone())
                    .collect();
                (columns[0].clone(), columns[3].clone(), columns[5].clone())
            })
            .collect();
        let at = Field::TimestampMillis(1_765_526_400_250);
        assert_eq!(
            rows,
            [
                (at.clone(), Field::Double(2.5), Field::Null),
                (at.clone(), Field::Null, Field::Str("=1+1,\"x\"".into())),
                (at, Field::Null, Field::Null),
            ]
        );
    }
}
