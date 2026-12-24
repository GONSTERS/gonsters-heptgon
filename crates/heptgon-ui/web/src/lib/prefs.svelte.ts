export type Lang = 'en' | 'id';
/** Empty: as the system. */
export type Theme = '' | 'light' | 'dark';

/** The language for a browser that prefers `tag`. `in` is the old code of Indonesian. */
export function browserLang(tag: string): Lang {
  return /^(id|in)\b/i.test(tag) ? 'id' : 'en';
}

// Storage can be blocked; then a choice lasts until the page is closed.
function stored(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function store(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* see above */
  }
}

export const prefs = $state<{ lang: Lang; theme: Theme }>({ lang: 'en', theme: '' });

function show() {
  const root = document.documentElement;
  root.lang = prefs.lang;
  if (prefs.theme) root.dataset.theme = prefs.theme;
  else delete root.dataset.theme;
}

export function setLang(lang: Lang) {
  prefs.lang = lang;
  store('heptgon.lang', lang);
  show();
}

export function setTheme(theme: Theme) {
  prefs.theme = theme;
  store('heptgon.theme', theme);
  show();
}

const lang = stored('heptgon.lang');
const theme = stored('heptgon.theme');
prefs.lang = lang === 'en' || lang === 'id' ? lang : browserLang(navigator.language);
prefs.theme = theme === 'light' || theme === 'dark' ? theme : '';
show();
