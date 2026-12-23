import { prefs } from './prefs.svelte';

const en = {
  skip: 'Skip to content',
  nav: 'Main menu',
  nav_overview: 'Overview',
  nav_connections: 'Connections',
  nav_assets: 'Assets',
  nav_outputs: 'Outputs',
  nav_activity: 'Activity',
  role_viewer: 'Viewer',
  role_engineer: 'Engineer',
  language: 'Language',
  theme: 'Theme',
  theme_system: 'As the system',
  theme_light: 'Light',
  theme_dark: 'Dark',
  sign_in: 'Sign in',
  sign_out: 'Sign out',
  sign_out_failed:
    'You are still signed in. Check the connection to the gateway, then sign out again.',
  user_name: 'User name',
  password: 'Password',
  session_ended: 'Your session has ended. Sign in again.',
  empty_fields: 'Enter your user name and password.',
  bad_credentials: 'The user name or password is wrong. Check both, then try again.',
  too_many_attempts: 'Too many failed attempts. Try again in {wait}.',
  busy: 'The gateway is busy. Try again in a few seconds.',
  no_connection: 'No connection to the gateway. Check your network, then try again.',
  no_cookie: 'Your browser did not keep you signed in. Allow cookies for this page, then try again.',
  sign_in_failed:
    'Sign-in did not work ({code}). Try again. If it still fails, tell the person who looks after this gateway.',
};

export type Key = keyof typeof en;

const id: Record<Key, string> = {
  skip: 'Langsung ke isi',
  nav: 'Menu utama',
  nav_overview: 'Ringkasan',
  nav_connections: 'Koneksi',
  nav_assets: 'Aset',
  nav_outputs: 'Tujuan',
  nav_activity: 'Aktivitas',
  role_viewer: 'Viewer',
  role_engineer: 'Engineer',
  language: 'Bahasa',
  theme: 'Tema',
  theme_system: 'Ikuti sistem',
  theme_light: 'Terang',
  theme_dark: 'Gelap',
  sign_in: 'Masuk',
  sign_out: 'Keluar',
  sign_out_failed: 'Anda belum keluar. Periksa sambungan ke gateway, lalu coba keluar lagi.',
  user_name: 'Nama pengguna',
  password: 'Kata sandi',
  session_ended: 'Sesi Anda sudah berakhir. Silakan masuk lagi.',
  empty_fields: 'Isi nama pengguna dan kata sandi.',
  bad_credentials: 'Nama pengguna atau kata sandi salah. Periksa keduanya, lalu coba lagi.',
  too_many_attempts: 'Terlalu banyak percobaan yang gagal. Coba lagi dalam {wait}.',
  busy: 'Gateway sedang sibuk. Tunggu beberapa detik, lalu coba lagi.',
  no_connection: 'Tidak ada sambungan ke gateway. Periksa jaringan Anda, lalu coba lagi.',
  no_cookie: 'Browser tidak menyimpan status masuk Anda. Izinkan cookie untuk halaman ini, lalu coba lagi.',
  sign_in_failed:
    'Tidak bisa masuk ({code}). Coba lagi. Kalau tetap gagal, hubungi penanggung jawab gateway ini.',
};

export const tables = { en, id };

/** The text in the chosen language. In a component it follows a change of the language. */
export function t(key: Key, params: Record<string, string> = {}): string {
  return tables[prefs.lang][key].replace(/\{(\w+)\}/g, (all, name: string) => params[name] ?? all);
}

/** A waiting time in words, in full minutes from one minute on. */
export function duration(seconds: number): string {
  const [value, unit] = seconds < 60 ? [seconds, 'second'] : [Math.ceil(seconds / 60), 'minute'];
  const format = { style: 'unit', unit, unitDisplay: 'long' } as const;
  return new Intl.NumberFormat(prefs.lang, format).format(value);
}
