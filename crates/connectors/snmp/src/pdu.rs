//! SNMP PDUs. The only request that can be built is `GetRequest`; there is no builder for
//! `SetRequest` or any other (FR-M07).

use heptgon_core::value::{DataType, Value};

use crate::ber;

const GET: u8 = 0xA0;
pub(crate) const RESPONSE: u8 = 0xA2;
pub(crate) const REPORT: u8 = 0xA8;

/// A `GetRequest` for the encoded object identifiers.
pub(crate) fn get(request_id: i32, oids: &[&[u8]]) -> Vec<u8> {
    let binds: Vec<Vec<u8>> = oids
        .iter()
        .map(|o| ber::seq(&[ber::tlv(ber::OID, o), ber::tlv(ber::NULL, &[])]))
        .collect();
    ber::tlv(
        GET,
        &[
            ber::int(i64::from(request_id)),
            ber::int(0),
            ber::int(0),
            ber::seq(&binds),
        ]
        .concat(),
    )
}

/// A response or report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pdu {
    pub(crate) kind: u8,
    pub(crate) request_id: i64,
    pub(crate) error_status: i64,
    /// Encoded object identifier, value tag, value.
    pub(crate) binds: Vec<(Vec<u8>, u8, Vec<u8>)>,
}

pub(crate) fn parse(mut data: &[u8]) -> Option<Pdu> {
    let (kind, mut body) = ber::take(&mut data)?;
    let request_id = ber::take_int(&mut body)?;
    let error_status = ber::take_int(&mut body)?;
    ber::take_int(&mut body)?;
    let mut list = ber::expect(&mut body, ber::SEQUENCE)?;
    let mut binds = Vec::new();
    while !list.is_empty() {
        let mut bind = ber::expect(&mut list, ber::SEQUENCE)?;
        let oid = ber::expect(&mut bind, ber::OID)?.to_vec();
        let (tag, value) = ber::take(&mut bind)?;
        binds.push((oid, tag, value.to_vec()));
    }
    Some(Pdu {
        kind,
        request_id,
        error_status,
        binds,
    })
}

/// Counter32, Gauge32, `TimeTicks`.
const UNSIGNED32: [u8; 3] = [0x41, 0x42, 0x43];
const COUNTER64: u8 = 0x46;

/// Turns a value into the declared type; `None` when they do not fit.
pub(crate) fn decode(tag: u8, content: &[u8], ty: &DataType) -> Option<Value> {
    let number = || match tag {
        ber::INTEGER => ber::signed(content).map(i128::from),
        t if UNSIGNED32.contains(&t) || t == COUNTER64 => ber::unsigned(content).map(i128::from),
        _ => None,
    };
    Some(match ty {
        // TruthValue: true(1), false(2).
        DataType::Bool => Value::Bool(match (tag, ber::signed(content)?) {
            (ber::INTEGER, 1) => true,
            (ber::INTEGER, 2) => false,
            _ => return None,
        }),
        DataType::Int32 => Value::I32(i32::try_from(number()?).ok()?),
        DataType::Int64 => Value::I64(i64::try_from(number()?).ok()?),
        DataType::UInt32 => Value::U32(u32::try_from(number()?).ok()?),
        DataType::UInt64 => Value::U64(u64::try_from(number()?).ok()?),
        DataType::String => Value::String(match tag {
            ber::OCTETS => std::str::from_utf8(content).ok()?.to_owned(),
            ber::OID => ber::oid_text(content)?,
            _ => return None,
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_fit_their_types() {
        assert_eq!(
            decode(0x41, &[0, 0xFF, 0xFF, 0xFF, 0xFF], &DataType::UInt32),
            Some(Value::U32(u32::MAX))
        );
        assert_eq!(decode(2, &[0xFF], &DataType::UInt32), None);
        // Counter64, which the net-snmp test agent cannot be made to serve.
        assert_eq!(
            decode(0x46, &[1, 0, 0, 0, 0], &DataType::UInt64),
            Some(Value::U64(1 << 32))
        );
        assert_eq!(decode(2, &[2], &DataType::Bool), Some(Value::Bool(false)));
        assert_eq!(decode(0x80, &[], &DataType::Int32), None);
        assert_eq!(decode(4, &[0xFF], &DataType::String), None);
    }
}
