//! SNMPv3 user-based security: keys (RFC 3414, RFC 7860), AES-128 privacy (RFC 3826) and the
//! message around a PDU. Only authenticated levels exist; MD5 and DES are not offered.

use aes::Aes128;
use aes::cipher::BlockCipherEncrypt;
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::AuthProtocol;
use crate::ber;

/// Bytes hashed to turn a password into a key.
const PASSWORD_STREAM: usize = 1_048_576;
/// Message flags.
pub(crate) const AUTH: u8 = 0x01;
pub(crate) const PRIV: u8 = 0x02;
pub(crate) const REPORTABLE: u8 = 0x04;

impl AuthProtocol {
    /// Length of the truncated MAC on the wire.
    pub(crate) fn mac_len(self) -> usize {
        match self {
            Self::Sha1 => 12,
            Self::Sha256 => 24,
        }
    }
}

fn digest<D: Digest>(password: &[u8], engine: &[u8]) -> Vec<u8> {
    let mut hash = D::new();
    let mut block = [0u8; 64];
    let mut cycle = password.iter().copied().cycle();
    for _ in 0..PASSWORD_STREAM / block.len() {
        for b in &mut block {
            *b = cycle.next().unwrap_or(0);
        }
        hash.update(block);
    }
    let ku = hash.finalize();
    let mut hash = D::new();
    hash.update(&ku);
    hash.update(engine);
    hash.update(&ku);
    hash.finalize().to_vec()
}

/// The key of a password, localised to an engine.
pub(crate) fn localized_key(protocol: AuthProtocol, password: &[u8], engine: &[u8]) -> Vec<u8> {
    match protocol {
        AuthProtocol::Sha1 => digest::<Sha1>(password, engine),
        AuthProtocol::Sha256 => digest::<Sha256>(password, engine),
    }
}

fn mac(protocol: AuthProtocol, key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut out = match protocol {
        AuthProtocol::Sha1 => <Hmac<Sha1> as KeyInit>::new_from_slice(key)
            .map(|mut m| {
                m.update(message);
                m.finalize().into_bytes().to_vec()
            })
            .unwrap_or_default(),
        AuthProtocol::Sha256 => <Hmac<Sha256> as KeyInit>::new_from_slice(key)
            .map(|mut m| {
                m.update(message);
                m.finalize().into_bytes().to_vec()
            })
            .unwrap_or_default(),
    };
    out.truncate(protocol.mac_len());
    out
}

/// AES-128 in cipher feedback mode, in place. `key` and `iv` are 16 bytes.
fn cfb(key: &[u8], iv: [u8; 16], data: &mut [u8], decrypt: bool) {
    let Some(Ok(cipher)) = key.get(..16).map(Aes128::new_from_slice) else {
        data.fill(0);
        return;
    };
    let mut register = iv;
    for chunk in data.chunks_mut(16) {
        let mut stream = register.into();
        cipher.encrypt_block(&mut stream);
        if decrypt {
            register[..chunk.len()].copy_from_slice(chunk);
        }
        for (b, k) in chunk.iter_mut().zip(stream.iter()) {
            *b ^= k;
        }
        if !decrypt {
            register[..chunk.len()].copy_from_slice(chunk);
        }
    }
}

fn iv(boots: u32, time: u32, salt: [u8; 8]) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&boots.to_be_bytes());
    iv[4..8].copy_from_slice(&time.to_be_bytes());
    iv[8..].copy_from_slice(&salt);
    iv
}

/// The authoritative engine as last heard.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Engine {
    pub(crate) id: Vec<u8>,
    pub(crate) boots: u32,
    pub(crate) time: u32,
}

/// Seconds that a message may be late (RFC 3414, 2.2.3).
const TIME_WINDOW: u32 = 150;

impl Engine {
    /// Whether `heard`, from an authentic message, can be from now. `self` is the engine with
    /// the time it should have by now. An older message is one that somebody sends again.
    pub(crate) fn accepts(&self, heard: &Self) -> bool {
        heard.id == self.id
            && (heard.boots > self.boots
                || (heard.boots == self.boots
                    && heard.time.saturating_add(TIME_WINDOW) >= self.time))
    }
}

/// Keys of one user for one engine.
#[derive(Debug, Clone)]
pub(crate) struct Keys {
    pub(crate) protocol: AuthProtocol,
    pub(crate) auth: Vec<u8>,
    pub(crate) privacy: Option<Vec<u8>>,
}

/// Builds a v3 message around `pdu`. Without keys it is the engine discovery.
pub(crate) fn wrap(
    message_id: i32,
    engine: &Engine,
    user: &[u8],
    keys: Option<&Keys>,
    salt: u64,
    pdu: &[u8],
) -> Vec<u8> {
    let salt = salt.to_be_bytes();
    let mut flags = REPORTABLE;
    let mut data = ber::seq(&[
        ber::tlv(ber::OCTETS, &engine.id),
        ber::tlv(ber::OCTETS, &[]),
        pdu.to_vec(),
    ]);
    let (mut mac_len, mut priv_params) = (0, Vec::new());
    if let Some(k) = keys {
        flags |= AUTH;
        mac_len = k.protocol.mac_len();
        if let Some(key) = &k.privacy {
            flags |= PRIV;
            cfb(key, iv(engine.boots, engine.time, salt), &mut data, false);
            data = ber::tlv(ber::OCTETS, &data);
            priv_params = salt.to_vec();
        }
    }
    let priv_tlv = ber::tlv(ber::OCTETS, &priv_params);
    let security = ber::seq(&[
        ber::tlv(ber::OCTETS, &engine.id),
        ber::int(i64::from(engine.boots)),
        ber::int(i64::from(engine.time)),
        ber::tlv(ber::OCTETS, user),
        ber::tlv(ber::OCTETS, &vec![0; mac_len]),
        priv_tlv.clone(),
    ]);
    let mut message = ber::seq(&[
        ber::int(3),
        ber::seq(&[
            ber::int(i64::from(message_id)),
            ber::int(65_507),
            ber::tlv(ber::OCTETS, &[flags]),
            ber::int(3), // user-based security model
        ]),
        ber::tlv(ber::OCTETS, &security),
        data.clone(),
    ]);
    if let Some(k) = keys {
        let at = message.len() - data.len() - priv_tlv.len() - mac_len;
        let value = mac(k.protocol, &k.auth, &message);
        message[at..at + mac_len].copy_from_slice(&value);
    }
    message
}

/// A received v3 message.
#[derive(Debug, Clone)]
pub(crate) struct Received {
    pub(crate) message_id: i64,
    pub(crate) engine: Engine,
    /// The message passed the check with our key.
    pub(crate) authentic: bool,
    /// The message was encrypted.
    pub(crate) private: bool,
    /// The PDU, decrypted if need be.
    pub(crate) pdu: Vec<u8>,
}

/// Takes a v3 message apart, verifying and decrypting with `keys`.
pub(crate) fn unwrap(message: &[u8], keys: Option<&Keys>) -> Option<Received> {
    let mut all = message;
    let mut body = ber::expect(&mut all, ber::SEQUENCE)?;
    if ber::take_int(&mut body)? != 3 {
        return None;
    }
    let mut head = ber::expect(&mut body, ber::SEQUENCE)?;
    let message_id = ber::take_int(&mut head)?;
    ber::take_int(&mut head)?;
    let flags = *ber::expect(&mut head, ber::OCTETS)?.first()?;
    let mut wrapped = ber::expect(&mut body, ber::OCTETS)?;
    let mut security = ber::expect(&mut wrapped, ber::SEQUENCE)?;
    let id = ber::expect(&mut security, ber::OCTETS)?.to_vec();
    let boots = u32::try_from(ber::take_int(&mut security)?).ok()?;
    let time = u32::try_from(ber::take_int(&mut security)?).ok()?;
    ber::expect(&mut security, ber::OCTETS)?; // user name
    let auth_params = ber::expect(&mut security, ber::OCTETS)?;
    let priv_params = ber::expect(&mut security, ber::OCTETS)?;
    let engine = Engine { id, boots, time };

    let mut authentic = false;
    if flags & AUTH != 0
        && let Some(k) = keys
        && auth_params.len() == k.protocol.mac_len()
    {
        // `auth_params` borrows from `message`: blank those bytes and compare.
        let at = auth_params.as_ptr() as usize - message.as_ptr() as usize;
        let mut blank = message.to_vec();
        blank.get_mut(at..at + auth_params.len())?.fill(0);
        let expected = mac(k.protocol, &k.auth, &blank);
        authentic = expected.len() == auth_params.len()
            && expected
                .iter()
                .zip(auth_params)
                .fold(0, |d, (a, b)| d | (a ^ b))
                == 0;
    }

    let private = flags & PRIV != 0;
    let mut scoped = if private {
        let key = keys?.privacy.as_ref()?;
        if !authentic {
            return None;
        }
        let mut data = ber::expect(&mut body, ber::OCTETS)?.to_vec();
        let salt = <[u8; 8]>::try_from(priv_params).ok()?;
        cfb(key, iv(boots, time, salt), &mut data, true);
        data
    } else {
        body.to_vec()
    };
    let mut slice = scoped.as_slice();
    let mut pdu = ber::expect(&mut slice, ber::SEQUENCE)?;
    ber::expect(&mut pdu, ber::OCTETS)?;
    ber::expect(&mut pdu, ber::OCTETS)?;
    let pdu = pdu.to_vec();
    scoped.clear();
    Some(Received {
        message_id,
        engine,
        authentic,
        private,
        pdu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn password_to_key_matches_the_rfc_example() {
        // RFC 3414, A.3.2.
        let engine = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
        assert_eq!(
            hex(&localized_key(AuthProtocol::Sha1, b"maplesyrup", &engine)),
            "6695febc9288e36282235fc7151f128497b38f3f"
        );
    }

    fn keys() -> Keys {
        Keys {
            protocol: AuthProtocol::Sha256,
            auth: vec![7; 32],
            privacy: Some(vec![9; 32]),
        }
    }

    #[test]
    fn a_wrapped_message_verifies_and_a_changed_one_does_not() {
        let engine = Engine {
            id: vec![1, 2, 3, 4, 5],
            boots: 3,
            time: 100,
        };
        let pdu = crate::pdu::get(5, &[&[0x2B, 6]]);
        let k = keys();
        let mut m = wrap(9, &engine, b"u", Some(&k), 1, &pdu);
        let r = unwrap(&m, Some(&k)).unwrap_or_else(|| unreachable!("parses"));
        assert!(r.authentic && r.private);
        assert_eq!((r.message_id, r.engine), (9, engine));
        let last = m.len() - 1;
        m[last] ^= 1;
        assert!(unwrap(&m, Some(&k)).is_none(), "changed ciphertext");
    }

    #[test]
    fn an_answer_from_another_time_is_not_timely() {
        let known = Engine {
            id: vec![1, 2, 3, 4, 5],
            boots: 3,
            time: 1000,
        };
        let at = |boots, time| Engine {
            boots,
            time,
            ..known.clone()
        };
        assert!(known.accepts(&at(3, 1000)));
        assert!(known.accepts(&at(3, 850)));
        assert!(known.accepts(&at(3, 5000)));
        assert!(known.accepts(&at(4, 0)));
        assert!(!known.accepts(&at(3, 849)));
        assert!(!known.accepts(&at(2, 9000)));
        let mut other = at(3, 1000);
        other.id = vec![9; 5];
        assert!(!known.accepts(&other));
    }

    #[test]
    fn cfb_round_trips_any_length() {
        for n in [0usize, 1, 15, 16, 17, 40] {
            let plain: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let mut data = plain.clone();
            cfb(&[1; 16], [2; 16], &mut data, false);
            if n > 8 {
                assert_ne!(data, plain);
            }
            cfb(&[1; 16], [2; 16], &mut data, true);
            assert_eq!(data, plain);
        }
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..128)) {
            let _ = unwrap(&data, Some(&keys()));
            let _ = crate::pdu::parse(&data);
        }
    }
}
