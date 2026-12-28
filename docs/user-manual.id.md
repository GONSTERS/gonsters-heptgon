# Manual pengguna Heptgon

Untuk orang yang memakai dan merawat gateway Heptgon. Urutannya mengikuti urutan kerja: kenali
halaman, siapkan, tambah mesin, kirim data, jaga agar tetap jalan. Perintah diketik di terminal
gateway; `sudo` butuh administrator.

## Apa yang dikerjakan Heptgon

Heptgon membaca mesin dan menerbitkan nilainya ke broker MQTT. Hanya membaca: tidak ada halaman
maupun agen AI yang menulis ke perangkat.

```
mesin  ->  koneksi  ->  titik  ->  antrean di disk  ->  broker  ->  SCADA, historian, MES
```

Heptgon tidak menyimpan riwayat dan bukan dashboard. Yang ditampilkan nilai terakhir tiap titik.
Untuk tren, pakai sistem yang membaca dari broker.

> Heptgon baru diuji dengan simulator, belum dengan PLC asli. Cocokkan nilai pertama setiap mesin baru
> dengan mesinnya.

## Istilah

- **Gateway**: komputer yang menjalankan Heptgon.
- `heptgond`: layanan yang membaca dan menerbitkan. Bekerja tanpa halaman web.
- `heptgon-ui`: layanan yang menampilkan halaman ini. Mematikannya tidak menghentikan pembacaan.
- **Koneksi**: satu sumber data, misalnya satu PLC.
- **Titik**: satu nilai dari sumber, misalnya kecepatan. Punya path, alamat, dan tipe data.
- **Aset**: mesin tempat koneksi berada, misalnya `line1/press01`.
- **Tujuan**: tempat nilai dikirim (broker). Di config disebut `sink`.
- Draf: konfigurasi yang diubah dan masih di browser sampai diterapkan.
- **Kualitas**: **Baik**, **Tidak pasti**, atau **Buruk**. Titik buruk tidak punya nilai.

## Masuk, peran, bahasa

1. Buka alamat dari administrator, misalnya `https://localhost:8443`.
2. Kalau browser memperingatkan sertifikat, cocokkan sidik SHA-256-nya dengan milik administrator.
   Jangan lanjut kalau berbeda.
3. Isi **Nama pengguna** dan **Kata sandi**, lalu pilih **Masuk**.

- **Viewer** melihat status dan nilai.
- **Engineer** juga bisa mengubah konfigurasi, menguji koneksi, mengisi kata sandi, membuat token
  agen, dan menerapkan usulan.
- Bilah atas mengganti tema dan bahasa. Namamu, di pojok kanan atas, membuka menu berisi
  **Bahasa**, **Tema**, dan **Keluar**. **Manual** dan **Tentang** ada di bawah **Bantuan** pada
  daftar halaman.
- Sesi berakhir setelah 30 menit tidak dipakai, setelah 12 jam, dan saat layanan web dinyalakan ulang.
- Setelah 5 kali salah kata sandi, masuk ditahan 1 menit, lalu makin lama sampai 15 menit.

Kalau pabrikmu sudah menyambungkan direktori (LDAP atau Active Directory), masuk dengan nama dan
kata sandi direktori di formulir yang sama. Namamu tampil sebagai `ldap:nama`. Kata sandi itu diganti
di direktori, bukan di sini. Akun seperti ini tidak bisa membuat token agen.

Kalau ada tombol **Masuk dengan SSO**, pilih tombol itu untuk masuk lewat halaman masuk
perusahaanmu. Namamu tampil sebagai `oidc:nama`. **Keluar** tidak mengeluarkanmu dari halaman itu.

## Pertama kali pada gateway baru

Administrator memasang dua paket dan menyiapkan halaman web satu kali.

1. Pasang paketnya.

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
```

2. Buat file pengaturan layanan web.

```
sudo install -o root -g heptgon-ui -m 0640 /etc/heptgon-ui/heptgon-ui.yaml.example /etc/heptgon-ui/heptgon-ui.yaml
```

3. Tambahkan TLS di `/etc/heptgon-ui/heptgon-ui.yaml`. Konfigurasi hanya bisa diubah lewat TLS.

```
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
```

4. Buat sertifikat dan pengguna pertama (kata sandi minimal 12 karakter).

```
sudo heptgon-ui cert create --host localhost
sudo heptgon-ui user add admin --role engineer
```

5. Izinkan halaman mengubah konfigurasi, lalu jalankan.

```
sudo heptgon-ui setup
sudo systemctl enable --now heptgon-first-run.path heptgon-ui
sudo systemctl restart heptgon-ui
```

6. Buka halamannya dan masuk. Di **Ringkasan**, pilih **Siapkan gateway ini**.
7. Isi data gateway: `id`, `enterprise`, `site`, `hierarchy`. Nama ini menjadi awal semua topic.
8. Isi broker: `url`, misalnya `mqtt://192.168.1.20:1883`, dan `mqtt_version`.
9. Biarkan simulator sebagai koneksi pertama, atau pilih mesinmu.
10. Pilih **Jalankan gateway**. Halaman menunggu gateway jalan, lalu membuka koneksinya.

Kalau gateway sudah berjalan dari file config, lewati langkah pertama kali: kerjakan langkah 2 sampai
4, jalankan `sudo heptgon-ui setup`, lalu `sudo systemctl restart heptgond` dan
`sudo systemctl enable --now heptgon-ui`.

## Membuka halaman dari komputer lain

Secara bawaan hanya gateway itu sendiri yang bisa membukanya. Cara termudah adalah tunnel dari
komputermu:

```
ssh -L 8443:127.0.0.1:8443 user@gateway
```

Biarkan terminal itu terbuka, lalu buka `https://localhost:8443`.

Supaya komputer lain bisa langsung menjangkau gateway:

1. Di `/etc/heptgon-ui/heptgon-ui.yaml`, atur alamat dan nama yang diketik orang.

```
listen: 0.0.0.0:8443
hosts: [gateway.example, 192.0.2.10]
tls:
  cert: /var/lib/heptgon-ui/tls/cert.pem
  key: /var/lib/heptgon-ui/tls/key.pem
```

2. Hapus sertifikat lama, buat yang baru untuk nama-nama itu, lalu nyalakan ulang.

```
sudo rm /var/lib/heptgon-ui/tls/cert.pem /var/lib/heptgon-ui/tls/key.pem
sudo heptgon-ui cert create --host gateway.example --host 192.0.2.10
sudo systemctl restart heptgon-ui
```

3. Buka port TCP 8443 di firewall hanya untuk jaringan orang yang memerlukannya.

## Halaman-halaman

### Ringkasan

Baris pertama menyatakan apakah semua nilai sampai ke tujuan, dan yang harus dilakukan. Tiga kotak
menampilkan perangkat, gateway, dan broker. Lalu **Perlu perhatian** dan **Kejadian terakhir**, dan
**Jalur data** membuka gambar seluruh jalur. Mulai setiap pemeriksaan dari sini.

### Koneksi

Satu baris per koneksi dengan status, protokol, aset, titik, nilai per detik, dan kapan terakhir
menjawab. Pakai **Cari nama, protokol, atau aset** atau **Hanya yang bermasalah** untuk daftar
panjang. Pilih koneksi untuk melihat titiknya: nilai, kualitas, dan umur. Pilih titik untuk melihat
topic (**Salin topic**), waktu, sebab, dan nilai belakangan ini. Nilai lama tidak pernah ditampilkan
sebagai nilai sekarang.

### Aset

Pohon: enterprise, site, tingkat aset, dataset, dan titik, beserta nilai, satuan, mutu, dan tren.
Pilih satu tingkat untuk membuka atau menutupnya, atau pakai **Expand** dan **Collapse** di samping kotak pencarian.

Untuk mencari, ketik di **Cari aset atau titik**. Cukup sebagian nama, juga lintas tingkat, misalnya
`press01/temp`. Pilih satu titik untuk melihat umur, alamat, dan topic di samping tabel.

Tekan Ctrl+K (Cmd+K di Mac) di halaman mana pun untuk mencari koneksi, titik, dan halaman.

### Tujuan

Tiap broker: tersambung atau tidak, nilai yang menunggu, ruang terpakai, umur nilai tertua, dan
nilai yang hilang beserta sebabnya.

### Alarm

Alarm dan kejadian dari server OPC UA, yang aktif di atas. Daftar dimulai saat layanan gateway
dijalankan. Hanya menampilkan: tidak ada yang bisa di-acknowledge dari sini.

### Aktivitas

Koneksi dan tujuan yang gagal atau pulih, perubahan config, peringatan jam, dan, untuk Engineer,
siapa yang masuk dan apa yang diubah. Catatan lama ada di log.

### Gateway

Gateway lain yang terlihat di broker. Mati sampai administrator menyalakannya (lihat "Banyak
gateway").

### Konfigurasi, Versi, Agen, Usulan

Hanya untuk Engineer. Dijelaskan di bagian-bagian berikut.

### Tentang

Versi terpasang, dan apakah ada rilis baru kalau pengecekan itu dinyalakan.

## Menambah koneksi

Form terdiri dari empat langkah: **Identitas**, **Perangkat**, **Titik**, dan **Uji dan simpan**. Pilih
langkahnya atau **Lanjut**; **Tampilkan semua isian di satu halaman** menampilkan semuanya sekaligus.

1. Buka **Koneksi** dan pilih **Tambah koneksi**.
2. Pilih `connector` (protokol mesin).
3. Isi `id` (nama pendek tanpa spasi atau `/`) dan `asset` dengan jumlah bagian sama seperti
   hierarki, misalnya `line1/press01`.
4. Isi blok connector: minimal alamat perangkat. Tiap isian punya teks bantuan.
5. Atur `interval_ms`, seberapa sering dibaca. 1000 berarti sekali sedetik.
6. Tambahkan titik (lihat bagian berikut).
7. Pilih **Baca nilai**. Gateway membaca maksimal 50 titik sekali. Tidak disimpan atau diterbitkan.
8. Cocokkan nilainya dengan tampilan di mesin.
9. Pilih **Simpan ke draf**. Halaman **Konfigurasi** terbuka.
10. Pilih **Periksa**, baca baris yang berubah, lalu terapkan.
11. Buka koneksinya di **Koneksi** dan pastikan titiknya **Baik**.

Untuk mengubah, buka koneksinya dan pakai tombol ubah; untuk menghapus, pilih **Hapus** di form,
lalu periksa dan terapkan. Nilai terakhir koneksi yang dihapus tetap ada di broker.

> Uji baca adalah sesi kedua ke perangkat. Perangkat yang hanya menerima satu (IEC 104, DNP3, sebagian
> PLC) bisa memutus koneksi yang sedang berjalan.

## Menambah titik

Tiap titik punya `path`, `address`, dan `type`. Pilih **Kolom** untuk menambah yang dibutuhkan titik,
misalnya `scale`, `deadband`, atau `unit`. Kolom yang disembunyikan tetap menyimpan nilainya.

### Satu per satu

Di **Titik**, pilih **Tambah titik** lalu isi `path`, `address`, dan `type`. **Gandakan** menyalin
baris, **Hapus** membuangnya. Tipe data: `bool`, `int8` sampai `int64`, `uint8` sampai `uint64`,
`float32`, `float64`, `string`, `bytes`, `datetime`, `json`.

### Di dalam dataset

1. Di bawah tabel isi **Nama dataset**, lalu pilih **Tambah dataset**.
2. Pilih tombol di samping dataset untuk menambah titik ke dalamnya.
3. Dataset tanpa titik tidak disimpan.

### Dari spreadsheet atau CSV

Buka **Impor dari file atau tempel**.

1. Buat kolom dengan judul `path`, `address`, `type`. Opsional: `unit`, `description`,
   `interval_ms`, `heartbeat_s`, `stale_after_s`, `bit`, `scale_factor`, `scale_offset`,
   `deadband_abs`, `deadband_percent`, `range_min`, `range_max`.
2. Salin sel beserta baris judul ke **Tempel sel dengan baris judul, atau CSV**, atau pilih file.
3. Pilih **Tambahkan ke titik** atau **Ganti semua titik**.

```
path,address,type,unit
spindle/speed,DB10.DBD0,float32,rpm
spindle/running,DB10.DBX4.0,bool,
```

### Dari Siemens TIA Portal (S7)

1. Tag: buka tabel tag PLC dan ekspor sebagai `.sdf` atau `.xlsx`.
2. Data block: "Optimized block access" harus mati. Klik kanan, "Generate source from blocks",
   beserta semua blok terkait. Hasilnya file `.db`.
3. Di form koneksi `s7`, pilih file pada
   **Atau pilih file CSV atau file TIA Portal (.sdf, .xlsx, .db)**. Untuk file `.db`, isi dulu
   **Nomor data block, untuk file .db**.
4. Baca daftar yang dilewati, lalu tambahkan atau ganti titik.
5. Cocokkan beberapa alamat dengan offset di TIA Portal.

Di gateway, hal yang sama: `heptgonctl import --tia-tags tags.sdf` atau
`heptgonctl import --tia-db press.db --db-number 10`.

### Dengan menjelajah (OPC UA)

1. Di form koneksi `opcua`, `eip` atau `ads`, pilih **Jelajahi**. `eip` menampilkan tag kontroler
   Logix, `ads` menampilkan symbol PLC; struktur tidak diikutkan.
2. Centang variabel yang diperlukan. Pilih tipe data kalau server tidak memberikannya.
3. Tambahkan yang dicentang ke titik. Penjelajahan berhenti di 2.000 node atau 6 tingkat.

## Alamat per protokol

### Simulator (sim)

Sinyal tanpa mesin: `sine`, `ramp`, `counter`, `toggle`, `constant`, `random`.

```
sine:amplitude=1500,offset=1500,period_s=20
counter:step=1
toggle:period_s=15
```

### Siemens S7 (s7)

Pengaturan: `host`, `rack` (0), `slot` (1). Untuk S7-1200 dan S7-1500, izinkan akses PUT/GET di PLC
dan pakai data block tanpa optimized access.

```
DB10.DBX4.2    bool
DB10.DBW4      int16 atau uint16
DB10.DBD4      int32, uint32, atau float32
DB10.DBB20/16  teks 16 karakter
M20.0  MW20  I0.1  Q1.3
```

### Modbus TCP dan RTU (modbus)

Pengaturan: `transport` (`tcp` atau `rtu`), `host` dan `port`, atau `device` dan `baud`; `unit_id`,
`byte_order`, `word_order`, `address_base` (0 atau 1, sesuai cara manual perangkat menghitung).

```
co:1          coil (bool)
di:1          discrete input (bool)
hr:100        holding register
hr:100.3      bit 3 dari register (bool)
hr:300/8      teks dalam 8 register
ir:5          input register
```

Port serial juga butuh drop-in layanan `modbus-rtu.conf.example` dari `/usr/share/doc/heptgon/`.

### OPC UA (opcua)

Pengaturan: `endpoint` (`opc.tcp://host:4840`), `security_policy`, `security_mode`, `auth`. Untuk
alarm tambahkan `alarms`.

```
ns=2;s=Press1.Speed
ns=2;i=1234
```

### Mitsubishi (slmp)

```
D100  W1F  R10       word
D200/16              teks
D100.A               bit 10 dari word
M20  X1F  Y10        bit
```

`X`, `Y`, `B`, dan `W` heksadesimal; pada FX5 isi `xy_radix: octal`.

### Omron (fins) dan EtherNet/IP (eip)

```
D100  CIO10  W10  H10        word fins
D100.05                      bit fins
Speed  Motor.Speed           tag eip
Line[3].Count                elemen array eip
Program:Main.Count           tag program eip
```

### Beckhoff (ads)

Tambahkan dulu route di sistem TwinCAT untuk gateway. Pengaturan: `host`, `target_net_id`.

```
MAIN.speed
GVL.motor.temperature
```

### Keyence (hostlink) dan Panasonic (mewtocol)

```
DM100  DM110.3  MR1201       Keyence
DT100  DT110.3  R10A         Panasonic
```

Host Link, MEWTOCOL, M-Bus, dan DNP3 juga bisa lewat jalur serial: isi `device` (misalnya
`/dev/ttyUSB0`), `baud`, `parity`, dan `stop_bits` sebagai ganti `host` dan `port`. Layanan perlu
akses ke port itu, sama seperti Modbus RTU. Jalur serial baru diuji dengan simulator.

### Energi dan gedung (iec104, dnp3, mbus, bacnet)

```
400                alamat information object IEC 104
ai:0  bi:0  counter:1      DNP3
1:0                M-Bus: alamat primer dan record
analog-input:1     BACnet
```

### Sumber lain

```
1.3.6.1.2.1.1.3.0          snmp: object identifier
Xposition                  mtconnect: dataItemId
plant/line1/temp|/value    mqtt: topic dan JSON pointer
press01|Temperature        sparkplug: device dan metric
/press/temp                http: JSON pointer
temperature                file: kolom atau JSON pointer
```

Untuk `sql` pakai connector `plugin` dengan program `heptgon-plugin-sql`. Hanya menjalankan `select`.

## Kata sandi

Config tidak pernah berisi kata sandi, hanya rujukannya.

1. Di bawah isian kata sandi, pilih tombol untuk mengisi yang baru.
2. Isi **Nama penyimpanan** dan **Kata sandi baru**, lalu **Simpan kata sandi**.
3. Isian sekarang merujuk ke sana. Simpan form dan terapkan.

Kata sandi tidak bisa dibaca kembali. Untuk mengganti, simpan dengan nama baru lalu terapkan.

## Mengolah nilai

Tambahkan ini pada titik di form atau di **Konfigurasi**.

### Skala, bit, deadband

```
scale: { factor: 0.1, offset: 0 }   # nilai mentah 455 menjadi 45.5
bit: 3                              # satu bit dari integer, tipe bool
deadband: { abs: 0.5 }              # terbitkan hanya perubahan 0.5 atau lebih
heartbeat_s: 60                     # kirim ulang nilai yang tidak berubah
stale_after_s: 10                   # tandai tidak pasti kalau sumber diam
```

### Dataset

```
- { dataset: motor, path: speed, address: 'DT100', type: int16 }
```

Titik menjadi `motor/speed`. Topic-nya pindah, dan pesan retained lama tetap ada di broker.

### Titik hasil hitungan

```
- { path: temp_f, type: float64, expression: 'temp_c * 9 / 5 + 32' }
- { path: temp_avg, type: float64, aggregate: { of: temp_c, function: mean, window_s: 60 } }
- { path: temp_smooth, type: float64, filter: { of: temp_c, function: lowpass, tau_s: 10 } }
- { path: cycle/force, type: float32, sample: { of: force, on: cycle_done, edge: rising } }
- { path: energy_per_part, type: float64, expression: '[meter:power] / parts' }
```

- `expression` bisa memakai `+ - * / %`, perbandingan, `&& || !`, `abs`, `min`, `max`, `round`.
- `aggregate` bisa memakai `min`, `max`, `mean`, `count`, `stddev`, `rms`, `range`, `delta` atas
  satu jendela waktu.
- `filter` menghaluskan satu titik di setiap pembacaan: `lowpass` (dengan `tau_s`), `mean` atau
  `median` (dengan `samples`), atau `rate` untuk perubahan per detik.
- `sample` mengambil nilai saat pemicu berubah (`rising`, `falling`, `change`).
- `[koneksi:titik]` memakai titik dari koneksi lain.
- Titik hitungan bisa memakai titik hitungan lain, asal tidak melingkar. Masukan buruk memberi
  hasil buruk.
- Di tabel titik, **Kolom** menambahkan `filter`, `aggregate`, `expression`, dan `sample`.
- Untuk program sendiri atas beberapa sinyal, tambahkan `processors` pada koneksi di file
  konfigurasi (eksperimental). Programnya dipasang di gateway oleh administrator.

### Template

Untuk beberapa mesin yang sama, tulis titik sekali di `templates`, lalu tiap koneksi menyebut
`template` dengan `params` masing-masing.

## Tujuan dan topic

1. Buka **Tujuan** dan pilih **Tambah tujuan**.
2. Pilih `type`: `mqtt-json` (JSON, satu topic per titik), `mqtt-sparkplug` (Sparkplug B) atau
   `http-push` (pesan JSON lewat HTTPS POST). Untuk `http-push`, `url` berbentuk
   `https://host/path`, `password` tanpa `username` dikirim sebagai bearer token, dan jawaban yang
   diharapkan dari penerima ada di [config.md](config.md#https-push-sink-type-http-push).
   `influxdb` dan `postgresql` menulis sampel ke database: lihat
   [config.md](config.md#influxdb-output-type-influxdb). `kafka` menulis pesan JSON ke satu topic
   Apache Kafka: `url` berbentuk `kafkas://host:9093`, lihat
   [config.md](config.md#kafka-output-type-kafka).
3. Isi `url` (`mqtt://host:1883`, atau `mqtts://host:8883` dengan TLS), `username`, `password`,
   `ca_file`, dan untuk mutual TLS `client_cert_file` serta `client_key_file`.
4. Pilih `queue.overflow`: `drop_oldest` menyimpan data terbaru, `drop_newest` menyimpan yang lama.
5. **Simpan ke draf**, **Periksa**, terapkan.

Untuk mengirim ke broker cloud, ikuti [aws.md](aws.md) (AWS IoT Core: matikan `retain`) atau
[azure.md](azure.md) (belum diuji ke Azure).

Tujuan JSON menerbitkan topic berikut:

```
enterprise/site/line/asset/data/point      nilai, retained
enterprise/site/line/asset/meta/point      satuan dan deskripsi
enterprise/site/line/asset/event/type      kejadian
enterprise/site/_heptgon/gateway/status    status gateway
```

Bentuk nilai seperti ini. Periksa `q` sebelum memakai `v`.

```
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}
```

## Periksa, terapkan, kembali

### Mengubah seluruh config

1. Buka **Konfigurasi**.
2. Ubah teksnya. Indentasi pakai spasi.
3. Pilih **Periksa**. Tampil apa yang akan ditambah, dihapus, atau dimulai ulang. Belum ada yang berubah.
4. Kalau perlu, isi **Catatan versi ini (opsional)**.
5. Pilih tombol terapkan. Kalau gateway tidak bisa memuat config baru, file lama dikembalikan.

Kalau file berubah sementara itu, pilih **Buka file baru** lalu salin perubahanmu.

### Kembali ke versi lama

1. Buka **Versi**. 50 versi terakhir disimpan.
2. Bandingkan versi dengan file sekarang.
3. Pilih **Pakai versi ini**, lalu periksa dan terapkan.

### Mengubah enterprise, site, atau hierarki

1. Ubah blok `node:` di **Konfigurasi** dan terapkan. Hierarki baru juga butuh path `asset` baru.
2. Administrator menjalankan `sudo systemctl restart heptgond`.

Semua topic pindah. Pesan retained lama tetap ada di broker.

## Berapa banyak yang disimpan

Tidak ada daftar yang tumbuh tanpa batas. Saat daftar penuh, yang paling lama dibuang.

- Aktivitas: 500 kejadian terakhir dari gateway dan 500 catatan audit terakhir dari layanan web. Keduanya kosong lagi setelah restart. Untuk yang lebih lama pakai `journalctl`, selama sistem menyimpan journal-nya.
- Versi konfigurasi: 50 terakhir.
- Usulan: maksimal 100 yang terbuka, 20 per agen. Usulan baru ditolak kalau batas tercapai. Dari yang sudah diterapkan dan ditolak, 100 terbaru disimpan; yang lebih lama dihapus dan tidak diarsipkan.
- Alarm: 500. Alarm yang sudah selesai dibuang lebih dulu. Daftar kosong lagi setelah restart.
- Agen: 50. Agen baru ditolak sampai salah satu dicabut.
- Gateway di layar banyak gateway: 200.

Daftar panjang ditampilkan bertahap:

- Titik dan hasil browse: 200 per halaman.
- Aktivitas: 100 dulu, lalu tambah kalau diminta.
- Aset: 200 titik per halaman, dari maksimal 10 koneksi.

Versi konfigurasi, usulan, alarm, agen, koneksi, dan gateway tidak punya halaman.

## Saat broker tidak terjangkau

Nilai menunggu di antrean di disk dan dikirim saat broker kembali, diberi tanda `replay`. Tidak ada
yang hilang sampai batas tercapai: `max_bytes` (256 MiB) atau `max_age_s` (24 jam).

Perkiraan ruang: jumlah titik per detik, dikali detik gangguan, dikali sekitar 250 byte. Untuk 500
titik tiap detik dan gangguan 4 jam, sekitar 1,8 GB.

Saat gateway atau perangkat mati, tidak ada yang dibaca, dan nilai pada waktu itu tidak bisa
dipulihkan.

## Jam

Waktu berasal dari gateway, kecuali sumber mengirim waktunya sendiri. Samakan gateway dan PLC pada
server waktu (NTP) yang sama. Agar diperingatkan saat jam gateway berbeda, tambahkan:

```
node:
  time: { ntp_server: 192.168.1.1 }
```

Heptgon hanya memperingatkan. Ia tidak pernah mengatur jam.

## Banyak gateway dan cadangan

### Melihat banyak gateway

1. Di `/etc/heptgon-ui/heptgon-ui.yaml` tambahkan broker, lalu nyalakan ulang `heptgon-ui`.

```
fleet:
  url: mqtts://broker:8883
  username: monitor
  password_file: /etc/heptgon-ui/broker-password
```

2. Buka **Gateway**.

### Gateway cadangan

Beri gateway kedua config yang sama, `node.id` berbeda, dan:

```
node:
  id: edge-02
  standby: { of: edge-01, takeover_after_s: 30 }
```

Ia tidak membaca apa pun sampai `edge-01` hilang selama itu. Ada jeda saat pergantian, dan kalau
gateway pertama hanya kehilangan broker, keduanya membaca untuk sementara.

Samakan kedua config secara manual. Jika beda, layar **Gateway** menyebut bagiannya di bawah
gateway cadangan (`hierarchy`, `sinks` atau `connections`), dan cadangan itu mencatatnya di log.

## Agen AI

Agen bisa membaca gateway dan mengusulkan perubahan. Hanya Engineer yang menerapkan. Semua yang
dibaca agen dikirim ke penyedia AI-nya: putuskan dulu apakah itu boleh.

### Menyalakan

1. TLS dan `sudo heptgon-ui setup` harus sudah dikerjakan.
2. Tambahkan ke `/etc/heptgon-ui/heptgon-ui.yaml`, lalu `sudo systemctl restart heptgon-ui`.

```
mcp:
  enabled: true
```

### Memberi akses ke agen

1. Buka **Agen**.
2. Isi **Nama**, pilih **Akses** (**Baca** atau **Baca dan usul**) dan jumlah hari.
3. Pilih **Buat token**, salin token (hanya tampil sekali), lalu **Sudah saya salin**.
4. Di klien AI, isi alamat `https://gateway:8443/mcp` dan header `Authorization: Bearer <token>`.

Untuk menghentikan agen, cabut tokennya di **Agen**.

### Meninjau usulan

1. Buka **Usulan** dan buka salah satu.
2. Lihat dulu perubahan alamat, perubahan topic, dan penghapusan. Anggap alasannya sebagai klaim.
3. Pilih **Terapkan** atau **Tolak**.

## Pengguna

Seorang **Engineer** membuka **Pengguna** untuk melihat siapa yang boleh masuk.

1. Untuk menambah orang, isi nama, peran, dan kata sandi minimal 12 karakter, lalu pilih
   **Tambah pengguna**.
2. Ubah peran di daftar. **Atur kata sandi** memberi kata sandi baru. **Hapus pengguna** mencabut akses.
3. Setiap orang mengganti kata sandinya sendiri lewat **Ganti kata sandi**, di menu di bawah namanya.

Kata sandi baru mengakhiri sesi lain orang itu dan token agen buatannya. **Engineer** terakhir tidak
bisa dihapus. Hal yang sama bisa dilakukan di gateway:

```
sudo heptgon-ui user add maria --role viewer
sudo heptgon-ui user list
sudo heptgon-ui user remove maria
```

Lupa kata sandi: **Engineer** lain memilih **Atur kata sandi**. Kalau tidak ada **Engineer** yang bisa
masuk, hapus pengguna di gateway lalu tambahkan lagi.

## Cadangan, pembaruan, penghapusan

### Backup dan pemulihan

```
sudo heptgonctl backup --out /root/heptgon-backup.tar
```

File ini berisi kata sandi dan kunci, dan tidak dienkripsi. Jaga seaman gateway-nya. Untuk
memulihkan: pasang versi yang sama, hentikan kedua layanan, lalu
`sudo tar -C / -xpf /root/heptgon-backup.tar`, jalankan `heptgonctl validate`, dan nyalakan.

### Memperbarui

1. Buat backup.
2. Pasang kedua paket dengan versi sama dalam satu perintah.
3. Nyalakan ulang layanan gateway.

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
sudo systemctl restart heptgond
```

### Menghapus

```
sudo apt remove heptgon-ui
```

Layanan gateway tetap berjalan. Pengaturan, pengguna, dan sertifikat tetap ada.

## Kalau ada masalah

### Koneksi tidak tersambung

1. Baca pesan di **Ringkasan** atau di koneksinya.
2. Periksa daya dan kabel, lalu `ping` perangkat dari gateway.
3. Periksa `host`, `port`, untuk S7 `rack` dan `slot`, untuk Modbus `unit_id`.
4. Pastikan tidak diblokir firewall dan perangkat masih punya sesi kosong.
5. Jalankan `heptgonctl test-read <koneksi>` di gateway.

### Titik buruk atau nilainya salah

1. Pilih titiknya dan baca sebabnya.
2. Cocokkan alamat dan `type` dengan manual perangkat.
3. Angka terlalu besar atau aneh: periksa `byte_order`, `word_order`, atau `address_base` (Modbus).

### Tidak ada data di broker

1. Buka **Tujuan**: tersambung atau tidak, ada nilai menunggu, apa error terakhirnya?
2. Periksa `url`, pengguna, kata sandi, sertifikat, dan hak pengguna di broker.
3. Sparkplug dengan primary host: host harus online.
4. Log berbunyi `no acknowledgement from the broker within 30 s`: broker membuang pesan yang melewati
   batasnya. Untuk AWS IoT Core matikan `retain` ([aws.md](aws.md)).

### Halaman tidak berfungsi

```
systemctl status heptgond heptgon-ui
journalctl -u heptgon-ui
sudo heptgon-ui health
```

- "Layanan gateway tidak menjawab": `heptgond` mati, atau `api` di pengaturan bukan alamatnya.
- Browser menampilkan `unknown_host`: tambahkan nama yang kamu ketik ke `hosts`.
- **Konfigurasi** tidak bisa menyimpan: TLS mati, atau `sudo heptgon-ui setup` belum dijalankan.

### Minta bantuan

```
sudo heptgonctl support-bundle -c /etc/heptgon/heptgon.yaml
```

File berisi alamat dan nama perangkat. Baca dulu sebelum dikirim.

## Perintah

```
heptgonctl status                 status gateway
heptgonctl connections [ID]       koneksi dan penghitungnya
heptgonctl sinks [ID]             tujuan dan antrean
heptgonctl test-read ID [POINT]   sekali baca, tidak diterbitkan
heptgonctl browse ID              variabel server OPC UA, tag eip dan ads
heptgonctl reload                 baca ulang file config
heptgonctl validate --config F    periksa file config
```
