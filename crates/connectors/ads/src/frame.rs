//! AMS/TCP and the ADS requests this connector sends.
//!
//! Only five requests can be built: "symbol information by name" and "sum read", as the ADS
//! command `ReadWrite` with a fixed read-only index group (`0xF009`, `0xF080`), and for a browse
//! the two symbol uploads, as the command `Read` (`0xF00C`, `0xF00B`). "Read device information" asks the runtime what it is. There is no builder for the
//! Write command, for any other index group or for Write Control (FR-M07).

use heptgon_connector_sdk::Identity;
use heptgon_core::value::{DataType, Value};

/// ADS command `ReadDeviceInfo`.
pub(crate) const READ_DEVICE_INFO: u16 = 1;
/// ADS command `ReadWrite`.
pub(crate) const READ_WRITE: u16 = 9;
/// ADS command `Read`.
pub(crate) const READ: u16 = 2;
/// Index group: how many symbols there are and how long their list is.
pub(crate) const UPLOAD_INFO: u32 = 0xF00C;
/// Index group: the list of all symbols.
pub(crate) const UPLOAD: u32 = 0xF00B;
/// Largest symbol list accepted.
pub(crate) const MAX_UPLOAD: usize = 4 * 1024 * 1024;
/// Index group: symbol information by name.
const SYMBOL_INFO_BY_NAME: u32 = 0xF009;
/// Index group: read several values at once.
const SUM_READ: u32 = 0xF080;
/// AMS/TCP header plus AMS header.
pub(crate) const HEADER: usize = 6 + 32;
/// Largest data accepted after the AMS header.
pub(crate) const MAX_DATA: usize = 64 * 1024;

/// AMS net id and port of the two ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) target: [u8; 6],
    pub(crate) target_port: u16,
    pub(crate) source: [u8; 6],
    pub(crate) source_port: u16,
}

/// Where a symbol lives, as the PLC reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Symbol {
    pub(crate) group: u32,
    pub(crate) offset: u32,
    pub(crate) size: u32,
    pub(crate) kind: u32,
}

/// Why a response was not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// ADS error code. The connection is still good.
    Ads(u32),
    /// Not a valid response.
    Malformed(String),
}

fn bad(m: &str) -> FrameError {
    FrameError::Malformed(m.into())
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, FrameError> {
    data.get(at..)
        .and_then(|d| d.first_chunk::<4>())
        .map(|b| u32::from_le_bytes(*b))
        .ok_or_else(|| bad("short data"))
}

fn request(route: Route, invoke: u32, command: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + data.len());
    out.extend([0, 0]);
    out.extend(u32::try_from(32 + data.len()).unwrap_or(0).to_le_bytes());
    out.extend(route.target);
    out.extend(route.target_port.to_le_bytes());
    out.extend(route.source);
    out.extend(route.source_port.to_le_bytes());
    out.extend(command.to_le_bytes());
    out.extend(4u16.to_le_bytes()); // state: ADS command, request
    out.extend(u32::try_from(data.len()).unwrap_or(0).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(invoke.to_le_bytes());
    out.extend(data);
    out
}

fn read_write(
    route: Route,
    invoke: u32,
    group: u32,
    offset: u32,
    read: u32,
    write: &[u8],
) -> Vec<u8> {
    let mut data = Vec::with_capacity(16 + write.len());
    data.extend(group.to_le_bytes());
    data.extend(offset.to_le_bytes());
    data.extend(read.to_le_bytes());
    data.extend(u32::try_from(write.len()).unwrap_or(0).to_le_bytes());
    data.extend(write);
    request(route, invoke, READ_WRITE, &data)
}

/// Reads one of the two symbol uploads: [`UPLOAD_INFO`] or [`UPLOAD`].
pub(crate) fn upload(route: Route, invoke: u32, group: u32, length: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity(12);
    data.extend(group.to_le_bytes());
    data.extend(0u32.to_le_bytes());
    data.extend(length.to_le_bytes());
    request(route, invoke, READ, &data)
}

/// Asks where the symbol `name` lives and what type it is.
pub(crate) fn symbol_info(route: Route, invoke: u32, name: &str) -> Vec<u8> {
    let mut write = name.as_bytes().to_vec();
    write.push(0);
    read_write(route, invoke, SYMBOL_INFO_BY_NAME, 0, 1024, &write)
}

/// Reads all `symbols` in one request.
pub(crate) fn sum_read(route: Route, invoke: u32, symbols: &[Symbol]) -> Vec<u8> {
    let mut items = Vec::with_capacity(12 * symbols.len());
    let mut read = 0u32;
    for s in symbols {
        items.extend(s.group.to_le_bytes());
        items.extend(s.offset.to_le_bytes());
        items.extend(s.size.to_le_bytes());
        read = read.saturating_add(4 + s.size);
    }
    let count = u32::try_from(symbols.len()).unwrap_or(0);
    read_write(route, invoke, SUM_READ, count, read, &items)
}

/// Asks the runtime for its name and version.
pub(crate) fn device_info(route: Route, invoke: u32) -> Vec<u8> {
    request(route, invoke, READ_DEVICE_INFO, &[])
}

/// The answer to [`device_info`]: result, version and a name of 16 bytes.
pub(crate) fn parse_device_info(head: &[u8; HEADER], data: &[u8]) -> Result<Identity, FrameError> {
    let ams = u32_at(head, 30)?;
    if ams != 0 {
        return Err(FrameError::Ads(ams));
    }
    let code = u32_at(data, 0)?;
    if code != 0 {
        return Err(FrameError::Ads(code));
    }
    let Some(body) = data.get(4..).and_then(|d| d.first_chunk::<20>()) else {
        return Err(bad("short device information"));
    };
    let name = body[4..].split(|b| *b == 0).next().unwrap_or_default();
    let build = u16::from_le_bytes([body[2], body[3]]);
    Ok(Identity {
        vendor: Some("Beckhoff".to_owned()),
        model: Identity::text(name),
        firmware: Some(format!("{}.{}.{build}", body[0], body[1])),
        ..Identity::default()
    })
}

/// Checks the two headers and returns how much data follows.
pub(crate) fn header(
    head: &[u8; HEADER],
    invoke: u32,
    command: u16,
    most: usize,
) -> Result<usize, FrameError> {
    let u16_at = |i: usize| u16::from_le_bytes([head[i], head[i + 1]]);
    let data = usize::try_from(u32_at(head, 26)?).map_err(|_| bad("length"))?;
    if head[..2] != [0, 0]
        || data > most
        || usize::try_from(u32_at(head, 2)?).ok() != Some(32 + data)
    {
        return Err(bad("not an AMS/TCP message"));
    }
    if u16_at(22) != command || u16_at(24) & 1 != 1 || u32_at(head, 34)? != invoke {
        return Err(bad("answer to another request"));
    }
    Ok(data)
}

/// The payload of a `ReadWrite` answer. `ams` is the error code of the AMS header.
pub(crate) fn result(head: &[u8; HEADER], data: &[u8]) -> Result<Vec<u8>, FrameError> {
    let ams = u32_at(head, 30)?;
    if ams != 0 {
        return Err(FrameError::Ads(ams));
    }
    let code = u32_at(data, 0)?;
    if code != 0 {
        return Err(FrameError::Ads(code));
    }
    let len = usize::try_from(u32_at(data, 4)?).map_err(|_| bad("length"))?;
    data.get(8..)
        .and_then(|d| d.get(..len))
        .map(<[u8]>::to_vec)
        .ok_or_else(|| bad("short data"))
}

/// Parses a symbol entry.
pub(crate) fn parse_symbol(payload: &[u8]) -> Result<Symbol, FrameError> {
    Ok(Symbol {
        group: u32_at(payload, 4)?,
        offset: u32_at(payload, 8)?,
        size: u32_at(payload, 12)?,
        kind: u32_at(payload, 16)?,
    })
}

/// Parses a sum read answer: per symbol the bytes, or the error code.
pub(crate) fn parse_sum<'a>(
    payload: &'a [u8],
    symbols: &[Symbol],
) -> Result<Vec<Result<&'a [u8], u32>>, FrameError> {
    let mut at = 4 * symbols.len();
    symbols
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let code = u32_at(payload, 4 * i)?;
            let size = usize::try_from(s.size).map_err(|_| bad("size"))?;
            let bytes = payload
                .get(at..)
                .and_then(|d| d.get(..size))
                .ok_or_else(|| bad("short sum read"))?;
            at += size;
            Ok(if code == 0 { Ok(bytes) } else { Err(code) })
        })
        .collect()
}

/// ADS type ids.
const BOOL: u32 = 33;
const SINT: u32 = 16;
const INT: u32 = 2;
const DINT: u32 = 3;
const LINT: u32 = 20;
const USINT: u32 = 17;
const UINT: u32 = 18;
const UDINT: u32 = 19;
const ULINT: u32 = 21;
const REAL: u32 = 4;
const LREAL: u32 = 5;
const STRING: u32 = 30;

/// Turns the bytes of a symbol into a value of exactly the declared type.
pub(crate) fn decode(kind: u32, ty: &DataType, data: &[u8]) -> Option<Value> {
    Some(match (ty, kind) {
        (DataType::Bool, BOOL) => Value::Bool(*data.first()? != 0),
        (DataType::Int8, SINT) => Value::I8(i8::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt8, USINT) => Value::U8(*data.first()?),
        (DataType::Int16, INT) => Value::I16(i16::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt16, UINT) => Value::U16(u16::from_le_bytes(*data.first_chunk()?)),
        (DataType::Int32, DINT) => Value::I32(i32::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt32, UDINT) => Value::U32(u32::from_le_bytes(*data.first_chunk()?)),
        (DataType::Int64, LINT) => Value::I64(i64::from_le_bytes(*data.first_chunk()?)),
        (DataType::UInt64, ULINT) => Value::U64(u64::from_le_bytes(*data.first_chunk()?)),
        (DataType::Float32, REAL) => Value::F32(f32::from_le_bytes(*data.first_chunk()?)),
        (DataType::Float64, LREAL) => Value::F64(f64::from_le_bytes(*data.first_chunk()?)),
        (DataType::String, STRING) => {
            let text: Vec<u8> = data.iter().copied().take_while(|b| *b != 0).collect();
            Value::String(String::from_utf8(text).ok()?)
        }
        _ => return None,
    })
}

/// One symbol of the upload: name, size in bytes and ADS type.
pub(crate) struct Listed {
    pub(crate) name: String,
    pub(crate) size: u32,
    pub(crate) kind: u32,
}

/// Parses the symbol list: entries of a length, the fields of [`Symbol`] and the name.
pub(crate) fn parse_upload(mut data: &[u8]) -> Result<Vec<Listed>, FrameError> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let len = usize::try_from(u32_at(data, 0)?).map_err(|_| bad("length"))?;
        let entry = data.get(..len).ok_or_else(|| bad("short symbol list"))?;
        let name_len = entry
            .get(24..26)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
            .ok_or_else(|| bad("short symbol"))?;
        let name = entry
            .get(30..30 + name_len)
            .ok_or_else(|| bad("short symbol name"))?;
        out.push(Listed {
            name: String::from_utf8_lossy(name).into_owned(),
            size: u32_at(entry, 12)?,
            kind: u32_at(entry, 16)?,
        });
        data = &data[len..];
    }
    Ok(out)
}

/// The point type that holds an ADS type, if there is one.
pub(crate) fn point_type(kind: u32) -> Option<DataType> {
    Some(match kind {
        BOOL => DataType::Bool,
        SINT => DataType::Int8,
        USINT => DataType::UInt8,
        INT => DataType::Int16,
        UINT => DataType::UInt16,
        DINT => DataType::Int32,
        UDINT => DataType::UInt32,
        LINT => DataType::Int64,
        ULINT => DataType::UInt64,
        REAL => DataType::Float32,
        LREAL => DataType::Float64,
        STRING => DataType::String,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ROUTE: Route = Route {
        target: [5, 1, 2, 3, 1, 1],
        target_port: 851,
        source: [10, 0, 0, 2, 1, 1],
        source_port: 32905,
    };

    #[test]
    fn requests_carry_only_the_read_index_groups() {
        let s = Symbol {
            group: 0x4040,
            offset: 8,
            size: 2,
            kind: INT,
        };
        for (request, group) in [
            (symbol_info(ROUTE, 1, "MAIN.x"), 0xF009u32),
            (sum_read(ROUTE, 1, &[s]), 0xF080),
        ] {
            assert_eq!(&request[22..24], &[9, 0]);
            assert_eq!(&request[38..42], group.to_le_bytes());
        }
    }

    #[test]
    fn sum_answers_and_errors_parse() {
        let s = Symbol {
            group: 1,
            offset: 0,
            size: 2,
            kind: INT,
        };
        let mut payload = vec![0, 0, 0, 0, 0x10, 0x07, 0, 0];
        payload.extend([5, 0, 0, 0]);
        let r = parse_sum(&payload, &[s, s]);
        assert_eq!(r, Ok(vec![Ok(&[5, 0][..]), Err(0x710)]));
        assert!(parse_sum(&payload[..9], &[s, s]).is_err());
        assert_eq!(decode(INT, &DataType::Int16, &[5, 0]), Some(Value::I16(5)));
        assert_eq!(decode(INT, &DataType::Int32, &[5, 0]), None);
        assert_eq!(decode(REAL, &DataType::Float32, &[0, 0]), None);
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(
            head in proptest::collection::vec(any::<u8>(), HEADER),
            data in proptest::collection::vec(any::<u8>(), 0..64),
            size in 0u32..16,
        ) {
            let mut h = [0u8; HEADER];
            h.copy_from_slice(&head);
            let _ = header(&h, 1, READ_WRITE, MAX_DATA);
            let _ = result(&h, &data);
            let _ = parse_symbol(&data);
            let _ = parse_sum(&data, &[Symbol { group: 0, offset: 0, size, kind: 0 }; 3]);
        }
    }
}
