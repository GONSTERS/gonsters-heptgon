//! Every connector the daemon can run, behind one type (ADR-0016).
//!
//! `Connector` is not object safe (its methods return `impl Future`), so the daemon uses this
//! enum and delegates. Nothing is loaded at run time (PRD 4.2). Adding a connector means one
//! variant here and one arm in `pipeline::build_connector`.

use heptgon_connector_ads::AdsConnector;
use heptgon_connector_bacnet::BacnetConnector;
use heptgon_connector_dnp3::Dnp3Connector;
use heptgon_connector_eip::EipConnector;
use heptgon_connector_file::FileConnector;
use heptgon_connector_fins::FinsConnector;
use heptgon_connector_hostlink::HostlinkConnector;
use heptgon_connector_http::HttpConnector;
use heptgon_connector_iec104::Iec104Connector;
use heptgon_connector_knx::KnxConnector;
use heptgon_connector_mbus::MbusConnector;
use heptgon_connector_mewtocol::MewtocolConnector;
use heptgon_connector_modbus::ModbusConnector;
use heptgon_connector_mqtt::MqttIngestConnector;
use heptgon_connector_mtconnect::MtconnectConnector;
use heptgon_connector_opcua::OpcUaConnector;
use heptgon_connector_s7::S7Connector;
use heptgon_connector_sdk::push::Subscription;
use heptgon_connector_sdk::{
    BrowseNode, Capabilities, Connector, ConnectorError, Health, Identity, PointSpec, Reading,
};
use heptgon_connector_sim::SimConnector;
use heptgon_connector_slmp::SlmpConnector;
use heptgon_connector_snmp::SnmpConnector;
use heptgon_connector_sparkplug::SparkplugIngestConnector;
use heptgon_plugin_host::PluginConnector;

/// A connector of any kind.
#[derive(Debug)]
pub(crate) enum AnyConnector {
    Sim(SimConnector),
    Modbus(ModbusConnector),
    Mqtt(MqttIngestConnector),
    Sparkplug(SparkplugIngestConnector),
    Plugin(Box<PluginConnector>),
    OpcUa(OpcUaConnector),
    Fins(FinsConnector),
    Eip(EipConnector),
    Ads(AdsConnector),
    Iec104(Iec104Connector),
    Knx(KnxConnector),
    Bacnet(BacnetConnector),
    Snmp(SnmpConnector),
    Dnp3(Dnp3Connector),
    Mtconnect(MtconnectConnector),
    Mbus(MbusConnector),
    Hostlink(HostlinkConnector),
    Mewtocol(MewtocolConnector),
    Http(HttpConnector),
    File(FileConnector),
    S7(S7Connector),
    Slmp(SlmpConnector),
}

/// Calls `$method` on whichever connector `$self` holds.
macro_rules! delegate {
    ($self:ident, $c:ident => $call:expr) => {
        match $self {
            AnyConnector::Sim($c) => $call,
            AnyConnector::Modbus($c) => $call,
            AnyConnector::Mqtt($c) => $call,
            AnyConnector::Sparkplug($c) => $call,
            AnyConnector::Plugin($c) => $call,
            AnyConnector::OpcUa($c) => $call,
            AnyConnector::Fins($c) => $call,
            AnyConnector::Eip($c) => $call,
            AnyConnector::Ads($c) => $call,
            AnyConnector::Iec104($c) => $call,
            AnyConnector::Knx($c) => $call,
            AnyConnector::Bacnet($c) => $call,
            AnyConnector::Snmp($c) => $call,
            AnyConnector::Dnp3($c) => $call,
            AnyConnector::Mtconnect($c) => $call,
            AnyConnector::Mbus($c) => $call,
            AnyConnector::Hostlink($c) => $call,
            AnyConnector::Mewtocol($c) => $call,
            AnyConnector::Http($c) => $call,
            AnyConnector::File($c) => $call,
            AnyConnector::S7($c) => $call,
            AnyConnector::Slmp($c) => $call,
        }
    };
}

impl Connector for AnyConnector {
    fn capabilities(&self) -> Capabilities {
        delegate!(self, c => c.capabilities())
    }

    async fn connect(&mut self) -> Result<(), ConnectorError> {
        delegate!(self, c => c.connect().await)
    }

    async fn disconnect(&mut self) {
        delegate!(self, c => c.disconnect().await);
    }

    async fn read(&self, points: &[PointSpec]) -> Result<Vec<Reading>, ConnectorError> {
        delegate!(self, c => c.read(points).await)
    }

    async fn subscribe(&self, points: &[PointSpec]) -> Result<Subscription, ConnectorError> {
        delegate!(self, c => c.subscribe(points).await)
    }

    async fn browse(&mut self) -> Result<Vec<BrowseNode>, ConnectorError> {
        delegate!(self, c => c.browse().await)
    }

    async fn identify(&mut self) -> Result<Identity, ConnectorError> {
        delegate!(self, c => c.identify().await)
    }

    fn health(&self) -> Health {
        delegate!(self, c => c.health())
    }
}
