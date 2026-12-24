import { prefs, type Lang } from './prefs.svelte';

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

  under_a_minute: 'less than a minute',
  about: 'about {time}',

  title_ok_one: 'All values are reaching the output',
  title_ok_two: 'All values are reaching both outputs',
  title_ok: 'All values are reaching all {n} outputs',
  title_catching_up: 'Output {id} is catching up',
  title_sending: 'Output {id} is sending stored values',
  title_connected: 'All connections and outputs are connected',
  title_slow: 'Output {id} sends more slowly than values arrive',
  title_waiting: 'Values are waiting in output {id}',
  title_no_connections: 'No connection is set up, so nothing is read',
  title_no_outputs: 'No output is set up, so nothing is sent',
  title_sink_down: 'Output {id} has not reached its broker for {time}',
  title_sink_down_now: 'Output {id} has no connection to its broker',
  title_dropping: 'Output {id} is losing values',
  title_no_answer: '{id} has not answered for {time}',
  title_no_answer_now: '{id} is not answering',
  title_not_read: '{id} has not been read for {time}',
  title_not_read_now: '{id} is not being read',
  title_stopped: 'Reading of {id} stopped {time} ago',
  title_stopped_now: 'Reading of {id} has stopped',
  title_degraded: 'Some reads from {id} are failing',
  title_some_bad_one: '1 of {total} points of {id} has no valid value',
  title_some_bad: '{n} of {total} points of {id} have no valid value',
  title_all_bad: 'No point of {id} has a valid value',
  title_unreliable: 'No point of {id} has a reliable value now',
  title_awaiting_host: 'Output {id} is waiting for its primary host',
  title_no_connection: 'No connection to the gateway',
  title_daemon_unreachable: 'The gateway service is not answering',
  title_no_data: 'This page gets no data from the gateway',

  old: 'Everything else on this page is old.',
  old_since: 'Everything else on this page is old. It is from {time}.',
  per_second_one: '1 value per second',
  per_second: '{n} values per second',
  sending_one: '1 connection sends {rate}.',
  sending: '{n} connections send {rate}.',
  working_one: '1 connection is working.',
  working: '{n} connections are working.',
  others_one: 'The other connection is working.',
  others: 'The other {n} connections are working.',
  prompt: 'Every value leaves within seconds.',
  not_sure:
    'Some values were invalid or lost earlier. This page cannot tell whether all values arrive now.',
  uncertain_one:
    '1 point of {id} has an uncertain, old or missing value. The page of this connection shows which one.',
  uncertain:
    '{n} points of {id} have an uncertain, old or missing value. The page of this connection shows which ones.',
  unread_one:
    '1 point has not been read yet. That is normal after a start or a change of the connection in the config, or if the point is read rarely or sends only changes.',
  unread:
    '{n} points have not been read yet. That is normal after a start or a change of the connection in the config, and for points that are read rarely or send only changes.',
  backlog_one: 'It is sending 1 stored value.',
  backlog: 'It is sending {n} stored values.',
  waits_one: '1 value is waiting.',
  waits: '{n} values are waiting.',
  oldest: 'The oldest value is from {time} ago.',
  gets_shorter: 'The queue is getting shorter, you do not need to do anything.',
  some_bad_one:
    'The connection works, but the gateway has no valid value for this point now. After an outage this can last until the next reading arrives. The page of this connection shows which point and why.',
  some_bad:
    'The connection works, but the gateway has no valid value for these points now. After an outage this can last until the next reading arrives. The page of this connection shows which points and why.',
  all_bad:
    'The gateway is connected, but it has no valid value for any point now. After an outage this can last until the next reading arrives. Otherwise check the point addresses and data types in the config. The page of this connection shows the reason for each point.',
  unreliable_one:
    'The gateway has no valid value for 1 point now. After an outage this can last until the next reading arrives.',
  unreliable:
    'The gateway has no valid value for {n} points now. After an outage this can last until the next reading arrives.',
  add_to_config: 'Add one to the config file, then run on the gateway: heptgonctl reload.',
  still_read: 'Machines are still being read.',
  stored_one: '1 value is stored on this gateway and will be sent when the connection is back.',
  stored: '{n} values are stored on this gateway and will be sent when the connection is back.',
  stored_host_one: '1 value is stored on this gateway and will be sent then.',
  stored_host: '{n} values are stored on this gateway and will be sent then.',
  limit: 'At this rate the queue reaches its limit in {time}; after that, values are lost.',
  check_broker:
    'Check that the broker is running and that the network to it works. Then check the address, user, password and certificate of this output in the config.',

  loss_size: 'The queue is full, so the oldest stored values are deleted.',
  loss_age: 'Values waited longer than the queue keeps them, so they are deleted.',
  loss_full: 'The queue has no room, so new values are not stored.',
  loss_io_error: 'The gateway cannot write values to its disk.',
  loss_memory_full: 'The gateway has no memory left for new values.',
  loss_rejected: 'The broker refuses values from this output.',
  loss_corrupt_records: 'Some stored values are damaged and cannot be sent.',
  loss_unmapped: 'Some values do not fit the points or data types that this output has announced.',
  fix_down: 'Restore the connection to the broker to stop this.',
  fix_host: 'Bring the primary host online to stop this.',
  fix_slow:
    'The broker is connected. If this goes on, check the network to it and how busy it is.',
  raise_bytes: 'To bridge longer outages, raise max_bytes of this output in the config.',
  raise_age: 'To bridge longer outages, raise max_age_s of this output in the config.',
  fix_io_error:
    'Check on the gateway that the disk has free space (df -h) and is not damaged.',
  fix_memory_full: 'Check what uses the memory of the gateway, then its log: journalctl -u heptgond.',
  fix_rejected: 'Check on the broker that the user of this output may publish to its topics.',
  fix_corrupt_records: 'Check the disk of the gateway. Damage can also come from a power cut.',
  fix_unmapped:
    'If points were just removed from the config, this ends by itself. Otherwise check the data types of the points in the config.',

  host_waits: 'The broker is connected, but nothing is sent until the primary host is online.',
  host_offline: 'The host is reported as offline.',
  host_silent: 'The host has not reported yet.',
  check_host:
    'Check that the host system, usually the SCADA, is running and that its host ID is the primary_host_id in the config.',
  trying: 'The gateway is trying to connect.',
  keeps_trying: 'The gateway keeps trying by itself.',
  stopped:
    'The gateway stopped reading it without an error, as it does before a restart. If this lasts longer than a minute, check the log: journalctl -u heptgond.',
  no_retry:
    'The gateway does not try again by itself. Correct the config file, then run on the gateway: heptgonctl reload.',

  what_connect_failed: 'The gateway could not connect to the device.',
  check_connect_failed:
    'Check the power and network cable of the device, then its host and port in the config. Some devices accept only a few connections at the same time.',
  what_timeout: 'The device did not answer in time.',
  check_timeout:
    'Check the network to the device and how busy it is. If it is slow, raise timeout_ms in the config.',
  what_protocol: 'The device sent an answer that the gateway did not expect.',
  check_protocol:
    'Check the addresses of the points in the config; for Modbus also the unit ID, for S7 the rack and slot.',
  what_auth: 'The device refused the user, password or certificate.',
  check_auth:
    'Check the user and password in the config. For OPC UA, the device must trust the certificate of the gateway, and the gateway that of the device.',
  what_config: 'The settings of this connection do not fit the device.',
  check_config:
    'Check the options and point addresses in the config. A test read on the gateway shows the details: heptgonctl test-read, then the name of the connection.',
  what_no_connection: 'This page cannot reach the gateway.',
  check_no_connection:
    'Check the network of this device. If the page does not open on other devices either, check the power and network cable of the gateway.',
  what_daemon_unreachable:
    'The service heptgond on the gateway does not answer. While it is stopped, no machine is read and nothing is sent.',
  check_daemon_unreachable:
    'Check on the gateway that it is running: systemctl status heptgond. Its log says why it stopped: journalctl -u heptgond.',
  what_daemon_refused: 'The service heptgond on the gateway refused to answer or had an error.',
  check_daemon_refused:
    'The log of the web service heptgon-ui on the gateway names the reason, often the token file.',
  what_daemon_invalid: 'The answer of the service heptgond could not be read.',
  check_daemon_invalid:
    'Check on the gateway that heptgond and heptgon-ui have the same version and that heptgon-ui uses the right API address.',
  what_busy: 'The gateway has too many requests from web pages right now.',
  check_busy: 'Wait a few seconds. If it stays like this, close pages that nobody needs.',
  what_forbidden: 'Your role does not allow this.',
  check_forbidden: 'Sign in as an Engineer, or ask an Engineer to do it.',
  what_not_found: 'This does not exist on the gateway, or no longer.',
  check_not_found: 'Go back to the list and look for it there. A change of the config may have removed it.',
  what_internal: 'The web service on the gateway had an error of its own.',
  check_internal: 'Try again. If it happens again, check the log of heptgon-ui on the gateway.',
  other_what: 'The gateway reports the code {code}.',
  other_check: 'Look for this code in the logs of heptgond and heptgon-ui on the gateway.',
  check_device: 'Check the power and network cable of the device, then its settings in the config.',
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

  under_a_minute: 'kurang dari satu menit',
  about: 'sekitar {time}',

  title_ok_one: 'Semua nilai sampai ke tujuan',
  title_ok_two: 'Semua nilai sampai ke kedua tujuan',
  title_ok: 'Semua nilai sampai ke {n} tujuan',
  title_catching_up: 'Tujuan {id} sedang mengejar nilai yang tertunda',
  title_sending: 'Tujuan {id} sedang mengirim nilai tersimpan',
  title_connected: 'Semua koneksi dan tujuan tersambung',
  title_slow: 'Tujuan {id} mengirim lebih lambat dari nilai yang masuk',
  title_waiting: 'Nilai menunggu di tujuan {id}',
  title_no_connections: 'Belum ada koneksi, jadi tidak ada yang dibaca',
  title_no_outputs: 'Belum ada tujuan, jadi tidak ada yang dikirim',
  title_sink_down: 'Tujuan {id} sudah {time} tidak tersambung ke broker',
  title_sink_down_now: 'Tujuan {id} tidak tersambung ke broker',
  title_dropping: 'Ada nilai yang hilang di tujuan {id}',
  title_no_answer: '{id} sudah {time} tidak menjawab',
  title_no_answer_now: '{id} tidak menjawab',
  title_not_read: '{id} sudah {time} tidak terbaca',
  title_not_read_now: '{id} tidak terbaca',
  title_stopped: 'Pembacaan {id} berhenti {time} yang lalu',
  title_stopped_now: 'Pembacaan {id} berhenti',
  title_degraded: 'Sebagian pembacaan {id} gagal',
  title_some_bad_one: '1 dari {total} point {id} tidak punya nilai yang valid',
  title_some_bad: '{n} dari {total} point {id} tidak punya nilai yang valid',
  title_all_bad: 'Tidak ada point {id} yang nilainya valid',
  title_unreliable: 'Tidak ada point {id} yang nilainya pasti saat ini',
  title_awaiting_host: 'Tujuan {id} menunggu primary host',
  title_no_connection: 'Tidak ada sambungan ke gateway',
  title_daemon_unreachable: 'Layanan gateway tidak menjawab',
  title_no_data: 'Halaman ini tidak mendapat data dari gateway',

  old: 'Data lain di halaman ini bukan data terbaru.',
  old_since: 'Data lain di halaman ini bukan data terbaru. Data itu dari {time}.',
  per_second_one: '1 nilai per detik',
  per_second: '{n} nilai per detik',
  sending_one: '1 koneksi mengirim {rate}.',
  sending: '{n} koneksi mengirim {rate}.',
  working_one: '1 koneksi berfungsi.',
  working: '{n} koneksi berfungsi.',
  others_one: 'Satu koneksi lain tetap berfungsi.',
  others: '{n} koneksi lain tetap berfungsi.',
  prompt: 'Setiap nilai terkirim dalam hitungan detik.',
  not_sure:
    'Sebelumnya ada nilai yang tidak valid atau hilang. Halaman ini tidak bisa memastikan apakah sekarang semua nilai sampai.',
  uncertain_one:
    '1 point {id} nilainya tidak pasti, sudah lama, atau kosong. Halaman koneksi ini menunjukkan point mana.',
  uncertain:
    '{n} point {id} nilainya tidak pasti, sudah lama, atau kosong. Halaman koneksi ini menunjukkan point mana.',
  unread_one:
    '1 point belum dibaca. Ini wajar setelah gateway dimulai atau koneksinya diubah di config, atau kalau point itu jarang dibaca atau hanya mengirim perubahan.',
  unread:
    '{n} point belum dibaca. Ini wajar setelah gateway dimulai atau koneksinya diubah di config, dan untuk point yang jarang dibaca atau hanya mengirim perubahan.',
  backlog_one: '1 nilai tersimpan sedang dikirim.',
  backlog: '{n} nilai tersimpan sedang dikirim.',
  waits_one: '1 nilai menunggu.',
  waits: '{n} nilai menunggu.',
  oldest: 'Nilai tertua dari {time} yang lalu.',
  gets_shorter: 'Antrean makin pendek, Anda tidak perlu melakukan apa-apa.',
  some_bad_one:
    'Koneksi ini berfungsi, tetapi gateway sekarang tidak punya nilai yang valid untuk point tersebut. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk. Halaman koneksi ini menunjukkan point mana dan sebabnya.',
  some_bad:
    'Koneksi ini berfungsi, tetapi gateway sekarang tidak punya nilai yang valid untuk point tersebut. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk. Halaman koneksi ini menunjukkan point mana dan sebabnya.',
  all_bad:
    'Gateway tersambung, tetapi sekarang tidak punya nilai yang valid untuk satu point pun. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk. Kalau tidak ada gangguan, periksa alamat dan tipe data point di config. Halaman koneksi ini menunjukkan sebabnya untuk setiap point.',
  unreliable_one:
    'Gateway sekarang tidak punya nilai yang valid untuk 1 point. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk.',
  unreliable:
    'Gateway sekarang tidak punya nilai yang valid untuk {n} point. Setelah gangguan, ini bisa berlangsung sampai hasil baca berikutnya masuk.',
  add_to_config: 'Tambahkan di file config, lalu jalankan di gateway: heptgonctl reload.',
  still_read: 'Mesin tetap dibaca.',
  stored_one: '1 nilai tersimpan di gateway ini dan dikirim saat sambungan kembali.',
  stored: '{n} nilai tersimpan di gateway ini dan dikirim saat sambungan kembali.',
  stored_host_one: '1 nilai tersimpan di gateway ini dan dikirim setelah itu.',
  stored_host: '{n} nilai tersimpan di gateway ini dan dikirim setelah itu.',
  limit: 'Dengan laju ini antrean mencapai batasnya dalam {time}; setelah itu ada nilai yang hilang.',
  check_broker:
    'Periksa apakah broker berjalan dan jaringan ke sana berfungsi. Lalu periksa alamat, pengguna, kata sandi, dan sertifikat tujuan ini di config.',

  loss_size: 'Antrean penuh, jadi nilai tersimpan yang paling lama dihapus.',
  loss_age: 'Nilai tersimpan sudah melewati batas umur antrean, jadi dihapus.',
  loss_full: 'Antrean sudah penuh, jadi nilai baru tidak disimpan.',
  loss_io_error: 'Gateway tidak bisa menulis nilai ke disk.',
  loss_memory_full: 'Memori gateway tidak cukup untuk nilai baru.',
  loss_rejected: 'Broker menolak nilai dari tujuan ini.',
  loss_corrupt_records: 'Sebagian nilai tersimpan rusak dan tidak bisa dikirim.',
  loss_unmapped: 'Sebagian nilai tidak cocok dengan point atau tipe data yang sudah diumumkan tujuan ini.',
  fix_down: 'Pulihkan sambungan ke broker supaya ini berhenti.',
  fix_host: 'Aktifkan primary host supaya ini berhenti.',
  fix_slow:
    'Broker tersambung. Kalau ini berlanjut, periksa jaringan ke broker dan apakah broker terlalu sibuk.',
  raise_bytes: 'Untuk gangguan yang lebih lama, naikkan max_bytes tujuan ini di config.',
  raise_age: 'Untuk gangguan yang lebih lama, naikkan max_age_s tujuan ini di config.',
  fix_io_error:
    'Periksa di gateway apakah disk masih punya ruang kosong (df -h) dan tidak rusak.',
  fix_memory_full: 'Periksa apa yang memakai memori gateway, lalu log-nya: journalctl -u heptgond.',
  fix_rejected: 'Periksa di broker apakah pengguna tujuan ini boleh menerbitkan ke topic-nya.',
  fix_corrupt_records: 'Periksa disk gateway. Kerusakan juga bisa terjadi karena listrik padam.',
  fix_unmapped:
    'Kalau point baru saja dihapus dari config, ini berhenti sendiri. Kalau tidak, periksa tipe data point di config.',

  host_waits: 'Broker tersambung, tetapi tidak ada yang dikirim sampai primary host online.',
  host_offline: 'Host melaporkan bahwa statusnya offline.',
  host_silent: 'Host belum melapor.',
  check_host:
    'Periksa apakah sistem host, biasanya SCADA, berjalan dan host ID-nya sama dengan primary_host_id di config.',
  trying: 'Gateway sedang mencoba tersambung.',
  keeps_trying: 'Gateway terus mencoba sendiri.',
  stopped:
    'Gateway berhenti membacanya tanpa kesalahan, seperti sebelum dimulai ulang. Kalau lebih dari satu menit, periksa log: journalctl -u heptgond.',
  no_retry:
    'Gateway tidak mencoba lagi sendiri. Perbaiki file config, lalu jalankan di gateway: heptgonctl reload.',

  what_connect_failed: 'Gateway tidak bisa tersambung ke perangkat.',
  check_connect_failed:
    'Periksa listrik dan kabel jaringan perangkat, lalu host dan port-nya di config. Sebagian perangkat hanya menerima sedikit sambungan sekaligus.',
  what_timeout: 'Perangkat tidak menjawab tepat waktu.',
  check_timeout:
    'Periksa jaringan ke perangkat dan apakah perangkat terlalu sibuk. Kalau memang lambat, naikkan timeout_ms di config.',
  what_protocol: 'Perangkat mengirim jawaban yang tidak sesuai harapan gateway.',
  check_protocol: 'Periksa alamat point di config; untuk Modbus juga unit ID, untuk S7 rack dan slot.',
  what_auth: 'Perangkat menolak pengguna, kata sandi, atau sertifikat.',
  check_auth:
    'Periksa pengguna dan kata sandi di config. Untuk OPC UA, perangkat harus memercayai sertifikat gateway, dan gateway sertifikat perangkat.',
  what_config: 'Pengaturan koneksi ini tidak cocok dengan perangkat.',
  check_config:
    'Periksa opsi dan alamat point di config. Uji baca di gateway menunjukkan rinciannya: heptgonctl test-read, lalu nama koneksinya.',
  what_no_connection: 'Halaman ini tidak bisa menjangkau gateway.',
  check_no_connection:
    'Periksa jaringan perangkat yang Anda pakai ini. Kalau halaman ini juga tidak terbuka di perangkat lain, periksa listrik dan kabel jaringan gateway.',
  what_daemon_unreachable:
    'Layanan heptgond di gateway tidak menjawab. Selama layanan ini berhenti, tidak ada mesin yang dibaca dan tidak ada yang dikirim.',
  check_daemon_unreachable:
    'Periksa di gateway apakah layanan ini berjalan: systemctl status heptgond. Log-nya menunjukkan penyebabnya: journalctl -u heptgond.',
  what_daemon_refused: 'Layanan heptgond di gateway menolak menjawab atau mengalami kesalahan.',
  check_daemon_refused: 'Log layanan web heptgon-ui di gateway menyebut sebabnya, sering kali file token.',
  what_daemon_invalid: 'Jawaban layanan heptgond tidak bisa dibaca.',
  check_daemon_invalid:
    'Periksa di gateway apakah versi heptgond dan heptgon-ui sama dan alamat API di heptgon-ui sudah benar.',
  what_busy: 'Gateway sedang menerima terlalu banyak permintaan dari halaman web.',
  check_busy: 'Tunggu beberapa detik. Kalau tetap begini, tutup halaman yang tidak dipakai.',
  what_forbidden: 'Peran Anda tidak mengizinkan ini.',
  check_forbidden: 'Masuk sebagai pengguna dengan peran Engineer, atau minta bantuannya.',
  what_not_found: 'Ini tidak ada di gateway, atau sudah tidak ada.',
  check_not_found: 'Kembali ke daftar dan cari di sana. Mungkin sudah dihapus lewat perubahan config.',
  what_internal: 'Terjadi kesalahan di layanan web pada gateway.',
  check_internal: 'Coba lagi. Kalau terulang, periksa log heptgon-ui di gateway.',
  other_what: 'Gateway melaporkan kode {code}.',
  other_check: 'Cari kode ini di log heptgond dan heptgon-ui di gateway.',
  check_device: 'Periksa listrik dan kabel jaringan perangkat, lalu pengaturannya di config.',
};

export const tables = { en, id };

export function text(lang: Lang, key: Key, params: Record<string, string> = {}): string {
  return tables[lang][key].replace(/\{(\w+)\}/g, (all, name: string) => params[name] ?? all);
}

/** The text in the chosen language. In a component it follows a change of the language. */
export function t(key: Key, params: Record<string, string> = {}): string {
  return text(prefs.lang, key, params);
}

/** A waiting time in words, in full minutes from one minute on. */
export function duration(seconds: number): string {
  const [value, unit] = seconds < 60 ? [seconds, 'second'] : [Math.ceil(seconds / 60), 'minute'];
  const format = { style: 'unit', unit, unitDisplay: 'long' } as const;
  return new Intl.NumberFormat(prefs.lang, format).format(value);
}
