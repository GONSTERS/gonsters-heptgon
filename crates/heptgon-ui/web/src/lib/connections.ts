import { formatNumber, plain } from './format';
import { isSilent } from './health';
import { tables, text, type Key } from './i18n';
import type { Source } from './parts';
import type { Lang } from './prefs.svelte';
import type { Rates } from './rates';
import type { Config, Status } from './types';

const PROTOCOLS = new Map([
  ['sim', 'Simulator'],
  ['modbus', 'Modbus'],
  ['mqtt', 'MQTT'],
  ['opcua', 'OPC UA'],
  ['s7', 'S7'],
  ['slmp', 'SLMP'],
  ['fins', 'FINS'],
  ['eip', 'EtherNet/IP'],
  ['ads', 'ADS'],
  ['iec104', 'IEC 104'],
  ['knx', 'KNX'],
  ['bacnet', 'BACnet/IP'],
  ['snmp', 'SNMP'],
  ['dnp3', 'DNP3'],
  ['mtconnect', 'MTConnect'],
  ['mbus', 'M-Bus'],
  ['hostlink', 'Host Link'],
  ['mewtocol', 'MEWTOCOL'],
  ['http', 'HTTP'],
  ['file', 'File'],
  ['sparkplug', 'Sparkplug B'],
  ['plugin', 'Plugin'],
]);

/** Name of a connector. An unknown one is shown itself. */
export const protocol = (connector: string): string => PROTOCOLS.get(connector) ?? plain(connector);

/** State of a connection in a few words. */
export function stateText({ connection, finding }: Source, rates: Rates, lang: Lang): string {
  if (!finding) return text(lang, 'connected');
  if (finding.kind === 'connection_degraded') {
    const now = connection.points_now;
    if (now && !now.good && !now.uncertain) return text(lang, 'node_all_bad');
    if (!now || connection.state !== 'online') return text(lang, 'node_degraded');
    const [n, total] = [now.bad, connection.points].map((x) => formatNumber(x, lang));
    return text(lang, 'node_some_bad', { n: n!, total: total! });
  }
  if (connection.state === 'stopped') return text(lang, 'node_stopped');
  const code = finding.code ?? rates.lastCode(connection.id);
  return text(lang, isSilent(code) ? 'node_no_answer' : 'node_not_read');
}

/** Values per second of a connection, empty if not known yet. */
export function rateText(id: string, rates: Rates, lang: Lang): string {
  const n = rates.perSecond(id);
  if (n === null) return '';
  return text(lang, 'rate', { n: formatNumber(n >= 10 ? Math.round(n) : Math.round(n * 10) / 10, lang) });
}

/** Why the quality of a value is not good. An unknown reason is shown itself. */
export function reasonText(code: string, lang: Lang): string {
  const key = `reason_${code}`;
  return Object.hasOwn(tables.en, key) ? text(lang, key as Key) : plain(code);
}

/**
 * Only this kind of output publishes each point under a topic of its own. The config too, because a
 * gateway that starts answers before it has registered its outputs.
 */
export const hasTopics = (status: Status, config?: Config): boolean =>
  status.sinks.some((s) => s.kind === 'mqtt-json') ||
  !!config?.sinks.some((s) => s.type === 'mqtt-json');
