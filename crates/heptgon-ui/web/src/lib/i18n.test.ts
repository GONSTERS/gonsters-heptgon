import { afterEach, expect, test } from 'vitest';
import { duration, t, tables } from './i18n';
import { browserLang, prefs, setLang, setTheme } from './prefs.svelte';

afterEach(() => {
  setLang('en');
  setTheme('');
  localStorage.clear();
});

const placeholders = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();

test('both_languages_have_every_key_and_the_same_placeholders', () => {
  expect(Object.keys(tables.id).sort()).toEqual(Object.keys(tables.en).sort());
  for (const [key, text] of Object.entries(tables.en)) {
    const other = tables.id[key as keyof typeof tables.id];
    expect(placeholders(other), key).toEqual(placeholders(text));
    expect(text.trim() && other.trim(), key).toBeTruthy();
    expect(text + other, key).not.toContain('!');
  }
});

test('a text follows the language and takes its parameters literally', () => {
  expect(t('too_many_attempts', { wait: '$& {wait}' })).toContain('$& {wait}');
  expect(t('nav_overview')).toBe('Overview');
  setLang('id');
  expect(t('nav_overview')).toBe('Ringkasan');
  expect(document.documentElement.lang).toBe('id');
});

test('a waiting time is said in seconds or full minutes', () => {
  expect([1, 45, 60, 61, 900].map(duration)).toEqual([
    '1 second',
    '45 seconds',
    '1 minute',
    '2 minutes',
    '15 minutes',
  ]);
  setLang('id');
  expect(duration(45)).toBe('45 detik');
});

test('the language of the browser decides until one is chosen', () => {
  const tags = ['id', 'id-ID', 'in', 'IN-id', 'en-US', 'de', 'inh', ''];
  expect(tags.map(browserLang)).toEqual(['id', 'id', 'id', 'id', 'en', 'en', 'en', 'en']);
});

test('the choices are stored, and blocked storage does not matter', () => {
  setLang('id');
  setTheme('dark');
  expect({ ...localStorage }).toEqual({ 'heptgon.lang': 'id', 'heptgon.theme': 'dark' });
  expect(document.documentElement.dataset.theme).toBe('dark');
  setTheme('');
  expect(document.documentElement.hasAttribute('data-theme')).toBe(false);

  const real = Object.getOwnPropertyDescriptor(globalThis, 'localStorage')!;
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    get() {
      throw new DOMException('blocked', 'SecurityError');
    },
  });
  try {
    setLang('en');
    setTheme('light');
    expect(prefs).toEqual({ lang: 'en', theme: 'light' });
  } finally {
    Object.defineProperty(globalThis, 'localStorage', real);
  }
});
