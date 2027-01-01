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

Yang tidak bisa dilakukan:

- Menulis ke perangkat, meng-acknowledge alarm, atau menjalankan apa pun di mesin.
- Membaca nilai dari waktu saat gateway atau perangkat mati.
- Berjalan di Windows. Perlu Linux x86_64 atau aarch64.

Halaman butuh Safari 17.5, Firefox 124, Chrome atau Edge 123, atau yang lebih baru. Tidak ada yang
dimuat dari internet.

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
di direktori, bukan di sini. Akun seperti ini tidak bisa membuat token agen, dan tidak bisa menambah
atau mengubah akun lokal.

Kalau ada tombol **Masuk dengan SSO**, pilih tombol itu untuk masuk lewat halaman masuk
perusahaanmu. Namamu tampil sebagai `oidc:nama (pengenal)`; pengenal itu milikmu di penyedia masuk.
**Keluar** tidak mengeluarkanmu dari halaman itu. Akun seperti ini tidak bisa membuat token agen, dan
tidak bisa menambah atau mengubah akun lokal.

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

### Di Fedora, Red Hat, dan sejenisnya

Langkah 1 memakai perintah ini; langkah lainnya sama.

```
sudo dnf install ./heptgon-<version>.x86_64.rpm ./heptgon-ui-<version>.x86_64.rpm
```

### Di container

Tiap rilis mulai 1.4.0 menerbitkan dua image untuk x86_64 dan aarch64:

```
docker pull ghcr.io/gonsters/heptgon:<version>
docker pull ghcr.io/gonsters/heptgon-ui:<version>
```

`deploy/containers/compose.yaml` di kode sumber Heptgon membuat keduanya di tempat dan
menjalankannya. Letakkan `heptgon.yaml` dan `heptgon-ui.yaml` (dengan `listen`, `hosts`, dan `tls` seperti di
bab berikut) di sampingnya, bisa dibaca semua orang (mode 0644), lalu:

```
docker compose run --rm heptgon-ui user add admin --role engineer
docker compose run --rm heptgon-ui cert create --host gateway.example
docker compose up -d
```

Di container, halaman hanya menampilkan keadaan: tidak ada penyiapan pertama kali, dan config diubah di
filenya. Setelah `heptgond` mulai ulang sendiri, jalankan `docker compose restart heptgon-ui`.

### Di Kubernetes atau k3s

Helm chart di `deploy/helm/` menjalankan satu gateway, tanpa halaman web:

```
helm install line-a deploy/helm/heptgon --set-file config=line-a.yaml
```

Kata sandi ditaruh di `Secret` yang disebut di `existingSecret`, dan config memanggilnya sebagai
`${file:/etc/heptgon/secrets/KEY}`. Pod dimulai ulang saat config berubah. Chart ini belum pernah
dipasang di cluster sungguhan.

### Mencoba tanpa PLC (demo)

Dari folder kode sumber, dengan Docker:

```
docker compose -f deploy/demo/compose.yaml up --build -d
```

Isinya mesin simulasi, gateway, broker MQTT (`127.0.0.1:11884`), Prometheus, dan Grafana
(`http://127.0.0.1:13000`), tanpa halaman web Heptgon. Hanya untuk mencoba: broker dan Grafana
menerima siapa saja di komputer itu. Hapus dengan `docker compose -f deploy/demo/compose.yaml down -v`.

Contoh untuk Node-RED, Power BI, dan Ignition ada di `examples/integrations/`. Daftar perangkat yang
dilaporkan pengguna ada di `docs/device-matrix.md`.

### Memperbarui gateway tanpa internet

1. Di komputer yang punya internet: `deploy/offline/bundle.sh 1.4.1 deb amd64 heptgon-update`
   (ganti versi, `deb` atau `rpm`, dan `amd64` atau `arm64`).
2. Salin folder `heptgon-update` ke gateway.
3. Di gateway: `sudo ./heptgon-update/install.sh`. File diperiksa checksum-nya dulu; kalau tidak cocok,
   tidak ada yang dipasang.

Gateway harus sudah punya paket `ca-certificates`; gateway yang sudah terpasang Heptgon memilikinya.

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

### Memeriksa sertifikat

Browser memperingatkan sertifikat yang dibuat gateway sendiri. Cocokkan sidik SHA-256-nya dengan yang
ini sebelum lanjut:

```
sudo openssl x509 -in /var/lib/heptgon-ui/tls/cert.pem -noout -fingerprint -sha256
```

Berlaku 820 hari. Untuk memperbarui, ulangi langkah 2 di atas.

Layanan menulis peringatan ke log mulai 30 hari sebelum sertifikat ini berakhir, lalu sekali sehari.
Sertifikat dibaca dari file pada tiap pemeriksaan. Sertifikat baru dipakai setelah `heptgon-ui`
dijalankan ulang.

### Memakai sertifikat sendiri

Letakkan sertifikat (PEM, beserta rantainya, milikmu paling atas) dan kuncinya di tempat yang bisa
dibaca layanan web, arahkan `tls.cert` dan `tls.key` ke file itu, lalu nyalakan ulang `heptgon-ui`.
Nyalakan ulang lagi setiap kali sertifikat diperbarui.

```
sudo install -o root -g heptgon-ui -m 0644 gateway.pem /etc/heptgon-ui/cert.pem
sudo install -o root -g heptgon-ui -m 0640 gateway.key /etc/heptgon-ui/key.pem
```

### Di belakang reverse proxy

- Biarkan `listen` di `127.0.0.1` kalau proxy ada di komputer yang sama, dan isi nama publiknya di
  `hosts`.
- Proxy harus melayani HTTPS dan meneruskan header `Host` tanpa diubah.
- Semua pengguna proxy dihitung satu alamat: 20 kali salah kata sandi menahan masuk untuk semuanya.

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

### Tren sebuah titik

Rincian titik menampilkan grafik garis kecil di bawah **Tren**. Isinya nilai yang terlihat selama
halaman dibuka, paling banyak 600. Tidak ada yang disimpan: tutup halaman dan grafik mulai lagi. Untuk
riwayat panjang, pakai tujuan seperti InfluxDB atau PostgreSQL.

### Tujuan

Tiap tujuan dengan jenisnya: tersambung atau tidak, alamatnya, nilai yang menunggu, ruang terpakai,
umur nilai tertua, dan nilai yang hilang beserta sebabnya.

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

### Pengaturan yang ada di setiap koneksi

- `interval_ms`: seberapa sering dibaca, 10 sampai 3600000. Titik bisa punya sendiri.
- `timeout_ms`: batas tunggu satu pembacaan, bawaan 5000. Naikkan untuk perangkat lambat.
- `max_inflight`: jumlah pembacaan bersamaan, bawaan 1. Banyak PLC hanya menerima satu.
- `max_reads_per_s`: batas untuk melindungi perangkat lemah. Bawaan mati.
- `max_batch`: jumlah titik dalam satu pembacaan, bawaan 100.
- `start_jitter_ms`: menyebar pembacaan pertama, supaya koneksi tidak mulai bersamaan.

## Menambah titik

Tiap titik punya `path`, `address`, dan `type`. Pilih **Kolom** untuk menambah yang dibutuhkan titik,
misalnya `scale`, `deadband`, atau `unit`. Kolom yang disembunyikan tetap menyimpan nilainya.

### Satu per satu

Di **Titik**, pilih **Tambah titik** lalu isi `path`, `address`, dan `type`. **Gandakan** menyalin
baris, **Hapus** membuangnya. Tipe data: `bool`, `int8` sampai `int64`, `uint8` sampai `uint64`,
`float32`, `float64`, `string`, `bytes`, `datetime`, `json`.

Pilih tipe yang dipakai perangkat, bukan yang kamu inginkan. Nilai yang tidak cocok menjadi **Buruk**
dengan sebab `type_mismatch`. Untuk satuan atau tipe lain, pakai `scale` atau titik hasil hitungan.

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

## Pengaturan dan alamat per protokol

Contoh berikut adalah bentuk koneksi di **Konfigurasi**, tanpa `id` dan `asset`. Di form, nama yang sama
menjadi isian. Alamat yang memuat `:`, `|`, atau `/` ditulis dalam tanda kutip.

Kebanyakan protokol ini tidak punya kata sandi dan enkripsi: tempatkan mesin di jaringan sendiri.
Semuanya baru diuji dengan simulator.

### Simulator (sim)

Sinyal tanpa mesin: `sine`, `ramp`, `counter`, `toggle`, `constant`, `random`.

```
sine:amplitude=1500,offset=1500,period_s=20
counter:step=1
toggle:period_s=15
sine:amplitude=10,fault=bad      selalu buruk, untuk menguji pembaca data
```

### Siemens S7 (s7)

1. Untuk S7-1200 dan S7-1500, izinkan akses PUT/GET di PLC, dan matikan "Optimized block access" pada
   setiap data block yang dibaca.
2. Isi `host`, `rack` (bawaan 0), dan `slot` (bawaan 1; S7-300 biasanya 2).

```
connector: s7
s7: { host: 192.0.2.10, rack: 0, slot: 1 }
points:
  - { path: speed, address: DB10.DBD4, type: float32 }
  - { path: running, address: DB10.DBX4.0, type: bool }
  - { path: name, address: DB10.DBB20/16, type: string }
```

```
DB10.DBX4.2    bool
DB10.DBB4      int8 atau uint8
DB10.DBW4      int16 atau uint16
DB10.DBD4      int32, uint32, atau float32
DB10.DBB20/16  STRING 16 karakter
M20.0  MW20  I0.1  Q1.3    flag, input, output
```

Tipe 64 bit dan `S5Time` tidak didukung.

### Modbus TCP dan RTU (modbus)

`byte_order`, `word_order`, dan `address_base` tidak punya bawaan yang aman: ambil dari manual
perangkat. `address_base` diisi 0 atau 1, sesuai cara manual menghitung.

```
connector: modbus
modbus: { transport: tcp, host: 192.0.2.9, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }
points:
  - { path: power, address: 'hr:100', type: float32 }
  - { path: running, address: 'hr:102.3', type: bool }
```

Lewat jalur serial (lihat juga "Jalur serial"):

```
connector: modbus
modbus: { transport: rtu, device: /dev/ttyUSB0, baud: 19200, parity: even, stop_bits: 1, unit_id: 1, byte_order: big, word_order: big, address_base: 0 }
points:
  - { path: power, address: 'ir:5', type: uint16 }
```

```
co:1          coil (bool)
di:1          discrete input (bool)
hr:100        holding register; tipe 32 bit memakai dua, 64 bit empat
hr:100.3      bit 3 dari register (bool)
hr:300/8      teks dalam 8 register
ir:5          input register
```

`max_registers_per_read` (125) dan `max_gap` (0) mengatur cara register berdekatan dibaca sekaligus.

### OPC UA (opcua)

```
connector: opcua
opcua: { endpoint: 'opc.tcp://192.0.2.8:4840' }
points:
  - { path: speed, address: 'ns=2;s=Press1.Speed', type: float64 }
```

Alamatnya adalah node id, misalnya `ns=2;s=Press1.Speed` atau `ns=2;i=1234`. Bisa dicari dengan
menjelajah.

Dengan keamanan, pengguna, dan alarm:

```
opcua:
  endpoint: opc.tcp://192.0.2.8:4840
  security_policy: basic256sha256
  security_mode: sign_and_encrypt
  auth: user
  username: heptgon
  password: ${env:OPCUA_PASSWORD}
  client_certificate: /etc/heptgon/opcua/client.pem
  private_key: /etc/heptgon/opcua/client.key
  trust_store: /etc/heptgon/opcua/trusted
  application_uri: urn:heptgon:client
  alarms: { min_severity: 200 }
```

1. Letakkan sertifikat server di direktori `trust_store`. Server yang tidak ada di sana ditolak.
2. Percayai sertifikat klien milik gateway di server. `application_uri` harus tertulis di dalamnya.
3. Kunci privat harus file PEM tanpa kata sandi.
4. `auth` diisi `anonymous`, `user`, atau `certificate`. Pengguna butuh mode aman.

`sampling_ms` dan `publishing_ms` (1000) mengatur seberapa cepat server melaporkan perubahan.

### Mitsubishi (slmp)

1. Di software engineering, buka satu port TCP untuk SLMP (MC protocol) dengan kode binary.
2. Isi nomornya di `port`. Satu port yang dibuka mungkin hanya menerima satu klien.

```
connector: slmp
slmp: { host: 192.0.2.11, port: 5007 }
points:
  - { path: count, address: D100, type: int16 }
  - { path: running, address: M20, type: bool }
```

```
D100  W1F  R10  ZR1000    word; tipe 32 bit memakai dua
D200/16                   teks 16 byte
D100.A                    bit 10 dari word
M20  X1F  Y10  L5         bit
TN0  CN0                  timer, counter
```

`X`, `Y`, `B`, dan `W` heksadesimal; pada FX5 isi `xy_radix: octal`. Untuk CPU di belakang CPU lain, isi
`network`, `station`, dan `module_io`.

### Omron (fins)

```
connector: fins
fins: { host: 192.0.2.12 }
points:
  - { path: count, address: D100, type: int16 }
  - { path: alarm, address: D100.05, type: bool }
```

```
D100  CIO10  W10  H10  A448    word; tipe 32 bit memakai dua
D100.05                        bit 0 sampai 15
D200/16                        teks 16 byte
T5  C5                         timer, counter
```

Port-nya 9600 lewat TCP; `transport: udp` mengubahnya. Nilai BCD tidak dikonversi. Untuk NJ dan NX
pakai `eip`.

### EtherNet/IP (eip)

Isi `slot` (biasanya 0) untuk CPU ControlLogix di belakang modul Ethernet; kosongkan untuk CompactLogix
dan Omron.

```
connector: eip
eip: { host: 192.0.2.13, slot: 0 }
points:
  - { path: speed, address: Motor.Speed, type: float32 }
  - { path: count, address: 'Program:Main.Count', type: int32 }
```

```
Speed  Motor.Speed       tag, anggota struktur
Line[3].Count            elemen array
Program:Main.Count       tag program
Status.5                 bit 5 dari integer (bool)
```

Tipenya harus sama dengan di kontroler: `INT` adalah `int16`, `DINT` `int32`, `REAL` `float32`.

### Beckhoff (ads)

1. Di sistem TwinCAT, tambahkan static route untuk gateway: alamat IP dan AMS net id-nya, yaitu alamat
   IP diikuti `.1.1` kecuali `source_net_id` diisi.
2. Isi `host` dan `target_net_id`. Untuk TwinCAT 2 juga `target_port: 801`.

```
connector: ads
ads: { host: 192.0.2.14, target_net_id: 192.0.2.14.1.1 }
points:
  - { path: speed, address: MAIN.speed, type: float64 }
```

Alamatnya nama symbol lengkap: `MAIN.speed`, `GVL.motor.temperature`, `MAIN.values[3]`.

### Keyence (hostlink)

```
connector: hostlink
hostlink: { host: 192.0.2.15, port: 8501 }
points:
  - { path: count, address: DM100, type: int16 }
  - { path: running, address: MR1201, type: bool }
```

`DM`, `EM`, `FM`, `ZF`, `TM`, dan `W` adalah word, `DM110.3` satu bit dari word. `R`, `MR`, `LR`, `CR`,
`B`, dan `VB` adalah bit: `MR1215` berarti kanal 12, bit 15.

### Panasonic (mewtocol)

Port-nya sesuai pengaturan di PLC. `station` 1 sampai 99.

```
connector: mewtocol
mewtocol: { host: 192.0.2.16, port: 9094, station: 1 }
points:
  - { path: count, address: DT100, type: int16 }
  - { path: running, address: R10A, type: bool }
```

`DT`, `LD`, `FL`, `WX`, `WY`, `WR`, dan `WL` adalah word, `DT110.3` satu bit. `X`, `Y`, `R`, dan `L`
adalah kontak: `R10A` berarti word 10, bit 10.

### IEC 60870-5-104 (iec104)

```
connector: iec104
interval_ms: 10000
iec104: { host: 192.0.2.17, common_address: 1 }
points:
  - { path: breaker, address: '100', type: bool }
  - { path: power, address: '400', type: float32 }
```

Alamatnya adalah information object address. Setiap pembacaan meminta semua nilai dari station, jadi
pilih interval panjang. Single dan double point adalah `bool`, nilai scaled `int16`, normalised dan
short float `float32`, counter `int32`.

### KNX (knx)

Untuk nilai gedung dan utilitas lewat interface atau router KNXnet/IP.

```
connector: knx
knx: { host: 192.0.2.30, read_at_start: true }
points:
  - { path: room/temperature, address: 3/1/10, type: float32 }
  - { path: pump/running, address: 1/2/3, type: bool }
```

- Alamatnya adalah group address dari proyek ETS: `main/middle/sub`.
- Tipe dipilih menurut ukuran nilai: `bool` untuk 1 bit, `uint8` untuk 1 byte, `float32` untuk
  floating point 2 byte dan 4 byte, `int32` atau `uint32` untuk counter 4 byte, `string` untuk teks.
- Nilai datang saat ada telegram di bus. Sebelum itu titik berstatus **Buruk**. Dengan
  `read_at_start: true` gateway bertanya sekali untuk tiap group setelah tersambung; objek hanya
  menjawab jika read flag-nya aktif di ETS.
- Gateway tidak bisa menulis ke bus. Ia memakai satu tunnel dari interface.
- KNX Secure tidak didukung. Baru diuji dengan simulator buatan proyek ini.

### DNP3 (dnp3), eksperimental

```
connector: dnp3
dnp3: { host: 192.0.2.18, outstation_address: 10, master_address: 1 }
points:
  - { path: level, address: 'ai:0', type: float32 }
  - { path: pump, address: 'bi:0', type: bool }
```

`bi` dan `bo` biner, `ai` dan `ao` analog, `counter` penghitung. Outstation yang memilih format angka;
kalau pecahannya terpotong, atur variasi float di sana.

### M-Bus (mbus)

Lewat gateway M-Bus ke TCP yang transparan atau jalur serial. Meter berbaterai mungkin hanya
mengizinkan sedikit pembacaan per hari.

```
connector: mbus
interval_ms: 60000
mbus: { host: 192.0.2.19, port: 10001 }
points:
  - { path: energy, address: '1:0', type: float64 }
```

`1:0` berarti meter dengan alamat primer 1 dan record pertama jawabannya. Nilai datang dalam satuan
dasar (Wh, m3, W, derajat C); pakai `float64`.

### BACnet/IP (bacnet)

```
connector: bacnet
bacnet: { host: 192.0.2.20 }
points:
  - { path: room, address: 'analog-input:1', type: float32 }
```

Alamatnya tipe objek dan nomornya: `analog-input:1` atau `ai:1`, juga `ao`, `av`, `bi`, `bo`, `bv`, `mi`,
`mo`, `mv`. Real adalah `float32`, biner `bool`, multi-state `uint32`.

### SNMP (snmp)

```
connector: snmp
snmp: { host: 192.0.2.21, username: heptgon, auth_password: '${env:SNMP_AUTH}', priv_password: '${env:SNMP_PRIV}' }
points:
  - { path: uptime, address: 1.3.6.1.2.1.1.3.0, type: uint32 }
```

Alamatnya nomor objek, bukan namanya. Untuk versi 2c isi `version: v2c` dan `community`; dikirim tanpa
enkripsi. Kata sandi yang salah tampak sebagai timeout.

### MTConnect (mtconnect)

```
connector: mtconnect
mtconnect: { host: 192.0.2.22, port: 5000 }
points:
  - { path: x, address: Xposition, type: float64 }
```

Alamatnya `dataItemId`. `device` membatasi ke satu perangkat dari agent itu.

### MQTT (mqtt)

Mengambil nilai dari pesan yang dikirim pihak lain ke broker.

```
connector: mqtt
mqtt: { url: 'mqtt://192.0.2.23:1883' }
points:
  - { path: temp, address: 'plant/line1/temp|/value', type: float64 }
```

Alamatnya topic, lalu `|` dan tempatnya di pesan JSON. Tanpa `|`, seluruh pesan menjadi nilainya. `+`
dan `#` boleh dipakai. Topic dengan enterprise milik gateway ini sendiri dan `spBv1.0` ditolak, karena
bisa membuat putaran.

### Sparkplug B (sparkplug)

```
connector: sparkplug
sparkplug: { url: 'mqtt://192.0.2.23:1883', group_id: plant, edge_node_id: node1 }
points:
  - { path: temp, address: 'press01|Temperature', type: float64 }
```

Alamatnya `metric`, atau `device|metric`. Setelah mulai, belum ada nilai sampai edge node mengirim
birth-nya lagi: nyalakan ulang, atau minta rebirth dari host-nya.

### HTTP (http)

```
connector: http
http: { url: 'https://192.0.2.24/api/status', bearer_token: '${env:PRESS_TOKEN}' }
points:
  - { path: temp, address: '/press/temp', type: float64 }
```

Membaca dokumen JSON dengan `GET`. Alamatnya JSON pointer: `/press/temp`, `/items/0/count`. Kata sandi
dan token butuh `https`.

### File (file)

Membaca file `.csv` atau `.json` yang ditulis program lain.

1. Buat direktorinya satu kali. Gateway hanya membaca file dari sana.

```
sudo install -d -o root -g heptgon -m 0750 /var/lib/heptgon-ingest
```

2. Beri program lain itu hak menulis ke satu direktori di bawahnya.
3. Sebutkan filenya:

```
connector: file
file: { name: line1/values.csv }
points:
  - { path: temp, address: temperature, type: float64 }
```

Pada file `.csv`, baris pertama menamai kolom dan baris lengkap terakhir yang dibaca; alamatnya nama
kolom. Pada file `.json`, alamatnya JSON pointer. Isi `stale_after_s` supaya ketahuan kalau penulisnya
berhenti.

### Rekam dan putar ulang

Putar ulang sinyal yang direkam untuk mencoba skrip, alarm, dan dasbor dengan data nyata.

1. Rekam: tambahkan output file dengan `format: csv` (lihat bagian output file CSV dan Parquet). Tiap
   file yang ditulisnya adalah satu rekaman.
2. Salin satu file ke direktori ingest di gateway yang memutarnya.
3. Sebutkan dengan `replay: true`:

```yaml
connector: file
file: { name: recordings/monday.csv, replay: true }
points:
  - { path: temp, address: 'line1:temp', type: float64 }
  - { path: running, address: 'running', type: bool }
```

Alamatnya nama titik seperti di rekaman, atau `asset:titik` kalau rekaman berisi titik yang sama dari
beberapa asset. Baris diputar dengan jarak waktu seperti saat direkam, dan satu detik setelah baris
terakhir rekaman mulai lagi. Kualitas `bad` atau `uncertain` ikut diputar. Sebelum baris pertama
suatu titik, nilainya buruk. Rekaman paling besar 16 MiB dan dibaca saat koneksi mulai.

Nilai putar ulang diterbitkan seperti nilai langsung, dengan waktu saat diputar. Beri koneksinya asset
sendiri, supaya tidak ada yang mengiranya data mesin.

### Database SQL (plugin), eksperimental

Membaca satu baris dari PostgreSQL. Programnya sudah ada di paket.

1. Buat pengguna database yang hanya boleh `select` dari tabel itu.
2. Tulis query yang menghasilkan tepat satu baris. Alamat titik adalah nama kolom.

```
connector: plugin
plugin:
  path: /usr/lib/heptgon/plugins/heptgon-plugin-sql
  settings:
    host: db.example
    database: plant
    user: heptgon
    query: select speed, state from press_status where id = 1
  secrets: { password: '${env:DB_PASSWORD}' }
points:
  - { path: speed, address: speed, type: float64 }
  - { path: state, address: state, type: string }
```

### Jalur serial

Modbus RTU memakai jalur serial, begitu juga Host Link, MEWTOCOL, M-Bus, dan DNP3 dengan `device`
sebagai ganti `host` dan `port`:

```
connector: mbus
interval_ms: 60000
mbus: { device: /dev/ttyUSB0, baud: 2400, parity: even, stop_bits: 1 }
points:
  - { path: energy, address: '1:0', type: float64 }
```

1. Izinkan layanan memakai port: pasang file ini, tulis perangkatmu di dalamnya, lalu nyalakan ulang.

```
sudo install -D -m 644 /usr/share/doc/heptgon/modbus-rtu.conf.example /etc/systemd/system/heptgond.service.d/modbus-rtu.conf
sudoedit /etc/systemd/system/heptgond.service.d/modbus-rtu.conf
sudo systemctl daemon-reload && sudo systemctl restart heptgond
```

2. Sebaiknya pakai nama dari `/dev/serial/by-id/`: tetap sama setelah komputer dinyalakan ulang.
3. Isi `baud`, `parity`, dan `stop_bits` seperti di perangkat. Jalurnya memakai 8 bit data.
4. Pakai satu port untuk satu koneksi saja.

Jalur serial belum diuji dengan perangkat asli.

### Inventaris perangkat

Heptgon bisa menanyakan identitas perangkat: pembuat, model, firmware, nomor seri, dan nama. Hanya
membaca.

| Protokol | Syarat di perangkat |
|---|---|
| Siemens S7 | akses PUT/GET, sama seperti membaca nilai |
| EtherNet/IP | tidak ada syarat tambahan |
| Modbus TCP | "read device identification" (fungsi 43/14); banyak perangkat tidak punya |
| Mitsubishi, Omron, Beckhoff | tidak ada syarat tambahan |
| OPC UA | server menjawab tentang dirinya, bukan tentang mesin di belakangnya |
| SNMP | objek `system`; pembuat, firmware, dan nomor seri memerlukan ENTITY-MIB |

Protokol lain, dan jalur serial, tidak bisa.

Di halaman Koneksi (Engineer), buka **Inventaris perangkat**, lalu **Baca identitas perangkat** dan
**Unduh inventaris sebagai CSV**. Tanpa halaman web: `heptgonctl inventory > inventory.csv`.

Teksnya berasal dari perangkat. Anggap sebagai pengakuan, bukan bukti. Permintaan ini baru diuji
terhadap simulator, bukan peralatan asli.

### Mencari perangkat di jaringan

Sebelum menulis koneksi, Heptgon bisa melihat pengendali mana yang menjawab:

```
heptgonctl discover 192.168.1.0/24 > found.csv
```

Jalankan hanya pada jaringan yang boleh Anda periksa, sebaiknya saat lini berhenti: sebagian
perangkat lama bereaksi buruk terhadap pemeriksaan apa pun.

Satu alamat diperiksa pada satu waktu, ada jeda 500 ms sebelum tiap koneksi, dan hanya membaca. Satu
kali jalan mencakup satu jaringan privat paling besar /24; jaringan penuh butuh beberapa menit. Yang
dicoba: Modbus (502), S7 (102), EtherNet/IP (44818), Mitsubishi (5007), Omron lewat TCP (9600), dan
port OPC UA (4840) hanya dicatat terbuka. `--protocol s7,modbus` untuk sebagian saja,
`--port modbus=1502` untuk port lain, `--delay-ms 2000` lebih halus. Tidak ada tombol untuk ini di
halaman web, dan agen tidak bisa melakukannya.

## Kata sandi

Config tidak pernah berisi kata sandi, hanya rujukannya.

1. Di bawah isian kata sandi, pilih tombol untuk mengisi yang baru.
2. Isi **Nama penyimpanan** dan **Kata sandi baru**, lalu **Simpan kata sandi**.
3. Isian sekarang merujuk ke sana. Simpan form dan terapkan.

Kata sandi tidak bisa dibaca kembali. Untuk mengganti, simpan dengan nama baru lalu terapkan.

### Tanpa halaman web

Di file config, kata sandi adalah rujukan: `${file:/path}` untuk file atau `${env:NAMA}` untuk variabel
layanan. Filenya harus milik pengguna `heptgon` dengan mode 0600:

```
sudo install -d -o root -g heptgon -m 0750 /etc/heptgon/secrets
sudo install -o heptgon -g heptgon -m 0600 broker-password /etc/heptgon/secrets/broker-password
```

Lalu tulis `password: ${file:/etc/heptgon/secrets/broker-password}`. Rujukan baru harus ditambahkan ke
file di gateway oleh administrator; halaman hanya menerima yang sudah ada di sana dan yang disimpan
lewat halaman. Setelah isi file kata sandi diubah, jalankan `sudo systemctl restart heptgond`.

## Mengolah nilai

Tambahkan ini pada titik di form atau di **Konfigurasi**.

### Kualitas dan sebabnya

- `comm_failure`: tidak tersambung ke perangkat.
- `timeout`: perangkat tidak menjawab tepat waktu.
- `type_mismatch`: nilainya tidak cocok dengan `type`, atau lebih besar dari 256 KiB.
- `source_reported`: perangkat sendiri menyatakan nilainya tidak ada atau salah.
- `non_finite`: hasilnya bukan angka, misalnya setelah dibagi nol.
- `stale`: tidak ada yang baru dari sumber selama `stale_after_s`. Titiknya **Tidak pasti**.
- `config_error`: titiknya tidak cocok dengan perangkat. Periksa alamatnya.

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

### Skrip olah sinyal

Kalau expression tidak cukup, sebuah titik bisa dihitung oleh skrip pendek yang Anda tulis. Skrip ini
berbentuk fungsi: input bernama masuk, satu nilai keluar. Skrip tidak bisa membaca file, memakai
jaringan, atau mengubah apa pun di perangkat.

Administrator menyalakan skrip di file konfigurasi, dengan `node.allow_scripts: true`. Halaman web
tidak bisa menyalakannya.

```yaml
node:
  allow_scripts: true               # hanya di file konfigurasi

connections:
  - id: line1
    points:
      - path: energy_kwh
        type: float64
        script:
          inputs: { power: power_kw, run: meter:running }
          code: |
            fn kwh(kw, seconds) { kw * seconds / 3600 }
            state total = 0;
            if run > 0 { total = total + kwh(power, dt); }
            total
```

Di halaman web, buka koneksinya, lalu di tabel titik pakai **Skrip** pada baris titiknya. Beri nama
tiap input dan titik yang dibacanya, tulis kodenya, dan isi nilai contoh. **Coba skrip** menjalankannya
pada nilai itu tanpa menyimpan atau membaca apa pun. **Tambah input**, **Hapus skrip**, dan **Tutup
skrip** sesuai namanya. Simpan perubahan seperti biasa; daftar aktivitas mencatatnya.

Bahasanya:

- `let x = a * 2;` memberi nama pada nilai. `x = x + 1;` mengubahnya.
- `state total = 0;` menyimpan nilai dari satu jalan ke jalan berikutnya. Mulai lagi dari awal saat
  gateway di-restart atau koneksinya dimuat ulang.
- `dt` adalah jumlah detik sejak jalan terakhir; nilainya 0 pada jalan pertama dan setelah input buruk.
- `if a > 10 { 1 } else if a > 5 { 2 } else { 3 }`.
- `fn scale(v, k) { v * k }` adalah fungsi buatan sendiri. Ia bisa memanggil fungsi di atasnya, bukan
  dirinya sendiri.
- `abs`, `round`, `floor`, `ceil`, `sqrt`, `exp`, `ln`, `min`, `max`, `pow`, operator milik
  `expression`, dan komentar setelah `//`.
- Baris terakhir adalah nilai titik.

Tidak ada loop. Skrip paling banyak 4096 karakter, 16 input, dan 10.000 operasi sekali jalan. Input
buruk, hasil yang bukan angka, atau operasi terlalu banyak memberi nilai buruk, dan state tetap
seperti semula. Skrip jalan sekali setiap interval titik.

### OEE dan downtime

Gateway bisa menghitung seberapa baik mesin berproduksi dari tiga atau empat sinyalnya. Tiap titik
memberi satu angka.

```yaml
- { path: shift/oee, type: float64,
    oee: { running: running, total: parts, good: parts_ok, reset: shift_no,
           ideal_cycle_s: 2.5, value: oee } }
- { path: shift/downtime_s, type: float64,
    oee: { running: running, total: parts, reset: shift_no, ideal_cycle_s: 2.5, value: down_s } }
```

| `value` | Isi titik |
|---|---|
| `availability` | waktu jalan dibagi seluruh waktu |
| `performance` | semua produk kali `ideal_cycle_s`, dibagi waktu jalan |
| `quality` | produk bagus dibagi semua produk |
| `oee` | produk bagus kali `ideal_cycle_s`, dibagi seluruh waktu |
| `run_s`, `down_s` | detik jalan, detik berhenti |
| `stops` | berapa kali mesin berubah dari jalan ke berhenti |

- Rasionya antara 0 dan 1. `performance` di atas 1 berarti `ideal_cycle_s` terlalu panjang.
- `running` bernilai true atau bukan nol selama mesin berproduksi. `total` dan `good` adalah counter
  mesin; counter yang kembali ke nol tetap diikuti. Tanpa `good`, semua produk dianggap bagus.
- `reset` sinyal apa saja; saat nilainya berubah, misalnya ke nomor shift berikutnya, semua hitungan
  mulai dari nol. Istirahat terencana tidak dikurangkan: ia terhitung waktu berhenti.
- Waktu dan produk selama ada sinyal buruk tidak dihitung.
- Hitungan disimpan di memori. Mulai lagi dari nol saat gateway di-restart atau koneksinya dimuat
  ulang.

### Alarm batas nilai

Untuk sumber yang tidak punya alarm sendiri (Modbus, S7, dan lain-lain), gateway bisa membuatnya dari
nilai titik angka:

```
- { path: temp, address: '40001', type: float64,
    alarm: { high: 80, low: 10, hysteresis: 2, severity: 700 } }
```

- Alarm `high` aktif saat nilai di atas `high`, dan selesai saat nilai turun sampai `high` dikurangi
  `hysteresis`. `low` kebalikannya.
- Isi `high`, `low`, atau keduanya. `severity` 1 sampai 1000, bawaannya 500.
- Hanya nilai baik (`good`) yang diperiksa, sebelum deadband.
- Alarmnya muncul di halaman **Alarm** dan diterbitkan sebagai kejadian, seperti alarm dari sumber.
  Di tabel titik, tambahkan lewat **Kolom**.
- Setelah konfigurasi dimuat ulang, alarm yang masih berlaku dilaporkan lagi.

### Program sendiri (processors), eksperimental

Untuk hitungan atas beberapa sinyal yang tidak bisa dikerjakan fungsi di atas. Administrator memasang
programnya di `/usr/lib/heptgon/plugins`, milik root. Program berjalan dengan hak layanan gateway, jadi
pasang hanya yang kamu percaya. Lalu tambahkan ini pada koneksi di **Konfigurasi**:

```
processors:
  - id: health
    path: /usr/lib/heptgon/plugins/health.py
    settings: { threshold: '80' }
    interval_ms: 1000
    inputs: [temp, current, 'meter:power']
    outputs:
      - { path: health/score, type: float64 }
      - { path: health/alert, type: bool }
```

Program menerima nilai terakhir tiap masukan sekali setiap `interval_ms`. Hasilnya adalah titik seperti
yang lain. Kalau program gagal atau terlalu lambat, titiknya **Buruk** dan program dijalankan lagi.
Contoh dalam Python ada di `examples/processors/health.py` pada kode sumber Heptgon.

### Template

Untuk beberapa mesin yang sama, tulis titiknya sekali. Tiap koneksi menyebut `template` dan mengisi
`params`-nya:

```
templates:
  press:
    points:
      - { path: temperature, address: 'D{base}', type: int16, unit: degC }
      - { path: running, address: 'M{bit}', type: bool }
connections:
  - { id: press01, connector: slmp, asset: line1/press01, slmp: { host: 192.0.2.10, port: 5007 }, template: press, params: { base: '100', bit: '10' } }
  - { id: press02, connector: slmp, asset: line1/press02, slmp: { host: 192.0.2.11, port: 5007 }, template: press, params: { base: '200', bit: '20' } }
```

`{nama}` diganti di `path`, `address`, dan `description`. Form koneksi seperti ini mengubah
`params`-nya; template-nya sendiri diubah di **Konfigurasi**.

## Tujuan dan topic

Beberapa tujuan bisa berjalan bersamaan. Masing-masing punya antrean sendiri, jadi satu yang mati tidak
menahan yang lain.

Form terdiri dari tiga langkah: **Identitas**, **Alamat tujuan**, dan **Antrean**, dan hanya menampilkan
isian untuk `type` yang dipilih. Isian yang jarang diubah ada di **Pengaturan lain**.

1. Buka **Tujuan** dan pilih **Tambah tujuan**.
2. Isi `id` dan pilih `type`. Tiap jenis dijelaskan di bawah.
3. Isi alamat dan data masuknya.
4. Pilih `queue.overflow`: `drop_oldest` menyimpan data terbaru, `drop_newest` menyimpan yang lama.
5. **Simpan ke draf**, **Periksa**, terapkan.
6. Lihat di **Tujuan** bahwa sudah tersambung dan tidak ada nilai yang menunggu.

TLS sama di semua jenis: `ca_file` untuk certificate authority sendiri, `client_cert_file` dan
`client_key_file` kalau pihak sana meminta sertifikat.

### MQTT dengan JSON (mqtt-json)

```
- id: uns
  type: mqtt-json
  url: mqtts://broker.example:8883
  username: gateway01
  password: ${env:MQTT_PASSWORD}
  queue: { overflow: drop_oldest }
```

`mqtt://` tanpa TLS, `mqtts://` dengan TLS. Pengaturan lain: `mqtt_version` (`'3.1.1'` atau `'5'`), `qos`
(0 atau 1), `retain`, `client_id`, `heartbeat_s` (30).

Password lewat `mqtt://` ke host lain ditolak, karena siapa pun di jalurnya bisa membacanya. Pakai
`mqtts://`, atau, jika Anda menerima risikonya, set `allow_password_without_tls: true` di entri itu.
Ini juga berlaku untuk koneksi `mqtt` dan `sparkplug` serta `fleet` di web UI. Topic yang diterbitkan:

```
enterprise/site/line/asset/data/point      nilai, retained
enterprise/site/line/asset/meta/point      satuan dan deskripsi
enterprise/site/line/asset/event/type      kejadian dan alarm
enterprise/site/_heptgon/gateway/status    status gateway
```

Bentuk nilainya:

```
{"v":12000.0,"q":"good","ts":"2026-12-12T08:10:01.123Z","seq":48213,"ep":"9f3c2a1b4d5e6f70","replay":false}
```

- Periksa `q` sebelum memakai `v`: nilai buruk berisi `null`, dan `qr` memberi sebabnya.
- `ts` adalah waktu nilai itu, dalam UTC.
- `replay` bernilai true untuk nilai yang sempat menunggu di antrean. Pesan itu tidak retained.
- Pesan yang sama bisa datang dua kali. Topic, `ep`, dan `seq` bersama-sama membedakan salinannya.

### Sparkplug B (mqtt-sparkplug)

Untuk sistem SCADA yang mengerti Sparkplug.

```
- id: scada
  type: mqtt-sparkplug
  url: mqtt://broker.example:1883
  group_id: plant
  primary_host_id: scada1
  queue: { overflow: drop_oldest }
```

- `group_id` bawaannya enterprise dan site, `edge_node_id` bawaannya `id` gateway. Tiap aset menjadi
  device, tiap titik menjadi metric.
- Dengan `primary_host_id`, tidak ada yang dikirim sampai host itu online. Kosongkan kalau ragu.
- Host boleh meminta rebirth. Perintah lain diabaikan.
- Alarm tidak dikirim lewat Sparkplug.

### HTTPS (http-push)

Mengirim pesan JSON lewat permintaan POST, berupa daftar `topic` dan `payload`.

```
- id: ingest
  type: http-push
  url: https://ingest.example.com/v1/uns
  password: ${env:INGEST_TOKEN}
  queue: { overflow: drop_oldest }
```

- `password` tanpa `username` dikirim sebagai bearer token, dengan `username` sebagai basic.
- Pihak sana menjawab kode 2xx kalau data sudah disimpan. Setelah 400, 413, atau 422 pesan yang ditolak
  dibuang; setelah jawaban lain pesannya dikirim lagi.

### Kafka (kafka)

```
- id: stream
  type: kafka
  url: kafkas://broker.example:9093
  topic: heptgon
  sasl: scram-sha-512
  username: heptgon
  password: ${env:KAFKA_PASSWORD}
  queue: { overflow: drop_oldest }
```

- Topic-nya harus sudah ada. Penggunanya butuh hak `Write` dan `Describe` pada topic itu.
- `sasl` diisi `plain`, `scram-sha-256`, atau `scram-sha-512`. `kafka://` tanpa TLS dan tanpa masuk.
- Kunci record adalah topic MQTT, isinya pesan JSON.
- Baru diuji dengan Apache Kafka tanpa TLS.

### InfluxDB (influxdb)

```
- id: influx
  type: influxdb
  url: https://influx.example:8086/api/v2/write?org=plant&bucket=uns
  password: ${env:INFLUX_TOKEN}
  queue: { overflow: drop_oldest }
```

Measurement-nya `heptgon` dengan tag `asset` dan `point`. Angka ada di field `value`, yang lain di
`value_bool` atau `value_text`. Diuji dengan InfluxDB 2.7.

Form web menanyakan **Versi InfluxDB** dan **Cara masuk**, lalu menuliskan URL-nya:

```
1.x   https://HOST:8086/write?db=DATABASE                  nama pengguna dan kata sandi
2.x   https://HOST:8086/api/v2/write?org=ORG&bucket=BUCKET token API
3.x   https://HOST:8181/api/v2/write?bucket=DATABASE       token API
```

Kalau memakai token, kosongkan `username`: `password` berisi tokennya. Baru diuji dengan 2.7.

### PostgreSQL dan TimescaleDB (postgresql)

1. Buat tabel dan pengguna yang hanya boleh menambah data:

```
create table heptgon_samples (
  time       timestamptz      not null,
  asset      text             not null,
  point      text             not null,
  value      double precision,
  value_bool boolean,
  value_text text,
  quality    text             not null,
  seq        bigint           not null,
  epoch      text             not null,
  unique (asset, point, time, epoch, seq)
);
grant insert on heptgon_samples to heptgon;
```

2. Tambahkan tujuannya:

```
- id: db
  type: postgresql
  url: postgresql://db.example:5432/plant
  username: heptgon
  password: ${env:DB_PASSWORD}
  table: heptgon_samples
  queue: { overflow: drop_oldest }
```

TLS wajib; `?sslmode=disable` di akhir `url` mematikannya. TimescaleDB belum diuji.

### SQL Server dan Azure SQL (mssql)

SQL Server 2016 atau lebih baru, dengan compatibility level database 130 atau lebih tinggi.

1. Buat tabel, indeks, dan login yang hanya boleh menambah data:

```
create table dbo.heptgon_samples (
  time       datetimeoffset(3) not null,
  asset      nvarchar(255)     not null,
  point      nvarchar(255)     not null,
  value      float,
  value_bool bit,
  value_text nvarchar(max),
  quality    nvarchar(16)      not null,
  seq        bigint            not null,
  epoch      nvarchar(32)      not null
);
create unique index heptgon_samples_once on dbo.heptgon_samples (asset, point, time, epoch, seq)
  with (ignore_dup_key = on);
grant insert on dbo.heptgon_samples to heptgon;
```

Indeks dengan `ignore_dup_key` wajib ada: tanpanya, sampel yang dikirim ulang akan ditolak.

2. Tambahkan output:

```
- id: sqlserver
  type: mssql
  url: mssql://db.example:1433/plant
  username: heptgon
  password: ${env:DB_PASSWORD}
  table: dbo.heptgon_samples
  queue: { overflow: drop_oldest }
```

TLS wajib. Sebutkan certificate authority server dengan `ca_file`; CA itu dipercaya selain CA
milik sistem. `?sslmode=disable` di akhir `url` mematikan TLS, dan password lalu bisa dibaca di
jaringan. Sertifikat klien dan login Windows tidak didukung. Diuji dengan SQL Server 2022. Azure
SQL belum diuji.

### File CSV dan Parquet, serta S3 (file)

```
- id: hist
  type: file
  url: file:///var/lib/heptgon/export
  format: parquet
  rotate_s: 3600
  queue: { overflow: drop_oldest }

- id: lake
  type: file
  url: s3://plant-data/line1
  region: eu-central-1
  username: AKIAEXAMPLE
  password: ${env:S3_SECRET}
  queue: { overflow: drop_oldest }
```

| Kunci | Arti |
|---|---|
| `url` | `file:///folder`, atau `s3://bucket` dengan folder opsional |
| `format` | `csv` (bawaan) atau `parquet` |
| `rotate_s` | File diselesaikan sekian detik setelah sampel pertamanya: 10 sampai 86400, bawaan 300 |
| `region` | Wajib untuk `s3://` |
| `s3_endpoint` | Server lain dengan API S3, misalnya `https://minio.plant:9000` |
| `username`, `password` | Untuk `s3://`: access key id dan secret key. Kunci itu cukup punya `s3:PutObject` |

Kolomnya `time`, `asset`, `point`, `value`, `value_bool`, `value_text`, `quality`, `seq`, dan
`epoch`. File juga diakhiri saat sampel terkumpul mencapai 32 MiB. Namanya diawali id output dan
waktu file diselesaikan.

Sampel diakui setelah tersimpan aman (sync) di spool, yaitu `spool/ID` di bawah folder state
(`/var/lib/heptgon`). Selama file belum bisa disimpan, output dianggap terputus, file disimpan dan
dicoba lagi, dan sampel baru menunggu di antrean. File di spool tetap ada jika output dihapus.

- Setelah gangguan, satu sampel bisa ada di dua file. Buang duplikat berdasarkan `asset`, `point`,
  `time`, `epoch`, dan `seq`.
- Di CSV, nilai teks yang diawali `=`, `+`, `-`, atau `@` diberi `'` di depan agar tidak dijalankan
  spreadsheet sebagai formula. Parquet menyimpan teks apa adanya.
- Layanan hanya boleh menulis ke `/var/lib/heptgon`, yang hanya bisa dibaca pengguna `heptgon` dan
  root. Untuk folder lain, tambahkan `ReadWritePaths=` lewat `sudo systemctl edit heptgond`, dan
  beri pengguna `heptgon` hak tulis di sana.
- `s3_endpoint` dengan `http://` mengirim data tanpa TLS.
- S3 diuji dengan `versitygw`, server dengan API yang sama. AWS sendiri belum diuji.
### RabbitMQ dan broker AMQP 0-9-1 lain (amqp)

1. Buat penggunanya, lalu ikat (bind) sebuah antrean ke exchange. Pesan yang tidak punya antrean
   terikat dibuang oleh broker.
2. Tambahkan output:

```
- id: rabbit
  type: amqp
  url: amqps://rabbit.example:5671/plant
  username: heptgon
  password: ${env:AMQP_PASSWORD}
  exchange: amq.topic
  queue: { overflow: drop_oldest }
```

- Pesannya sama dengan JSON UNS. Routing key adalah topik dengan `.` sebagai ganti `/`, jadi ikat
  misalnya `enterprise.site.#`.
- Exchange harus sudah ada. Jika `exchange` tidak diisi, dipakai `amq.topic`. Path pada `url`
  adalah virtual host.
- Pesan diakui setelah dikonfirmasi broker, jadi setelah gangguan bisa sampai dua kali.
- Dengan `amqp://` tidak ada TLS, dan tidak bisa memakai username dan password: broker memakai
  `guest`, yang oleh RabbitMQ hanya diterima dari komputer yang sama. CA privat disebutkan dengan
  `ca_file`.
- Sertifikat klien tidak didukung. AMQP 1.0 adalah protokol yang berbeda dan tidak didukung.
- Diuji dengan RabbitMQ 4.

### Server OPC UA (opcua-server)

Untuk sistem SCADA atau MES yang membaca lewat OPC UA. Gateway menjadi servernya; sistem lain
tersambung dan membaca. Tidak ada yang bisa ditulis.

1. Buat sertifikat untuk server. Sertifikat harus menyebut application URI, yaitu `urn:heptgon:`
   diikuti node id:

```
openssl req -x509 -newkey rsa:2048 -nodes -days 825 -subj /CN=heptgon \
  -addext "subjectAltName=URI:urn:heptgon:edge-01,IP:192.0.2.10" \
  -keyout opcua.key -out opcua.pem
sudo install -m 0640 -g heptgon opcua.pem opcua.key /etc/heptgon/certs/
```

2. Tambahkan output, dengan alamat gateway di jaringan sistem tersebut:

```
- id: ua
  type: opcua-server
  url: opc.tcp://192.0.2.10:4840
  username: scada
  password: ${env:OPCUA_PASSWORD}
  server_cert_file: /etc/heptgon/certs/opcua.pem
  server_key_file: /etc/heptgon/certs/opcua.key
  queue: { overflow: drop_oldest }
```

3. Buka port di firewall hanya untuk sistem itu.
4. Di klien, pilih `Basic256Sha256`, sign and encrypt, serta username dan password. Percayai
   sertifikat gateway.

- Titik data ada di bawah `Objects`, dalam folder yang mengikuti topik:
  `enterprise/site/line/asset/point`.
- Klien mana pun yang punya password bisa membaca semua titik. Gateway tidak memeriksa sertifikat
  yang ditunjukkan klien.
- Titik muncul setelah nilai pertamanya. Setelah restart, server kosong sampai nilai datang.
- Hanya nilai terkini: tidak ada riwayat dan alarm.
- Baru diuji dengan klien dari pustaka `async-opcua`.

### AWS IoT Core

1. Buat thing beserta sertifikat di AWS. Policy-nya harus mengizinkan `iot:Connect` untuk client id itu,
   serta `iot:Publish` dan `iot:RetainPublish` untuk topic-mu.
2. Salin sertifikat dan kuncinya ke gateway, bisa dibaca grup `heptgon`.
3. Tambahkan tujuannya. `retain` harus mati: AWS menerima satu pesan retained per detik untuk tiap topic.

```
- id: aws
  type: mqtt-json
  url: mqtts://PREFIX-ats.iot.REGION.amazonaws.com:8883
  client_id: THING_NAME
  retain: false
  client_cert_file: /etc/heptgon/aws/client.pem
  client_key_file: /etc/heptgon/aws/client.key
  queue: { overflow: drop_oldest }
```

Pemulihan setelah jaringan putus lama belum terbukti dengan AWS.

### Azure

Belum diuji. Untuk broker MQTT di Event Grid pakai `mqtt-json` dengan `mqtt_version: '5'`, nama klien
sebagai `username`, dan sertifikat klien. Untuk Event Hubs pakai `kafka` dengan `sasl: plain`, pengguna
`$ConnectionString`, dan connection string sebagai kata sandi. IoT Hub tidak bisa: hanya menerima topic
miliknya sendiri.

### Antrean

```
queue:
  overflow: drop_oldest
  max_bytes: 2GiB
  max_age_s: 86400
  fsync: interval
  inflight: 32
  replay_max_msgs_per_s: 10000
```

- `max_bytes` (256 MiB) dan `max_age_s` (86400, satu hari): yang melewati batas dibuang dan dihitung.
- `fsync`: `interval` bisa kehilangan sekitar satu detik saat listrik mati, `always` tidak sama sekali,
  tetapi lambat dan membuat penyimpanan flash cepat aus. `never` menyerahkannya ke sistem.
- `inflight`: jumlah pesan dalam perjalanan. Naikkan ke 256 kalau antrean tumbuh padahal broker sehat.
- `replay_max_msgs_per_s`: kecepatan mengirim nilai tersimpan. Jaga jauh di atas jumlah nilai per
  detik.

### Katalog UNS

Katalog memuat apa yang diterbitkan gateway: setiap topic, tipe, dan satuannya. Katalog dibuat dari
file config. Tidak ada alamat perangkat atau kata sandi di dalamnya. Berikan kepada pengguna datanya.

Di halaman Tujuan, buka **Katalog UNS**, lalu **Unduh katalog sebagai CSV** atau
**Unduh katalog sebagai AsyncAPI**. Tanpa halaman web:

```
heptgonctl catalogue /etc/heptgon/heptgon.yaml > catalogue.csv
heptgonctl catalogue /etc/heptgon/heptgon.yaml --format asyncapi > asyncapi.json
```

## Periksa, terapkan, kembali

### Mengubah seluruh config

1. Buka **Konfigurasi**.
2. Ubah teksnya. Indentasi pakai spasi.
3. Pilih **Periksa**. Tampil apa yang akan ditambah, dihapus, atau dimulai ulang. Belum ada yang berubah.
4. Kalau perlu, isi **Catatan versi ini (opsional)**.
5. Pilih tombol terapkan. Kalau gateway tidak bisa memuat config baru, file lama dikembalikan.

Kalau file berubah sementara itu, pilih **Buka file baru** lalu salin perubahanmu.

### Bentuk config

```
node:
  id: edge-01
  enterprise: acme
  site: plant1
  hierarchy: [line, asset]
sinks:
  - id: uns
    type: mqtt-json
    url: mqtt://192.0.2.20:1883
    queue: { overflow: drop_oldest }
connections:
  - id: press01
    connector: s7
    asset: line1/press01
    interval_ms: 1000
    s7: { host: 192.0.2.10 }
    points:
      - { path: spindle/speed, address: DB10.DBD0, type: float32, unit: rpm }
```

`node` menamai gateway, `sinks` adalah tujuan, `connections` sumbernya. Nama yang salah atau tidak dikenal
adalah error, dan **Periksa** menunjukkan barisnya.

Draf hanya ada di browser: hilang kalau halaman ditutup atau dimuat ulang. Form yang mengubah satu entri
menghapus komentar di dalamnya.

### Kembali ke versi lama

1. Buka **Versi**. 50 versi terakhir disimpan.
2. Bandingkan versi dengan file sekarang.
3. Pilih **Pakai versi ini**, lalu periksa dan terapkan.

### Mengubah enterprise, site, atau hierarki

1. Ubah blok `node:` di **Konfigurasi** dan terapkan. Hierarki baru juga butuh path `asset` baru.
2. Administrator menjalankan `sudo systemctl restart heptgond`.

Semua topic pindah. Pesan retained lama tetap ada di broker.

`node.id` dan `node.api` tidak bisa diubah dari halaman: ubah `/etc/heptgon/managed/heptgon.yaml` sebagai
root, lalu nyalakan ulang.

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

### Berapa lama mengejar ketinggalan

Bagi jumlah nilai yang menunggu dengan kecepatan kirim dikurangi nilai baru per detik. Setelah 4 jam pada
500 nilai per detik, 7,2 juta menunggu; pada 10.000 per detik perlu sekitar 13 menit. Nilai baru menunggu
di belakang yang lama.

### Saat disk penuh

Nilai baru hilang dan dihitung, gateway tetap mengirim yang ada. Kosongkan ruang atau kecilkan
`max_bytes`. Sisakan ruang kosong sebesar yang boleh dipakai antrean.

## Jam

Waktu berasal dari gateway, kecuali sumber mengirim waktunya sendiri. Samakan gateway dan PLC pada
server waktu (NTP) yang sama. Agar diperingatkan saat jam gateway berbeda, tambahkan:

```
node:
  time: { ntp_server: 192.168.1.1 }
```

Heptgon hanya memperingatkan. Ia tidak pernah mengatur jam.

## Memantau gateway dari luar

Gateway menyediakan angkanya dalam format Prometheus, hanya di gateway itu sendiri:

```
sudo sh -c 'curl -s -H "Authorization: Bearer $(cat /var/lib/heptgon/api-token)" http://127.0.0.1:8080/metrics'
```

Pasang alarm untuk ini:

- `heptgon_sink_connected` bernilai 0 selama 5 menit: broker tidak terjangkau.
- `heptgon_queue_oldest_age_seconds` naik: data tidak terkirim.
- `heptgon_queue_dropped_total` naik: ada data hilang.
- `heptgon_connection_state` dengan `state="online"` bernilai 0: perangkat tidak terjangkau.
- `heptgon_clock_steps_total` naik: jamnya melompat.

Layanan mulai ulang sendiri kalau macet satu menit. Antreannya tetap ada.

### Pemberitahuan lewat webhook dan email

Gateway bisa memberi tahu sistem lain (misalnya lewat Teams, Slack, atau n8n yang menerima webhook)
saat ada masalah:

```
node:
  notify:
    url: https://hooks.example/heptgon
    token: ${env:HOOK_TOKEN}   # opsional, dikirim sebagai Bearer
    after_s: 60
```

Dikirim satu kali saat masalah mulai (`raised`) dan satu kali saat selesai (`cleared`): koneksi atau
tujuan putus lebih lama dari `after_s` detik, antrean terisi lebih dari 80%, dan sertifikat yang
hampir kedaluwarsa. Isinya JSON dengan `node`, `kind`, `target`, `state`, `message`, dan `ts`.
Kalau pengiriman gagal, dicoba lagi. `token` hanya boleh dengan `https` atau ke gateway itu sendiri.
Setelah gateway dimulai ulang, masalah yang masih ada dilaporkan lagi.

Bisa juga lewat email, sendiri atau bersama webhook:

```
node:
  notify:
    email:
      url: smtp://mail.example:587    # STARTTLS; smtps://...:465 untuk TLS langsung
      username: gateway
      password: ${env:MAIL_PASSWORD}
      from: gateway@example.com
      to: [ops@example.com]
```

Sambungan selalu terenkripsi, kecuali server email ada di gateway itu sendiri. Login hanya
`AUTH PLAIN`; server yang meminta OAuth2 belum bisa. Belum diuji dengan server email asli.

### Laporan kualitas data

Untuk bukti mutu data, misalnya saat serah terima:

```
sudo heptgonctl quality -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token > kualitas.csv
```

Satu baris per titik sejak gateway dimulai: jumlah pembacaan, persen baik, jumlah tidak pasti, buruk,
berapa kali basi, dan berapa kali menjadi buruk. Hitungannya kembali nol saat gateway dimulai ulang.

### Sertifikat yang hampir kedaluwarsa

Mulai 30 hari sebelum habis, gateway menulis satu baris peringatan di log, sekali sehari, untuk tiap
sertifikat yang disebut di konfigurasi: CA dan sertifikat klien milik tujuan dan koneksi, sertifikat
klien OPC UA, serta sertifikat server OPC UA. Metriknya
`heptgon_certificate_expiry_timestamp_seconds`, dan aturan alarm `HeptgonCertificateExpiring` ada di
berkas alarm. Sertifikat halaman web Heptgon tidak masuk metrik ini: `heptgon-ui` menulis
peringatannya sendiri di log (lihat "Memeriksa sertifikat").

### Grafik dengan Prometheus dan Grafana

Heptgon tidak memasang keduanya. Paketnya membawa berkas alarm, dashboard, dan contoh scrape di
`/usr/share/doc/heptgon/monitoring/`. Prometheus harus berjalan di gateway itu sendiri.

1. Buat token yang hanya bisa membaca angka. Jangan berikan kunci API ke Prometheus.

```
openssl rand -hex 32 | sudo tee /etc/heptgon/metrics-token >/dev/null
sudo chown root:heptgon /etc/heptgon/metrics-token
sudo chmod 0640 /etc/heptgon/metrics-token
```

2. Tambahkan ke config gateway, lalu `sudo systemctl restart heptgond`.

```
node:
  api:
    metrics_token_file: /etc/heptgon/metrics-token
```

3. Beri Prometheus salinan yang hanya bisa dibacanya, sebagai `/etc/prometheus/heptgon-metrics-token`.
4. Tambahkan job ini ke config Prometheus, salin `heptgon-alerts.yml` di sampingnya dan sebut di
   `rule_files`. Mulai ulang Prometheus.

```
scrape_configs:
  - job_name: heptgon
    static_configs:
      - targets: ["127.0.0.1:8080"]
    authorization:
      credentials_file: /etc/prometheus/heptgon-metrics-token
```

5. Di Grafana tambahkan Prometheus sebagai data source, lalu impor `heptgon-dashboard.json` dan pilih
   sumber itu.
6. Di Prometheus, target `heptgon` harus `UP`. Alarm tampil di sana; mengirimnya keluar perlu
   Alertmanager, yang tidak termasuk berkas ini.

Untuk melihat dari komputer lain, biarkan Grafana di `127.0.0.1` dan pakai tunnel:

```
ssh -L 3000:127.0.0.1:3000 user@gateway
```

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

Pengaturan lain: `ca_file` dan `topic_roots`, berupa daftar seperti `['acme/plant1']`. Pengguna broker cukup
bisa membaca `enterprise/site/_heptgon/#`. Gateway yang hanya mengirim Sparkplug tidak tampil.

### Banyak mesin

Jalankan satu gateway untuk tiap area atau line, masing-masing dengan `node.id` sendiri. Kalau satu mati,
hanya areanya yang hilang. Dua gateway tidak boleh menerbitkan aset yang sama, kecuali sebagai cadangan.

### Satu perubahan untuk banyak gateway

`deploy/fleet/apply.sh` menulis config beberapa gateway lewat SSH. Taruh yang sama untuk semua di satu
file dan yang khusus di filenya sendiri:

```
fleet/shared.yaml
fleet/gateways/line-a.yaml
fleet/gateways/line-b.yaml
fleet/inventory
```

`inventory` berisi satu baris `NAMA TUJUAN-SSH` untuk tiap gateway. Perintah pertama memeriksa semua
config dan menyebut apa yang akan berubah; yang kedua menulis dan memuat ulang satu per satu, dan
berhenti di kegagalan pertama.

```
./deploy/fleet/apply.sh fleet
./deploy/fleet/apply.sh --yes fleet
```

- Pengguna SSH perlu `sudo` tanpa kata sandi. Itu kendali penuh atas gateway: jaga kuncinya seperti
  kata sandi root.
- Rahasia harus sudah ada di tiap gateway, dipanggil sebagai `${env:…}` atau `${file:…}`.
- Skrip menolak gateway yang config-nya diurus halaman web, dan perubahan `node`, yang butuh mulai
  ulang.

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

- Perlu tujuan `mqtt-json`, dan pengguna broker-nya harus bisa membaca status gateway pertama.
- Yang menunggu di antrean gateway pertama dikirim saat gateway itu berjalan lagi.
- Saat gateway pertama kembali, cadangan berhenti membaca dengan sendirinya.
- Di gateway pertama, set `retained_refresh: false` pada tujuan `mqtt-json`-nya. Jika tidak, setelah
  jaringan putus ia bisa menimpa nilai retained cadangan yang lebih baru sampai ia membacanya lagi.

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

### Yang bisa dilakukan agen

- **Baca**: status, koneksi, tujuan, nilai terakhir, kejadian, ringkasan config, uji baca, dan
  menjelajah. Uji adalah sesi kedua ke perangkat.
- **Baca dan usul**: juga memeriksa perubahan dan mengusulkannya.
- Agen tidak pernah bisa menerapkan, melihat atau mengisi kata sandi, membuat pengguna, atau menulis ke
  perangkat.
- Satu token boleh mengirim 60 permintaan per menit dan punya 20 usulan terbuka.

Teks dari perangkat bisa mencoba mengarahkan agen. Baca tiap usulan seolah ditulis orang asing.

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

### Masuk dengan direktori (LDAP, Active Directory)

1. Buat dua grup di direktori, satu untuk tiap peran.
2. Tambahkan ini ke `/etc/heptgon-ui/heptgon-ui.yaml` dengan nama-namamu, lalu nyalakan ulang
   `heptgon-ui`.

```
sso:
  ldap:
    url: ldaps://dc.plant.example
    ca_file: /etc/heptgon-ui/ldap-ca.pem
    user_dn: '{user}@plant.example'
    search_base: 'dc=plant,dc=example'
    user_filter: '(userPrincipalName={user}@plant.example)'   # atribut yang sama dengan bind
    engineers: ['cn=heptgon-engineers,ou=groups,dc=plant,dc=example']
    viewers: ['cn=heptgon-viewers,ou=groups,dc=plant,dc=example']
```

3. Masuk dengan anggota salah satu grup. Yang tidak ada di kedua grup tidak bisa masuk.

Untuk OpenLDAP, `user_dn` misalnya `uid={user},ou=people,dc=example` dan `user_filter` `(uid={user})`. Grup
di dalam grup tidak diikuti. Simpan satu **Engineer** lokal untuk saat direktori tidak terjangkau. Diuji
dengan OpenLDAP, belum dengan Active Directory.

### Masuk dengan SSO (OpenID Connect)

1. Di penyedia, daftarkan aplikasi web dengan alamat pada `redirect_url` di bawah.
2. Minta penyedia memasukkan grup orang itu ke ID token, sebagai `groups`. Untuk nama lain isi
   `role_claim`.
3. Simpan client secret di file yang hanya bisa dibaca pengguna `heptgon-ui`.
4. Tambahkan ini, lalu nyalakan ulang `heptgon-ui`.

```
sso:
  oidc:
    issuer: https://id.plant.example/realms/plant
    client_id: heptgon
    client_secret_file: /etc/heptgon-ui/oidc-secret
    redirect_url: https://gateway.example:8443/api/oidc/callback
    engineers: [heptgon-engineers]
    viewers: [heptgon-viewers]
```

Diuji dengan Dex. Entra ID, Keycloak, dan lainnya belum diuji.

Peran dari direktori atau SSO berlaku sampai sesi berakhir. Untuk menghentikan seseorang seketika,
nyalakan ulang `heptgon-ui`.

## Menjaga keamanan

1. Tempatkan mesin di jaringan sendiri, dan hanya gateway yang boleh menjangkaunya.
2. Pakai `mqtts://` dan beri tiap gateway pengguna broker sendiri yang hanya boleh menerbitkan topic-nya.
3. Buka port 8443 hanya untuk yang memerlukan. Beri peran **Viewer** kecuali orang itu harus mengubah
   sesuatu: **Engineer** bisa mengirim data dan kata sandi tersimpan ke alamat lain.
4. Jangan tambahkan siapa pun ke grup `heptgon` di gateway.
5. Jaga backup seperti gateway-nya. Antrean dan kata sandi tersimpan tidak dienkripsi di disk.
6. Segera pasang versi baru, dan sesekali lihat **Aktivitas** untuk mencari orang masuk yang tidak kamu
   kenal.

Siapa yang masuk dan siapa yang mengubah apa juga ada di log:

```
journalctl -u heptgon-ui | grep audit
```

Menemukan kelemahan? Laporkan secara tertutup di GitHub, di bagian "Security" proyek Heptgon, bukan di
issue publik.

## Cadangan, pembaruan, penghapusan

### Backup dan pemulihan

```
sudo heptgonctl backup --out /root/heptgon-backup.tar
```

Isinya config, sertifikat, pengaturan, pengguna, dan versi. Antrean dan kata sandi yang disimpan lewat
halaman, di `/var/lib/heptgon/secrets`, tidak ikut: catat kata sandi itu di tempat lain. File ini tidak
dienkripsi dan berisi kunci. Jaga seaman gateway-nya.

Untuk memulihkan, pasang dulu versi yang sama, lalu:

```
sudo systemctl stop heptgon-ui heptgond
sudo tar -C / -xpf /root/heptgon-backup.tar
heptgonctl validate /etc/heptgon/heptgon.yaml
sudo systemctl start heptgond heptgon-ui
```

### Memperbarui

1. Buat backup.
2. Pasang kedua paket dengan versi sama dalam satu perintah.
3. Nyalakan ulang layanan gateway.

```
sudo apt install ./heptgon_<version>_amd64.deb ./heptgon-ui_<version>_amd64.deb
sudo systemctl restart heptgond
```

Di Fedora dan sejenisnya, pakai `dnf install` dengan kedua file `.rpm`. Di antara kedua perintah itu tidak
ada nilai yang dibaca. Yang menunggu di antrean tetap ada.

### Repositori apt atau dnf sendiri

Dengan repositori, gateway memasang dan meng-upgrade Heptgon lewat `apt` atau `dnf`, dan memeriksa
tanda tangannya sendiri. Ini opsional: tanpa repositori, unduh file rilis lalu pasang. Heptgon tidak
menyediakan repositori paket. `deploy/repo/build-repo.sh` mengubah paket sebuah rilis menjadi
repositori bertanda tangan untuk web server-mu sendiri.

Siapa pun yang memegang kunci rahasia bisa mengirim paket apa saja ke semua gateway yang memakai
repositori itu. Lindungi dengan passphrase kuat, simpan cadangan offline, jangan kirim ke siapa pun,
dan jangan commit.

#### 1. Buat kunci tanda tangan (sekali)

Di Linux, pasang `gnupg`. Di macOS, jendela passphrase perlu `pinentry-mac`; tanpa itu pembuatan kunci
bisa berakhir dengan `agent_genkey failed: Timeout`.

```
brew install gnupg pinentry-mac
mkdir -p -m 700 ~/.gnupg
echo "pinentry-program $(brew --prefix)/bin/pinentry-mac" >> ~/.gnupg/gpg-agent.conf
gpgconf --kill gpg-agent
```

Buat kuncinya. Nama dan alamat ikut terbit bersama kunci publik.

```
gpg --quick-generate-key "Heptgon packages <kamu@example.com>" rsa4096 sign 2y
gpg --list-secret-keys --keyid-format long
```

40 karakter di bawah `sec` adalah fingerprint, di bawah ini disebut `KEY_ID`.

Cadangkan kunci dan sertifikat pencabutan di `~/.gnupg/openpgp-revocs.d/` ke media offline, lalu hapus
`heptgon-key-backup.asc` dari komputer.

```
gpg --armor --export-secret-keys KEY_ID > heptgon-key-backup.asc
```

#### 2. Ambil paketnya

```
mkdir -p ~/heptgon-repo/packages && cd ~/heptgon-repo
gh release download vX.Y.Z --repo GONSTERS/gonsters-heptgon --dir packages -p '*.deb' -p '*.rpm' -p SHA256SUMS
(cd packages && sha256sum -c SHA256SUMS --ignore-missing)
```

Semua baris harus berakhir `OK`. Di macOS pakai `shasum -a 256` sebagai ganti `sha256sum`.

#### 3. Bangun repositorinya

Di Debian atau Ubuntu, dengan `apt-utils`, `createrepo-c`, `rpm` dan `gnupg` terpasang serta kunci ada
di keyring, dari salinan proyek ini:

```
./deploy/repo/build-repo.sh ~/heptgon-repo/packages ~/heptgon-repo/repo KEY_ID
```

Di sistem lain, pakai container Debian. Ekspor kunci untuknya (tetap terlindung passphrase):

```
gpg --armor --export-secret-keys KEY_ID > ~/heptgon-repo/secret.asc
docker run --rm -it -v "$PWD/deploy/repo:/s:ro" -v ~/heptgon-repo:/w debian:bookworm-slim bash
```

Jalankan `docker run` dari folder proyek. Di dalam container:

```
apt-get update && apt-get install -y --no-install-recommends apt-utils createrepo-c rpm gnupg pinentry-curses
export GPG_TTY=$(tty)
gpg --import /w/secret.asc
sh /s/build-repo.sh /w/packages /w/repo KEY_ID
exit
```

Lalu hapus ekspornya: `rm ~/heptgon-repo/secret.asc`.

Hasilnya berakhir dengan `repository written to`. Folder keluaran harus belum ada.

#### 4. Publikasikan

`repo` berisi file statis: salin ke web server mana pun yang ber-HTTPS. Dengan GitHub Pages dari
repositori milikmu (file menjadi publik):

```
cd ~/heptgon-repo/repo && touch .nojekyll
git init -b gh-pages && git add -A && git commit -m "apt and dnf repository"
git remote add origin https://github.com/OWNER/REPOSITORY.git
git push -f origin gh-pages
```

Lalu di GitHub: "Settings, Pages, Deploy from a branch", branch `gh-pages`, folder `/`.

Cantumkan fingerprint kunci di tempat kedua, bukan hanya di repositori.

#### 5. Pakai di gateway

Ganti `https://packages.example` dengan alamatmu. Bandingkan fingerprint dulu.

Debian, Ubuntu:

```
sudo curl -fsSo /usr/share/keyrings/heptgon.asc https://packages.example/heptgon.asc
gpg --show-keys /usr/share/keyrings/heptgon.asc
printf 'Types: deb\nURIs: https://packages.example/apt\nSuites: stable\nComponents: main\nSigned-By: /usr/share/keyrings/heptgon.asc\n' |
  sudo tee /etc/apt/sources.list.d/heptgon.sources
sudo apt update && sudo apt install heptgon heptgon-ui
```

Fedora dan turunannya, file `/etc/yum.repos.d/heptgon.repo`:

```
[heptgon]
name=Heptgon
baseurl=https://packages.example/rpm/$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=https://packages.example/heptgon.asc
```

Lalu `sudo dnf install heptgon heptgon-ui`.

#### Tiap rilis baru

Ulangi langkah 2 sampai 4 dengan folder `packages` dan `repo` baru. Gateway lalu upgrade dengan
`sudo apt update && sudo apt upgrade`, atau `sudo dnf upgrade`.

### Diberi tahu tentang versi baru

Tambahkan ini ke `/etc/heptgon-ui/heptgon-ui.yaml` dan nyalakan ulang `heptgon-ui`. **Tentang** lalu
bertanya ke GitHub paling sering tiap enam jam. Tidak ada yang dipasang sendiri.

```
update:
  check: true
```

### Menghapus

```
sudo apt remove heptgon-ui
```

Layanan gateway tetap berjalan. Pengaturan, pengguna, dan sertifikat tetap ada.

Untuk menghapus semuanya, jalankan juga `sudo apt purge heptgon-ui heptgon`, lalu hapus `/etc/heptgon`,
`/etc/heptgon-ui`, `/var/lib/heptgon`, dan `/var/lib/heptgon-ui`. Nilai yang belum terkirim ikut
terhapus.

### Lisensi komponen

Heptgon berlisensi Apache-2.0. Teks lisensi dan copyright komponen di dalam program ada di
`THIRD-PARTY-LICENSES`, di samping `LICENSE` dan `NOTICE`: di `/usr/share/doc/heptgon/` dan
`/usr/share/doc/heptgon-ui/` pada paket dan image, serta di dalam tarball. Image Debian minimal tidak
memasang dokumentasi saat memasang paket; baca file-nya langsung dari paket dengan `dpkg-deb`.

## Kalau ada masalah

### Koneksi tidak tersambung

1. Baca pesan di **Ringkasan** atau di koneksinya.
2. Periksa daya dan kabel, lalu `ping` perangkat dari gateway.
3. Periksa `host`, `port`, untuk S7 `rack` dan `slot`, untuk Modbus `unit_id`.
4. Pastikan tidak diblokir firewall dan perangkat masih punya sesi kosong.
5. Baca sekali di gateway:

```
sudo heptgonctl test-read press01 -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

Kodenya menunjukkan tempat mencari:

- `connect_failed`: alamat, port, firewall, atau perangkat tidak menerima klien lagi.
- `timeout`: jaringan atau perangkat lambat. Naikkan `timeout_ms`.
- `protocol`: pengaturan seperti `unit_id`, `rack`, `slot`, atau port yang salah.
- `auth`: pengguna, kata sandi, atau sertifikat.
- `config`: ada pengaturan yang tidak cocok dengan perangkat.

### Titik buruk atau nilainya salah

1. Pilih titiknya dan baca sebabnya.
2. Cocokkan alamat dan `type` dengan manual perangkat.
3. Angka terlalu besar atau aneh: periksa `byte_order`, `word_order`, atau `address_base` (Modbus).
4. Semua titik S7 buruk: PUT/GET mati, atau data block memakai "Optimized block access".
5. Nilai yang tidak pernah berubah: `deadband` terlalu lebar.

### Tidak ada data di broker

1. Buka **Tujuan**: tersambung atau tidak, ada nilai menunggu, apa error terakhirnya?
2. Periksa `url`, pengguna, kata sandi, sertifikat, dan hak pengguna di broker.
3. Sparkplug dengan primary host: host harus online.
4. Log berbunyi `no acknowledgement from the broker within 30 s`: broker membuang pesan yang melewati
   batasnya. Untuk AWS IoT Core matikan `retain` ([aws.md](aws.md)).

Lihat semua yang dikirim gateway dengan klien MQTT apa pun: subscribe ke `enterprise/#`, dengan namamu
sendiri, atau ke `spBv1.0/#`.

### Gateway tidak mau berjalan

```
journalctl -u heptgond -n 50
sudo heptgonctl validate /etc/heptgon/heptgon.yaml
```

- Ada nama pengaturan yang disebut: perbaiki di file config.
- "secret ... not set" atau "must not be readable by group or others": variabelnya tidak ada, atau file
  kata sandi perlu mode 0600 dan pemilik `heptgon`.
- "Address already in use": program lain memakai port di `node.api.bind`.
- "Permission denied": pengguna `heptgon` tidak bisa membaca config atau sertifikat.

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
sudo heptgonctl support-bundle -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

File ini berisi status, config, dan log, beserta alamat dan nama perangkat tetapi tanpa kata sandi. Baca
dulu sebelum dikirim.

## Perintah

Perintah yang bertanya ke gateway yang berjalan butuh config dan file kuncinya. Tambahkan kedua opsi ini:

```
sudo heptgonctl status -c /etc/heptgon/heptgon.yaml --token-file /var/lib/heptgon/api-token
```

```
heptgonctl status                 status gateway
heptgonctl connections [ID]       koneksi dan penghitungnya
heptgonctl sinks [ID]             tujuan dan antrean
heptgonctl test-read ID [POINT]   sekali baca, tidak diterbitkan
heptgonctl browse ID              variabel server OPC UA, tag eip dan ads
heptgonctl reload                 baca ulang file config
heptgonctl config                 config yang berjalan, tanpa kata sandi
heptgonctl support-bundle         satu file untuk bantuan
```

Yang ini bekerja tanpa gateway yang berjalan:

```
heptgonctl validate FILE          periksa file config
heptgonctl import --csv FILE      buat titik dari file CSV
heptgonctl backup --out FILE      simpan config dan pengaturan
heptgonctl schema                 semua pengaturan, untuk editor
heptgon-ui user add|list|remove   pengguna halaman
heptgon-ui cert create            sertifikat baru
heptgon-ui setup [--undo]         izinkan halaman mengubah config, atau hentikan
heptgon-ui health                 apakah layanan web menjawab?
```

`--json` memberi jawaban untuk skrip. `status` berakhir dengan 0 kalau semua baik, 3 kalau ada masalah, dan
1 kalau gateway tidak menjawab.
