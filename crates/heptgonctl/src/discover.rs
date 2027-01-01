//! Finds devices on a network the person names (FR-S02, ADR-0060): slow, one connection at a time,
//! private addresses only, and nothing but the identification reads of the connectors.

use std::fmt::Write as _;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use heptgon_config::catalogue::csv_field;
use heptgon_connector_eip::{EipConnector, EipOptions};
use heptgon_connector_fins::{FinsConnector, FinsOptions, Transport as FinsTransport};
use heptgon_connector_modbus::{Endian, ModbusConnector, ModbusOptions, Transport};
use heptgon_connector_s7::{S7Connector, S7Options};
use heptgon_connector_sdk::{Connector, ConnectorError, Identity};
use heptgon_connector_slmp::{SlmpConnector, SlmpOptions, XyRadix};

/// The widest network in one run: 256 addresses.
const WIDEST_PREFIX: u8 = 24;

/// What can be looked for, and the port it listens on unless told otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Protocol {
    Modbus,
    S7,
    Eip,
    Slmp,
    Fins,
    /// Only whether the port is open: asking more needs certificates.
    Opcua,
}

impl Protocol {
    pub(crate) const ALL: [Self; 6] = [
        Self::Modbus,
        Self::S7,
        Self::Eip,
        Self::Slmp,
        Self::Fins,
        Self::Opcua,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Modbus => "modbus",
            Self::S7 => "s7",
            Self::Eip => "eip",
            Self::Slmp => "slmp",
            Self::Fins => "fins",
            Self::Opcua => "opcua",
        }
    }

    pub(crate) const fn port(self) -> u16 {
        match self {
            Self::Modbus => 502,
            Self::S7 => 102,
            Self::Eip => 44818,
            Self::Slmp => 5007,
            Self::Fins => 9600,
            Self::Opcua => 4840,
        }
    }
}

/// One run.
#[derive(Debug)]
pub(crate) struct Search {
    pub(crate) hosts: Vec<Ipv4Addr>,
    pub(crate) ports: Vec<(Protocol, u16)>,
    /// Pause before every connection.
    pub(crate) delay: Duration,
    pub(crate) timeout: Duration,
}

/// `protocol=port`, for a device that listens elsewhere.
pub(crate) fn port_override(text: &str) -> Result<(Protocol, u16), String> {
    let wrong = || format!("`{text}`: give protocol=port, for example modbus=1502");
    let (name, port) = text.split_once('=').ok_or_else(wrong)?;
    let protocol = Protocol::ALL
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(wrong)?;
    match port.parse() {
        Ok(port) if port > 0 => Ok((protocol, port)),
        _ => Err(wrong()),
    }
}

/// The addresses of one host or one network. Only private, link-local and loopback networks:
/// sending probes to other people's addresses is not what this is for.
pub(crate) fn hosts(target: &str) -> Result<Vec<Ipv4Addr>, String> {
    let (address, prefix) = target.split_once('/').unwrap_or((target, "32"));
    let address: Ipv4Addr = address
        .parse()
        .map_err(|_| format!("`{target}` is not an IPv4 address or network"))?;
    let prefix: u8 = prefix
        .parse()
        .ok()
        .filter(|p| *p <= 32)
        .ok_or_else(|| format!("`{target}`: the prefix is not 0 to 32"))?;
    if prefix < WIDEST_PREFIX {
        return Err(format!(
            "`{target}` is too wide: at most /{WIDEST_PREFIX} in one run"
        ));
    }
    if !(address.is_private() || address.is_link_local() || address.is_loopback()) {
        return Err(format!("`{target}` is not a private network"));
    }
    let size = 1u32 << (32 - prefix);
    let first = u32::from(address) & !(size - 1);
    // The network and broadcast addresses are not hosts, in networks that have them.
    let skip = u32::from(prefix < 31);
    Ok((first + skip..first + size - skip)
        .map(Ipv4Addr::from)
        .collect())
}

async fn identity_of<C: Connector>(
    made: Result<C, ConnectorError>,
) -> Result<Identity, ConnectorError> {
    let mut connector = made?;
    connector.connect().await?;
    let found = connector.identify().await;
    connector.disconnect().await;
    found
}

/// Asks the device behind an open port what it is.
async fn ask(
    protocol: Protocol,
    address: Ipv4Addr,
    port: u16,
    search: &Search,
) -> Result<Identity, ConnectorError> {
    let (host, timeout) = (address.to_string(), search.timeout);
    match protocol {
        Protocol::Modbus => {
            let options = ModbusOptions {
                transport: Transport::Tcp { host, port },
                unit_id: 1,
                byte_order: Endian::Big,
                word_order: Endian::Big,
                address_base: 0,
                max_registers_per_read: 125,
                max_coils_per_read: 2000,
                max_gap: 0,
                timeout,
            };
            identity_of(ModbusConnector::new(options, &[])).await
        }
        Protocol::S7 => {
            // Slot 1 is an S7-1200 or 1500, slot 2 an S7-300.
            let mut last = ConnectorError::Connect("no slot answered".into());
            for slot in [1, 2] {
                if slot == 2 {
                    tokio::time::sleep(search.delay).await;
                }
                let options = S7Options {
                    host: host.clone(),
                    port,
                    rack: 0,
                    slot,
                    pdu_size: 480,
                    timeout,
                };
                match identity_of(S7Connector::new(options, &[])).await {
                    Ok(found) => return Ok(found),
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
        Protocol::Eip => {
            let options = EipOptions {
                host,
                port,
                slot: None,
                timeout,
            };
            identity_of(EipConnector::new(options, &[])).await
        }
        Protocol::Slmp => {
            let options = SlmpOptions {
                host,
                port,
                network: 0,
                station: 0xFF,
                module_io: 0x03FF,
                xy_radix: XyRadix::Hex,
                timeout,
            };
            identity_of(SlmpConnector::new(options, &[])).await
        }
        Protocol::Fins => {
            let options = FinsOptions {
                host,
                port,
                transport: FinsTransport::Tcp,
                dest_network: 0,
                dest_node: None,
                dest_unit: 0,
                source_node: None,
                timeout,
            };
            identity_of(FinsConnector::new(options, &[])).await
        }
        Protocol::Opcua => Err(ConnectorError::Unsupported("identify".into())),
    }
}

fn line(address: Ipv4Addr, port: u16, protocol: Protocol, found: &Identity, note: &str) -> String {
    let mut out = format!("{address},{port},{}", protocol.name());
    for cell in [
        &found.vendor,
        &found.model,
        &found.firmware,
        &found.serial,
        &found.name,
    ] {
        let _ = write!(
            out,
            ",{}",
            cell.as_deref().map(csv_field).unwrap_or_default()
        );
    }
    let _ = write!(out, ",{note}");
    out
}

/// One CSV line for each open port found.
async fn run_search(search: &Search, out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "address,port,protocol,vendor,model,firmware,serial,name,note"
    );
    for &address in &search.hosts {
        for &(protocol, port) in &search.ports {
            tokio::time::sleep(search.delay).await;
            let target = SocketAddr::from((address, port));
            // Nothing runs beside this, so a blocking connect holds up nothing.
            if TcpStream::connect_timeout(&target, search.timeout).is_err() {
                continue;
            }
            tokio::time::sleep(search.delay).await;
            let (found, note) = match ask(protocol, address, port, search).await {
                Ok(found) => (found, ""),
                Err(ConnectorError::Unsupported(_)) => (Identity::default(), "port_open"),
                Err(_) => (Identity::default(), "no_answer"),
            };
            let _ = writeln!(out, "{}", line(address, port, protocol, &found, note));
            let _ = out.flush();
        }
    }
}

/// Runs the search and returns the exit code.
pub(crate) fn discover(search: &Search, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let connections = search.hosts.len() * search.ports.len();
    let worst = (search.delay + search.timeout).as_secs_f64() * connections as f64;
    let _ = writeln!(
        err,
        "Looking at {} address(es), {} port(s) each, one at a time. Up to about {:.0} s.\n\
         Only on networks you are allowed to do this on: some old devices react badly to any probe.",
        search.hosts.len(),
        search.ports.len(),
        worst.ceil()
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => {
            runtime.block_on(run_search(search, out));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "cannot start: {e}");
            1
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Read as _;

    #[test]
    fn a_network_is_its_hosts_and_only_private_ones_up_to_24() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            hosts("192.168.1.6/30").unwrap(),
            [ip("192.168.1.5"), ip("192.168.1.6")]
        );
        assert_eq!(hosts("10.0.0.7").unwrap(), [ip("10.0.0.7")]);
        assert_eq!(hosts("172.16.4.0/24").unwrap().len(), 254);
        for refused in [
            "192.168.0.0/23",
            "8.8.8.8",
            "172.32.0.1",
            "::1",
            "plc.local",
            "10.0.0.0/33",
        ] {
            assert!(hosts(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_port_can_be_given_for_a_protocol() {
        assert_eq!(
            port_override("modbus=1502").unwrap(),
            (Protocol::Modbus, 1502)
        );
        for refused in ["modbus", "bacnet=1", "s7=0", "s7=70000"] {
            assert!(port_override(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_device_is_listed_with_what_it_says_and_a_closed_port_is_not() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // A port that nothing listens on any more.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let device = std::thread::spawn(move || {
            // The probe, then the connector.
            drop(listener.accept().unwrap());
            let (mut s, _) = listener.accept().unwrap();
            let mut request = [0u8; 64];
            assert!(s.read(&mut request).unwrap() >= 11);
            let mut pdu = vec![0x2B, 0x0E, 2, 0x83, 0, 0, 2, 0, 4];
            pdu.extend(b"Acme");
            pdu.extend([1, 3]);
            pdu.extend(b"=P1");
            let mut answer = request[..4].to_vec();
            answer.extend(u16::try_from(pdu.len() + 1).unwrap().to_be_bytes());
            answer.push(request[6]);
            answer.extend(pdu);
            std::io::Write::write_all(&mut s, &answer).unwrap();
        });
        let search = Search {
            hosts: hosts("127.0.0.1").unwrap(),
            ports: vec![(Protocol::Modbus, port), (Protocol::Eip, closed)],
            delay: Duration::from_millis(1),
            timeout: Duration::from_secs(2),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(discover(&search, &mut out, &mut err), 0);
        device.join().unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "address,port,protocol,vendor,model,firmware,serial,name,note\n\
                 127.0.0.1,{port},modbus,Acme,'=P1,,,,\n"
            )
        );
    }
}
