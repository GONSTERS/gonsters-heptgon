import { text } from './i18n';
import type { Lang } from './prefs.svelte';
import type { PointValue } from './types';

/**
 * Seconds from `ts` to `now`, never below 0. Take `now` from the same answer, because the clock
 * of the browser can differ. NaN if one of them is not a time.
 */
export function age(ts: string, now: string): number {
  return Math.max(0, (Date.parse(now) - Date.parse(ts)) / 1000);
}

/**
 * The value with the separators of the language and every digit the daemon sent; never through a
 * JavaScript number, which has only 53 bits. Ready for one line, see `plain`.
 */
export function formatValue(p: PointValue, lang: Lang): string {
  if (p.value === null) return '–';
  if (!/^(u?int|float)\d+$/.test(p.data_type)) {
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
