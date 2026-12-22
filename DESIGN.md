# Desain arsip-store — keputusan berbasis data korpus asli

22 Desember 2026. Dokumen ini mencatat keputusan desain dan bukti
pengukurannya. Implementasi engine dikerjakan pemilik repo; dokumen ini
adalah acuan poin-poinnya. Roadmap milestone ada di `ROADMAP.md`;
dokumen ini mengoreksi asumsi eksperimen sintetis di roadmap tersebut.

## Korpus yang diukur

Koleksi institusi yang sama, terbelah dua VM storage karena kapasitas:

| Sub-korpus | File PDF | Ukuran | Karakter |
|---|---:|---:|---|
| Repositori skripsi (EPrints) | 22.866 | 98,25 GB | median 0,58 MB; 1.086 file scan Foxit = 64,4 GB |
| Storage aplikasi perpustakaan | 7.564 | 24,0 GB | median 1,08 MB; 1.041 duplikat persis |
| **Total** | **30.430** | **122,2 GB** | overlap antar-VM hanya 4 file |

Pengukuran statistik saja di server masing-masing (dokumen tidak
pindah): whole-file Zstd L1/L3, sniff head/3-jendela, dedup fixed
256 KiB dan gear-CDC 16/64/256 KiB, simulasi chunk store
(dedup + kompresi per chunk unik), Jaccard pasangan kandidat.

## Temuan kunci

1. **Kompresi adalah tuas terbesar, dan terkonsentrasi.**
   Whole-file Zstd L1: hemat 60,5% di sub-korpus repositori
   (98,25 → 38,81 GB), 9,1% di storage perpustakaan, 50,4% gabungan
   (122,2 → 60,6 GB). Di repositori, 1.086 file ber-producer
   Foxit PDF for .NET SDK (median 77,6 MB, ~99 halaman, inferensi:
   scan dengan gambar nyaris tak terkompresi) menyumbang 65,5% byte
   korpus dan ~94,7% seluruh hemat kompresi (hemat 87,5%).
   Di luar kelompok itu hematnya hanya 9,2%. Headline gabungan
   adalah artefak campuran producer; jangan diekstrapolasi mentah.
2. **Sniff-threshold tidak menghemat storage.** Di pilot 868 file
   maupun skala penuh, kompres-semua sama dengan kebijakan oracle;
   setiap threshold menyimpan lebih banyak. Sniff hanya menghemat
   CPU ingest. Keputusan: buang sniff dari jalur ingest.
3. **CDC membayar, tapi sebagai tambahan, bukan fondasi.**
   Dedup CDC 16 KiB: 7,44% (repositori), 22,76% (perpustakaan,
   didorong duplikat). Di atas kompresi whole-file, tambahan hemat
   CDC 16 KiB di repositori = 4,56 GB per 98 GB dengan indeks
   ~202 MB (model 80 B/entri, 2,53 juta chunk unik); CDC 64 KiB
   = 2,41 GB, indeks ~54 MB. Angka gabungan dedup+kompresi (65,1%)
   bukan jasa CDC; jangan dipakai untuk justifikasi.
4. **Duplikat dan pasangan versi itu nyata.** 443 duplikat persis
   di repositori, 1.041 di perpustakaan; 46.974 pasangan kandidat
   Jaccard sesama item repositori (revisi/versi). Dedup whole-file
   menangkap duplikat persis dengan indeks ~nol.
5. **Zstd L3 tidak sepadan.** Di atas L1 hanya +0,2 poin persentase
   di repositori. Pakai L1.
6. **File besar mendominasi byte.** 800 file >32 MB = 68,8 GB di
   repositori; terbesar 239 MB. Ingest dan serving wajib streaming;
   jangan pernah memuat file utuh ke RAM.

## Keputusan desain (urutan implementasi)

1. **Compress-first, selalu, streaming.** Setiap blob disimpan
   terkompresi Zstd L1 secara streaming. Tanpa sniff, tanpa
   pengecualian per ekstensi. Simpan raw hanya bila kompresi
   memperbesar (jarang; putuskan dari hasil streaming, bukan sampel).
2. **Dedup whole-file sejak awal** (hash isi, indeks kecil).
   Menangkap 443–1.041 duplikat persis per sub-korpus.
3. **File besar: frame Zstd seekable** (frame mandiri per ~4 MiB)
   agar range-read/preview tidak mendekompresi puluhan MB utuh.
   Penalti kompresi frame belum terukur; ukur sebelum final.
4. **CDC 16/64 KiB = fase 2 opsional**, dinilai dari tambahan
   hematnya (4,56/2,41 GB per 98 GB) vs kompleksitas chunk store
   (manifest, refcount, GC, random access). Bukan fondasi v1.
   Pilih 64 KiB bila RAM server kecil.
5. **Metadata producer-aware.** Catat producer PDF dan rasio
   kompresi per file saat ingest; campuran producer menentukan
   perencanaan kapasitas (skenario 200 GB: ~79 GB tersimpan bila
   campuran sama, ~131 GB bila pertumbuhan menyerupai non-Foxit).

## Yang belum terjawab

- Dedup union antar kedua sub-korpus (butuh pass hash-only;
  rata-rata tertimbang hanya batas bawah).
- Tren deposit scan-Foxit per tahun (menentukan skenario kapasitas).
- Penalti frame seekable; latensi dekompresi serving file scan.
- Baseline optimasi PDF di ingest (rekompresi gambar/JBIG2/OCR)
  untuk kelompok Foxit; butuh izin menyentuh sampel file asli.
- D1: final saja atau revisi juga disimpan. D2: HDD atau NVMe.
