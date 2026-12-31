//! Opening the file without leaving its directory, and reading a bounded part of it.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path};

use heptgon_connector_sdk::ConnectorError;
use heptgon_connector_sdk::limits::{MAX_JSON_VALUES, json_within};
use heptgon_core::time::UtcTime;
use rustix::fs::{CWD, Mode, OFlags, openat};

use crate::values::{Format, fields};

/// Largest JSON file, and the largest part of a CSV file that is read at each end.
const MAX_JSON: u64 = 1024 * 1024;
const MAX_END: u64 = 64 * 1024;

pub(crate) enum Content {
    Json(serde_json::Value),
    /// Column names and the values of the last complete line.
    Csv(Vec<(String, String)>),
}

/// True for a relative path of plain names, such as `line1/values.csv`.
#[must_use]
pub fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn gone(what: &str) -> ConnectorError {
    ConnectorError::Connect(what.into())
}

fn open(root: &Path, name: &str) -> Result<(File, std::fs::Metadata), ConnectorError> {
    let root = root
        .canonicalize()
        .map_err(|_| gone("the ingest directory does not exist"))?;
    let path = root
        .join(name)
        .canonicalize()
        .map_err(|_| gone("the file does not exist"))?;
    if !path.starts_with(&root) {
        return Err(gone("the file leads out of the ingest directory"));
    }
    // From the open root, one name at a time and never through a link: a directory that is
    // exchanged for one after the check above leads nowhere. NONBLOCK: a pipe would wait.
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let step = |at: BorrowedFd<'_>, name: &OsStr| {
        openat(at, name, flags, Mode::empty()).map_err(|_| gone("the file cannot be opened"))
    };
    let mut at = step(CWD, root.as_os_str())?;
    for name in path.strip_prefix(&root).unwrap_or(&path).components() {
        at = step(at.as_fd(), name.as_os_str())?;
    }
    let file = File::from(at);
    let meta = file
        .metadata()
        .map_err(|_| gone("the file cannot be read"))?;
    if !meta.is_file() {
        return Err(gone("not a regular file"));
    }
    Ok((file, meta))
}

fn part(file: &mut File, from: u64, limit: u64) -> Result<Vec<u8>, ConnectorError> {
    let mut out = Vec::new();
    file.seek(SeekFrom::Start(from))
        .and_then(|_| file.take(limit).read_to_end(&mut out))
        .map_err(|_| gone("the file cannot be read"))?;
    Ok(out)
}

fn bad(what: &str) -> ConnectorError {
    ConnectorError::Protocol(what.into())
}

/// The header and the last line that has its line end; a line still being written is left out.
fn csv(file: &mut File, len: u64) -> Result<Content, ConnectorError> {
    let head = part(file, 0, MAX_END)?;
    let tail = part(file, len.saturating_sub(MAX_END), MAX_END)?;
    let end = head
        .iter()
        .position(|b| *b == b'\n')
        .ok_or_else(|| bad("no header line"))?;
    let complete = tail
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(&tail[..0], |i| &tail[..i]);
    let complete = complete.trim_ascii_end();
    let start = match complete.iter().rposition(|b| *b == b'\n') {
        Some(i) => i + 1,
        // Only the header is there, or the line is longer than what was read.
        None => return Err(bad("no complete data line")),
    };
    let text = |b: &[u8]| {
        std::str::from_utf8(b)
            .map(|s| s.trim_end_matches('\r').to_owned())
            .map_err(|_| bad("the file is not UTF-8"))
    };
    let header = text(&head[..end])?;
    let line = text(&complete[start..])?;
    let names = fields(header.trim_start_matches('\u{feff}'));
    let values = fields(&line);
    let (Some(names), Some(values)) = (names, values) else {
        return Err(bad("a line has a quote that is not closed"));
    };
    if names.len() != values.len() {
        return Err(bad("the last line does not have the columns of the header"));
    }
    Ok(Content::Csv(names.into_iter().zip(values).collect()))
}

/// Largest recording that is played back.
const MAX_RECORDING: u64 = 16 * 1024 * 1024;

/// The whole of a recording.
pub(crate) fn recording(root: &Path, name: &str) -> Result<Vec<u8>, ConnectorError> {
    let (mut file, _) = open(root, name)?;
    let text = part(&mut file, 0, MAX_RECORDING + 1)?;
    if text.len() as u64 > MAX_RECORDING {
        return Err(bad("the recording is larger than 16 MiB"));
    }
    Ok(text)
}

pub(crate) fn read(
    root: &Path,
    name: &str,
    format: Format,
) -> Result<(Content, Option<UtcTime>), ConnectorError> {
    let (mut file, meta) = open(root, name)?;
    let modified = i128::from(meta.mtime())
        .checked_mul(1_000_000_000)
        .map(|s| s + i128::from(meta.mtime_nsec()))
        .and_then(|n| i64::try_from(n).ok())
        .and_then(|n| UtcTime::from_unix_nanos(n.into()).ok());
    let content = match format {
        Format::Csv => csv(&mut file, meta.len())?,
        Format::Json => {
            let text = part(&mut file, 0, MAX_JSON + 1)?;
            if text.len() as u64 > MAX_JSON {
                return Err(bad("the file is larger than 1 MiB"));
            }
            if !json_within(&text, MAX_JSON_VALUES) {
                return Err(bad("the file holds too many values"));
            }
            Content::Json(serde_json::from_slice(&text).map_err(|_| bad("the file is not JSON"))?)
        }
    };
    Ok((content, modified))
}
