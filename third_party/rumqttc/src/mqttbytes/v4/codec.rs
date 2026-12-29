use bytes::{Buf, BytesMut};
use tokio_util::codec::{Decoder, Encoder};

use super::super::{parse_fixed_header, FixedHeader};
use super::{Error, Packet, Publish};

/// MQTT v4 codec
#[derive(Debug, Clone)]
pub struct Codec {
    /// Maximum packet size allowed by client
    pub max_incoming_size: usize,
    /// Maximum packet size allowed by broker
    pub max_outgoing_size: usize,
    /// Heptgon patch: bytes of an oversized publish that are still to come and are thrown away
    pub skip: usize,
}

/// Heptgon patch: longest variable header of a publish: a topic, its length and a packet id.
const MAX_PUBLISH_HEADER: usize = 2 + u16::MAX as usize + 2;

impl Codec {
    /// Heptgon patch: reads a publish that is larger than the limit, cut to a payload that is
    /// still larger than the limit, so that the receiver can tell. MQTT 3.1.1 cannot announce a
    /// limit, and an error here would end the connection again and again for a retained message.
    fn read_cut(&mut self, src: &mut BytesMut) -> Result<Option<Packet>, Error> {
        let header = parse_fixed_header(src.iter())?;
        let kept = header
            .remaining_len
            .min(self.max_incoming_size + 1 + MAX_PUBLISH_HEADER);
        let end = header.fixed_header_len + kept;
        if src.len() < end {
            src.reserve(end - src.len());
            return Ok(None);
        }
        self.skip = header.remaining_len - kept;
        let frame = src.split_to(end).freeze();
        let header = FixedHeader::new(header.byte1, header.fixed_header_len - 1, kept);
        Publish::read(header, frame).map(|p| Some(Packet::Publish(p)))
    }
}

impl Decoder for Codec {
    type Item = Packet;
    type Error = Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if self.skip > 0 {
            let gone = self.skip.min(src.len());
            src.advance(gone);
            self.skip -= gone;
            if self.skip > 0 {
                return Ok(None);
            }
        }
        match Packet::read(src, self.max_incoming_size) {
            Err(Error::PayloadSizeLimitExceeded(_)) if src[0] >> 4 == 3 => self.read_cut(src),
            Ok(packet) => Ok(Some(packet)),
            Err(Error::InsufficientBytes(b)) => {
                // Get more packets to construct the incomplete packet
                src.reserve(b);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

impl Encoder<Packet> for Codec {
    type Error = Error;

    fn encode(&mut self, item: Packet, dst: &mut BytesMut) -> Result<(), Self::Error> {
        item.write(dst, self.max_outgoing_size)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bytes::BytesMut;
    use tokio_util::codec::Encoder;

    use super::Codec;
    use crate::{mqttbytes::Error, Packet, Publish, QoS};

    #[test]
    fn outgoing_max_packet_size_check() {
        let mut buf = BytesMut::new();
        let mut codec = Codec {
            max_incoming_size: 100,
            max_outgoing_size: 200,
            skip: 0,
        };

        let mut small_publish = Publish::new("hello/world", QoS::AtLeastOnce, vec![1; 100]);
        small_publish.pkid = 1;
        codec
            .encode(Packet::Publish(small_publish), &mut buf)
            .unwrap();

        let large_publish = Publish::new("hello/world", QoS::AtLeastOnce, vec![1; 265]);
        match codec.encode(Packet::Publish(large_publish), &mut buf) {
            Err(Error::OutgoingPacketTooLarge {
                pkt_size: 281,
                max: 200,
            }) => {}
            _ => unreachable!(),
        }
    }
}
