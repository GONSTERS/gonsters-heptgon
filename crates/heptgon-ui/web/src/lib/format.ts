import { text } from './i18n';
import type { Lang } from './prefs.svelte';
import type { PointValue } from './types';

/** Seconds that a time may be ahead, for example because `now` was taken a moment earlier. */
const AHEAD = 1;

/**
 * Seconds from `ts` to `now`, never below 0. Take `now` from the same answer, because the clock
 * of the browser can differ. NaN if nobody knows: one of them is not a time, or `ts` is later than
 * `now`, because the clock of the gateway was set back.
 */
export function age(ts: string, now: string): number {
  const seconds = (Date.parse(now) - Date.parse(ts)) / 1000;
  return seconds < -AHEAD ? NaN : Math.max(0, seconds);
}

export const isNumber = (dataType: string): boolean => /^(u?int|float)\d+$/.test(dataType);

/**
 * The value with the separators of the language and every digit the daemon sent; never through a
 * JavaScript number, which has only 53 bits. Ready for one line, see `plain`.
 */
export function formatValue(p: PointValue, lang: Lang): string {
  if (p.value === null) return '–';
  if (!isNumber(p.data_type)) {
    return plain(p.value) + (p.truncated ? '…' : '');
  }
  const decimals = /^-?\d+(?:\.(\d+))?$/.exec(p.value)?.[1]?.length ?? 0;
  if (/^-?\d+(\.\d+)?$/.test(p.value) && decimals <= 100) {
    const digits = { minimumFractionDigits: decimals, maximumFractionDigits: decimals };
    return new Intl.NumberFormat(lang, digits).format(p.value as `${number}`);
  }
  return lang === 'id' ? p.value.replace('.', ',') : p.value;
}

/**
 * Text from outside for one line: control characters, line breaks and the characters that change
 * the reading order become visible signs. Letters written from right to left stay: put the text
 * into its own cell or a `<bdi>`, so that they do not reorder what stands next to it.
 */
export function plain(value: string): string {
  return value.replace(
    /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g,
    (c) => (c < ' ' ? String.fromCharCode(0x2400 + c.charCodeAt(0)) : c === '\u007f' ? '␡' : '�'),
  );
}

export function formatNumber(value: number, lang: Lang): string {
  return new Intl.NumberFormat(lang).format(value);
}

/** An age for a table, "0.3 s" or "6 min", rounded down. */
export function shortAge(seconds: number, lang: Lang): string {
  if (Number.isNaN(seconds)) return '–';
  if (seconds < 10) {
    const digits = { minimumFractionDigits: 1, maximumFractionDigits: 1 };
    const n = new Intl.NumberFormat(lang, digits).format(Math.floor(seconds * 10) / 10);
    return text(lang, 'age_s', { n });
  }
  const [key, unit] = (
    [['age_s', 1], ['age_min', 60], ['age_h', 3600], ['age_d', 86_400]] as const
  ).findLast(([, unit]) => seconds >= unit)!;
  return text(lang, key, { n: formatNumber(Math.floor(seconds / unit), lang) });
}

/** Time of an event with 24 hours, in the time zone of the browser. With its date if `now` is on another day. */
export function clock(ts: string, now: string, lang: Lang): string {
  const [then, today] = [new Date(ts), new Date(now)];
  const time = { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' } as const;
  if (then.toDateString() === today.toDateString()) {
    return new Intl.DateTimeFormat(lang, time).format(then);
  }
  const year = then.getFullYear() === today.getFullYear() ? undefined : 'numeric';
  return new Intl.DateTimeFormat(lang, { day: 'numeric', month: 'short', year, ...time }).format(then);
}

/** Date and time to the second, with 24 hours. */
export function moment(ts: string, lang: Lang): string {
  const format = { dateStyle: 'medium', timeStyle: 'medium', hourCycle: 'h23' } as const;
  return new Intl.DateTimeFormat(lang, format).format(new Date(ts));
}

/** The day in words, for a heading. */
export function day(ts: string, lang: Lang): string {
  return new Intl.DateTimeFormat(lang, { dateStyle: 'full' }).format(new Date(ts));
}

/** Time to the second, with 24 hours. */
export function time(ts: string, lang: Lang): string {
  return new Intl.DateTimeFormat(lang, { timeStyle: 'medium', hourCycle: 'h23' }).format(new Date(ts));
}

/** Bytes in the unit of their limit: "98 of 256 MiB". Without a limit (0) only the bytes. */
export function amount(bytes: number, max: number, lang: Lang): string {
  const power = Math.min(3, Math.floor(Math.log2(max || bytes || 1) / 10));
  const said = (n: number) => {
    const size = n / 1024 ** power;
    // Rounded down, so that nothing looks full before it is.
    return formatNumber(size >= 10 ? Math.floor(size) : Math.floor(size * 10) / 10, lang);
  };
  let used = said(bytes);
  if (bytes > 0 && used === '0') used = `< ${formatNumber(0.1, lang)}`;
  const name = ['B', 'KiB', 'MiB', 'GiB'][power]!;
  return max ? `${text(lang, 'of', { used, max: said(max) })} ${name}` : `${used} ${name}`;
}

function unit(value: number, name: 'minute' | 'hour' | 'day', lang: Lang): string {
  const format = { style: 'unit', unit: name, unitDisplay: 'long' } as const;
  return new Intl.NumberFormat(lang, format).format(value);
}

/** How long something has lasted, in words: "3 hours 10 minutes". */
export function span(seconds: number, lang: Lang): string {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 1) return text(lang, 'under_a_minute');
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  const parts = days
    ? ([[days, 'day'], [hours % 24, 'hour']] as const)
    : ([[hours, 'hour'], [minutes % 60, 'minute']] as const);
  return parts.flatMap(([n, name]) => (n ? unit(n, name, lang) : [])).join(' ');
}

/** An estimate in words, "about 5 hours", rounded down so that it does not promise too much. */
export function roughly(seconds: number, lang: Lang): string {
  const minutes = Math.floor(seconds / 60);
  if (minutes < 1) return text(lang, 'under_a_minute');
  const hours = Math.floor(minutes / 60);
  let time = unit(Math.floor(hours / 24), 'day', lang);
  if (minutes < 10) time = unit(minutes, 'minute', lang);
  else if (hours < 2) time = unit(minutes - (minutes % 10), 'minute', lang);
  else if (hours < 48) time = unit(hours, 'hour', lang);
  return text(lang, 'about', { time });
}
