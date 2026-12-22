# Persiapan implementasi arsip-store — checklist eksekusi

22 Desember 2026. Checklist ini menyelaraskan `DESIGN.md` (keputusan
berbasis korpus asli 30.430 PDF / 122,2 GB) dengan `ROADMAP.md` yang
sebagian masih berisi rencana era eksperimen sintetis. Bila keduanya
bertentangan, dokumen ini dan `DESIGN.md` yang berlaku.

## Koreksi roadmap yang harus ikut diamandemen

1. **M2 "kebijakan kompresi berbasis sniff" dibatalkan.** Sniff
   head/3-jendela terbukti tidak menghemat storage di pilot 868 file
   maupun korpus penuh; kompres-semua menyamai kebijakan oracle.
   M2 diganti: *ingest streaming compress-first* (lihat PR 5).
2. **Pipeline M3 tidak lagi memuat tahap sniff.** Worker =
   hash + kompresi; tidak ada estimasi sampel.
3. **Non-goal CDC dilunakkan.** CDC bukan fondasi v1, tetapi juga
   bukan ditolak permanen: ia fase 2 opsional, dinilai dari tambahan
   hemat di atas kompresi whole-file (CDC 16 KiB: +4,56 GB per 98 GB,
   indeks ~202 MB; CDC 64 KiB: +2,41 GB, indeks ~54 MB).
4. **Manifest file besar M5 naik urutan.** 800 file >32 MB = 68,8 GB
   di sub-korpus repositori; frame seekable adalah kebutuhan serving
   sejak awal, bukan pekerjaan M5. Ia masuk setelah ingest streaming
   (PR 6), dengan ukuran frame diputuskan dari pengukuran penalti.
5. **Urutan PR #6 roadmap ("sniff kompresi") diganti** compress-first
   streaming. Urutan lengkap yang berlaku ada di bawah.

## Keputusan format yang dikunci sebelum ngoding

- Setiap blob disimpan Zstd L1 streaming. Simpan raw **hanya** bila
  hasil kompresi >= ukuran raw, diputuskan dari hasil streaming
  penuh, bukan sampel dan bukan ekstensi file.
- Dedup whole-file (BLAKE3) sejak v1. Re-ingest path+hash yang sama
  idempotent (tidak menulis record metadata baru); hash sama dari
  path berbeda = record baru yang menunjuk blob yang sama.
- File >32 MB: frame Zstd mandiri (seekable) per N MiB, dengan tabel
  frame (offset terkompresi + panjang raw per frame) di record.
  N diputuskan dari `frame_penalty.py` (PR 6); kandidat 1/2/4/8 MiB.
  Ini perubahan format: naikkan `version` record dan tulis catatan
  kompatibilitas di PR-nya.
- Metadata per file mencatat producer PDF (bila terbaca) dan rasio
  kompresi aktual. Ekstraksi producer tidak boleh menggagalkan
  ingest: gagal baca = `None`, file tetap masuk.
- Flag record yang tidak dikenal ditolak saat baca, tidak dianggap
  raw. `version` header yang tidak dikenal ditolak.
- D1 (final saja vs revisi juga) dan D2 (HDD vs NVMe) **tidak**
  memblokir PR 1–6. D2 hanya menentukan default jumlah worker PR 7.

## Urutan PR yang berlaku

### PR 1 — Fix build Linux (M0)
- [ ] `io_uring` → `io-uring` di `Cargo.toml`
- [ ] Tiga `()` yang kurang di `src/io.rs`: `IoUring::builder()`,
      `buf.is_empty()`, `file.as_raw_fd()`
- Selesai bila: `cargo build` hijau di Linux dan macOS.

### PR 2 — Test format + engine (M0)
- [ ] Roundtrip `SegmentHeader`/`RecordHeader`; CRC header menolak
      byte yang diubah; `padding_len` untuk 0, 1, 4032, 4033, 4096
- [ ] Put/get roundtrip raw & zstd; dedup file sama; rotasi segment
      di soft cap; `get_raw_range` di dalam & di luar batas
- [ ] Recovery: header terpotong, payload parsial, CRC payload korup
- [ ] Snapshot: roundtrip; CRC korup → fallback full scan; snapshot
      basi (offset > panjang segment) → fallback
- [ ] Meta: append/load roundtrip; frame korup di tengah → truncate
      di frame itu
- Selesai bila: mengubah satu byte payload membuat test merah.

### PR 3 — CI + README (M0)
- [ ] GitHub Actions: `cargo test`, `cargo clippy -- -D warnings`,
      `cargo fmt --check` di Linux dan macOS
- [ ] README: apa ini, cara build, contoh CLI, format file singkat,
      tautan ke `DESIGN.md` sebagai acuan keputusan
- Selesai bila: clone bersih hijau di CI dua OS.

### PR 4 — Durability, lock, read-only (M1)
- [ ] Kontrak commit tertulis (`docs/durability.md`): blob → fsync
      segment → append meta → fsync meta → snapshot; titik committed;
      apa yang boleh hilang, apa yang tidak boleh rusak
- [ ] Recovery memvalidasi CRC payload, atau mode `open --verify`
      yang melakukannya; payload korup tidak ter-index diam-diam
- [ ] `save_snapshot` fsync directory setelah rename
- [ ] File lock eksklusif saat open read-write; proses kedua ditolak
      dengan pesan jelas
- [ ] Mode read-only untuk `verify`/`bench-*`/`meta-stats`: tidak
      membuka read-write, tidak truncate, jalan di fs read-only
- [ ] Validasi header: `version` dikenal, `segment_id` = nama file
- [ ] Kebijakan file kosong & symlink eksplisit; laporan ingest
      menampilkan jumlah ter-skip beserta alasannya
- Selesai bila: kill -9 di tengah ingest batch selalu kembali ke
  keadaan committed terakhir; dua `ingest` bersamaan, yang kedua
  ditolak lock.

### PR 5 — Ingest streaming compress-first (pengganti M2)
- [ ] Baca file per chunk 1 MiB; BLAKE3 incremental; tidak ada
      `fs::read` file utuh di jalur ingest
- [ ] Kompres selalu Zstd L1 streaming; raw hanya bila hasil
      kompresi >= raw; hapus gate ekstensi/`should_compress`
- [ ] Dedup whole-file + idempotency metadata (lihat keputusan
      format di atas)
- [ ] Catat producer PDF + rasio kompresi aktual per file
- [ ] Laporan ingest: file masuk, duplikat, ter-skip + alasan,
      byte raw vs tersimpan, hemat per producer
- Selesai bila: ingest file 239 MB (terbesar di korpus) tidak
  menaikkan RSS mengikuti ukuran file; store korpus uji menyusut
  sesuai prediksi `DESIGN.md`; test PR 2 tetap hijau.

### PR 6 — Frame seekable file besar (naik dari M5)
- [ ] Jalankan `frame_penalty.py` di VM repositori (statistik saja,
      sampel file >32 MB) untuk memilih ukuran frame 1/2/4/8 MiB
- [ ] Format record baru: tabel frame; `version` naik; catatan
      migrasi/kompatibilitas di deskripsi PR
- [ ] Range-read hanya mendekompresi frame yang disentuh range
- [ ] Verify parsial per frame
- Selesai bila: penalti ukuran frame terpilih terukur dan tercatat
  di `DESIGN.md`; range-read 1 MiB dari file scan ~80 MB
  mendekompresi <= 2 frame.

### PR 7 — Pipeline paralel + benchmark jujur (M3)
- [ ] Scanner → bounded channel → N worker (hash + kompresi) → satu
      appender; backpressure eksplisit; batas memori =
      worker × buffer
- [ ] Appender satu writev/batch SQE; commit batch tiap 64 MiB atau
      1 detik sesuai kontrak PR 4
- [ ] Worker default `num_cpus - 1`, bisa diatur flag (default final
      menunggu D2)
- [ ] Harness benchmark: korpus realistis, cold/warm cache, ingest
      MB/s, p50/p99 baca, waktu open, ukuran store, waktu verify
- [ ] Baseline: salin file + manifest SHA-256, dan SQLite metadata +
      blob file terpisah
- Selesai bila: ingest 10 GB di NVMe >= 80% throughput baseline
  salin-file; laporan benchmark ter-reproduksi dari satu perintah.

### PR 8 — Metadata SQLite + CLI (M4)
- [ ] Skema WAL: `documents` (id, blob_hash, judul, penulis, prodi,
      tahun, pembimbing, abstrak, kata kunci, producer, rasio
      kompresi), `versions` bila D1 = revisi disimpan, `audit_log`
- [ ] Migrasi `meta.log` → SQLite; putuskan dan tulis apakah
      `meta.log` pensiun atau tetap jurnal di depan SQLite
- [ ] CLI: `get`, `list`, `search` (metadata), `export`, `stats`
- Selesai bila: "cari skripsi tentang X tahun Y lalu ambil filenya"
  selesai satu perintah search + satu perintah get.

### PR 9 — Ekstraksi teks + FTS (M4)
- [ ] Ekstraksi teks PDF async; teks sebagai blob terpisah menunjuk
      dokumen asal
- [ ] Tantivy di atas teks terekstrak; index bisa dibangun ulang
      dari blob + metadata
- Selesai bila: index FTS dihapus → dibangun ulang tanpa kehilangan
  data.

### PR 10 — Preservasi & serving (M5)
- [ ] Segment sealed read-only + manifest per segment (jumlah record,
      hash tiap record, Merkle root)
- [ ] `scrub` terjadwal dengan laporan per segment/record
- [ ] Replikasi segment sealed + snapshot + backup SQLite; verifikasi
      manifest setelah salin (target 3-2-1)
- [ ] HTTP range server (Axum): `Range`, `ETag` = hash,
      `Content-Disposition` dari metadata; blob seekable dilayani
      per frame, blob kecil decompress-then-slice dengan cache kecil
- [ ] Retensi: status aktif/inaktif/permanen; pemusnahan = operasi
      teraudit
- Selesai bila: satu byte segment diubah manual terdeteksi scrub dan
  manifest; PDF 8 MB ter-preview di browser lewat range request.

### Fase 2 opsional — CDC (hanya bila diputuskan)
- Dinilai ulang setelah PR 7 dengan angka tambahan hemat vs
  kompleksitas chunk store (manifest, refcount, GC, random access).
  Bukan fondasi; jangan mulai sebelum v1 compress-first terukur di
  produksi.

## Di luar checklist ini

- Dedup union antar-VM (pass hash-only) dan tren deposit Foxit per
  tahun: pekerjaan analisis/paper, bukan blocker engine.
- Baseline optimasi PDF di ingest (rekompresi gambar/JBIG2/OCR):
  butuh izin menyentuh sampel file asli; kandidat setelah v1.
