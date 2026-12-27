# Manual pengguna Heptgon

Untuk pengguna UI web. Pemasangan ada di [quick start](quickstart.md), rinciannya di
[ui.md](ui.md) dan [config.md](config.md) (berbahasa Inggris).

## Fungsi Heptgon

Heptgon membaca mesin dan mengirim nilainya ke broker MQTT. Heptgon hanya membaca: tidak ada yang
menulis ke perangkat.

## Masuk

Buka alamat yang diberikan administrator, misalnya `https://localhost:8443`. Viewer melihat status
dan nilai. Engineer juga bisa mengubah konfigurasi.

## Pertama kali

Pada pemasangan baru, buka **Ringkasan** lalu pilih **Siapkan gateway ini**. Isi nama gateway,
broker, dan satu koneksi pertama. Koneksi simulator menampilkan nilai sebelum mesin tersambung.

## Layar

- **Ringkasan**: yang perlu diperhatikan lebih dulu.
- **Koneksi**: setiap sumber, keadaannya, dan nilainya. Nilai lama tidak pernah ditampilkan sebagai
  nilai sekarang.
- **Aset**: point sebagai pohon, beserta topiknya.
- **Tujuan**: broker, dan antrean masing-masing.
- **Aktivitas**: kejadian terbaru.
- **Konfigurasi**: seluruh konfigurasi sebagai teks (Engineer).
- **Versi**: konfigurasi sebelumnya (Engineer).
- **Agen** dan **Usulan**: akses untuk agen AI, dan usulannya (Engineer).

## Menambah mesin

1. Di **Koneksi**, pilih **Tambah koneksi**.
2. Pilih connector, lalu isi alamat perangkat dan point-nya.
3. Pilih **Baca nilai** untuk mencoba. Tidak ada yang disimpan atau dikirim. Untuk OPC UA,
   **Jelajahi** menampilkan daftar variabel.
4. Pilih **Simpan ke draf**. Layar **Konfigurasi** terbuka.
5. Pilih **Periksa**, baca baris yang berubah, lalu terapkan.

## Kembali ke versi sebelumnya

Di **Versi**, bandingkan versi lama, pilih **Pakai versi ini**, lalu periksa dan terapkan.

## Saat broker tidak terjangkau

Nilai disimpan di disk dan dikirim setelah broker kembali, ditandai sebagai replay. Antrean punya
batas ukuran dan umur; lihat di **Tujuan**. Saat perangkat atau gateway mati, tidak ada yang dibaca,
dan nilai pada masa itu tidak bisa diambil kembali.

## Saat koneksi bermasalah

- **Tidak tersambung**: periksa kabel, alamat, port, dan firewall.
- **Point berstatus bad**: cocokkan alamat dan tipenya dengan manual perangkat.
- **Tidak ada data di broker**: lihat koneksi dan antrean di **Tujuan**.

Di gateway: `heptgonctl status`, `journalctl -u heptgond`.
