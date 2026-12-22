# Roadmap arsip-store

Custom archival storage engine dari nol di Rust. Dokumen ini adalah rencana
kerja berurutan: tiap milestone dipecah jadi task seukuran satu PR, lengkap
dengan kriteria selesai. Urutan penting — jangan lompat ke optimasi sebelum
kebenaran (correctness) dan kontrak durability-nya beres.

> Urutan PR yang berlaku dan checklist eksekusinya ada di `IMPLEMENTATION-CHECKLIST.md` (menyelaraskan dokumen ini dengan `DESIGN.md`); bila bertentangan, checklist dan `DESIGN.md` yang berlaku.

## Target workload

- File skripsi PDF 2–10 MB, total arsip ~200 GB (20.000–100.000 file)
- Sesekali ebook besar (>32 MB)
- Pola akses: write-once, read-many; ingest per batch (per semester/wisuda);
  baca berupa unduh utuh dan preview halaman

Konsekuensi skala ini: index in-memory (1,4–7,2 MB) dan overhead alignment
4 KiB (~0,04% dari 200 GB) bukan masalah. Fokus engineering ada di
throughput ingest, integritas jangka panjang, dan lapisan metadata/pencarian.

## Bukti eksperimen (Desember 2026)

> **Update 22 Desember 2026:** pengukuran korpus asli lengkap
> (30.430 PDF, 122,2 GB, dua VM storage) mengoreksi tiga keputusan
> sintetis di bawah. Keputusan yang berlaku ada di `DESIGN.md`:
> compress-first selalu (sniff dibuang), dedup whole-file sejak awal,
> CDC fase 2 opsional. Bagian di bawah dipertahankan sebagai riwayat.

Eksperimen chunking vs kompresi pada korpus mirip skripsi (23 file, 83 MB)
plus pasangan revisi asli arXiv v1→v7 menghasilkan tiga keputusan:

1. **Kompresi adalah tuas terbesarnya.** Zstd L1 menghemat 20–26% pada PDF
   skripsi sintetis dan ~49% pada PDF LaTeX asli. Kebijakan
   `should_compress` saat ini mengecualikan PDF, jadi ~46 GB dari 200 GB
   tertinggal. L3 hanya menambah ~2% di atas L1 — tidak sebanding CPU-nya.
2. **Chunking untuk dedup tidak membayar di PDF hasil generate ulang.**
   Revisi yang berubah ~10% tetap 87–100% byte baru di semua skema
   (fixed & FastCDC 16 KiB–1 MiB); pasangan asli hanya berbagi 6,6% pada
   CDC 16 KiB. Dedup whole-file yang sekarang sudah menangkap duplikat
   realistis (resubmisi persis).
3. **Sniff kompresi harus 3-jendela.** Sampel 64 KiB pertama menaksir 9,9%
   padahal penghematan sebenarnya 50,3% (header PDF tidak representatif).
   Sampel 16 KiB di awal/tengah/akhir memberi estimasi yang aman.

Angka lengkap dan metodologinya ada di laporan eksperimen (di luar repo ini).
Korpus utamanya sintetis, jadi angka pastinya perlu divalidasi ulang pada
skripsi asli sebelum dijadikan klaim publik — lihat M3.

## Keputusan yang masih terbuka

- **D1 — Final saja atau revisi juga?** Kalau hanya skripsi final yang
  disimpan, dedup makin tidak relevan dan desain makin sederhana. Kalau
  revisi/draft ikut disimpan, metadata butuh konsep versi sejak awal (M4).
- **D2 — Server target HDD atau NVMe?** Menentukan jumlah worker pipeline
  (M3) dan apakah optimasi io_uring layak dikejar sekarang atau nanti.

Dua keputusan ini tidak memblokir M0–M2. Catat jawabannya di sini begitu
diputuskan.

---

## M0 — Fondasi yang bisa dipercaya

Tujuan: repo bisa di-build di mana-mana dan perilakunya terkunci oleh test.

- [ ] Fix build Linux: nama crate `io-uring` (bukan `io_uring`) di
  `Cargo.toml`, dan tiga pemanggilan method yang kurang `()` di `src/io.rs`
  (`IoUring::builder()`, `buf.is_empty()`, `file.as_raw_fd()`)
- [ ] Test format: roundtrip `SegmentHeader`/`RecordHeader`, CRC header
  menolak byte yang diubah, `padding_len` untuk ukuran 0, 1, 4032, 4033,
  4096
- [ ] Test engine: put/get roundtrip (raw & zstd), dedup file sama,
  rotasi segment di soft cap, `get_raw_range` di dalam & di luar batas
- [ ] Test recovery: header terpotong, payload parsial, dan CRC payload
  korup — masing-masing harus ter-truncate/terdeteksi sesuai kontrak M1
- [ ] Test snapshot: simpan/load roundtrip, CRC snapshot korup → fallback
  full scan, snapshot basi (offset melewati panjang segment) → fallback
- [ ] Test meta: append/load roundtrip, frame korup di tengah → truncate
  di frame itu, re-ingest file sama tidak menggandakan record (lihat M1)
- [ ] CI GitHub Actions: `cargo test`, `cargo clippy -- -D warnings`,
  `cargo fmt --check` di Linux dan macOS
- [ ] README: apa ini, cara build, contoh perintah CLI, format file singkat

Selesai bila: clone bersih di Linux dan macOS hijau di CI, dan mengubah
satu byte payload membuat test merah.

## M1 — Kontrak durability & keamanan proses

Tujuan: jawaban tertulis untuk "apa yang dijamin engine kalau listrik mati
di tengah ingest", dan tidak ada dua proses yang saling merusak store.

- [ ] Tulis kontrak commit di README/`docs/durability.md`: urutan tulis
  blob → fsync segment → append meta → fsync meta → snapshot; titik di mana
  sebuah ingest dianggap committed; apa yang boleh hilang dan apa yang
  tidak boleh rusak
- [ ] Recovery memvalidasi CRC payload (bukan hanya header + bounds),
  atau sediakan mode `open --verify` yang melakukannya; record dengan
  payload korup tidak boleh ter-index diam-diam
- [ ] `save_snapshot` menyinkronkan directory setelah rename
- [ ] File lock eksklusif saat open read-write (mis. `flock` via `fs2`);
  proses kedua gagal dengan pesan jelas, bukan korupsi
- [ ] Mode open read-only untuk `verify`/`bench-*`/`meta-stats`:
  tidak membuka file read-write, tidak truncate, bisa jalan di filesystem
  read-only
- [ ] Validasi header segment: `version` yang tidak dikenal ditolak,
  `segment_id` di header harus sama dengan nama file
- [ ] Flag record yang tidak dikenal ditolak saat baca (jangan dianggap raw)
- [ ] Idempotency metadata: re-ingest path+hash yang sama tidak menulis
  record baru; hash sama dari path berbeda adalah record baru (itu memang
  dua dokumen yang menunjuk blob yang sama)
- [ ] Kebijakan file kosong & symlink: putuskan (simpan blob kosong /
  catat sebagai skip eksplisit di laporan ingest), jangan skip diam-diam;
  laporan ingest menampilkan jumlah ter-skip beserta alasannya

Selesai bila: `test-crash` diperluas jadi skenario kill -9 di tengah ingest
batch dan store selalu kembali ke keadaan committed terakhir; dua proses
`ingest` bersamaan, yang kedua ditolak lock.

## M2 — Kebijakan kompresi berbasis sniff

Tujuan: ambil penghematan ~20–50% dari kompresi PDF tanpa membuang CPU
untuk file yang memang sudah entropy-coded.

- [ ] Ganti `should_compress` berbasis ekstensi dengan sniff 3-jendela:
  sampel 16 KiB di offset 0, tengah, dan akhir file; kompres sampel
  (Zstd L1) dan estimasi rasio hematnya
- [ ] Threshold: estimasi sniff >5% → kompres penuh; simpan hasil
  terkompresi hanya bila hemat aktual >10% (gate yang sudah ada)
- [ ] Ekstensi entropy-coded (JPEG, PNG, MP4, ZIP, EPUB, …) di-skip
  langsung tanpa sniff
- [ ] Kandidat sniff: PDF, DOCX, TXT, HTML, JSON, XML, CSV, dan file
  tanpa ekstensi yang dikenali
- [ ] Ukur: store korpus eksperimen menyusut ≥20%, ingest single-thread
  tetap ≥300 MB/s di mesin uji yang sama, `verify` hijau
- [ ] Catat di laporan ingest: berapa file terkompresi, berapa hematnya

Selesai bila: angka di atas terpenuhi dan test M0 tetap hijau, termasuk
test sniff untuk file <48 KiB (jendela tumpang tindih) dan file kosong.

Catatan desain: blob terkompresi tidak bisa di-range-read langsung.
Untuk serving nanti (M5) pilihannya decompress-then-slice per request
(~4 ms untuk blob 5 MB) atau simpan raw khusus file yang sering
di-preview. Keputusan ini tidak perlu diambil di M2.

## M3 — Pipeline ingest paralel & benchmark yang jujur

Tujuan: ingest 200 GB disk-bound, dan setiap klaim performa punya harness
yang bisa diulang orang lain.

- [ ] Ingest streaming: baca file per chunk 1 MiB, hash BLAKE3 incremental;
  tidak ada lagi `fs::read` file utuh (ebook besar aman)
- [ ] Pipeline: scanner → bounded channel → N worker (hash + sniff +
  kompresi) → satu appender; backpressure eksplisit, batas memori =
  worker × buffer, tidak tumbuh mengikuti ukuran batch
- [ ] Appender menulis header+payload+padding dalam satu writev / batch
  SQE; commit batch setiap 64 MiB atau 1 detik (fsync sesuai kontrak M1)
- [ ] Jumlah worker: `num_cpus - 1` default, bisa diatur flag; di HDD
  worker sedikit saja (disk yang jadi batas), di NVMe worker lebih banyak
  (jawab D2 untuk default-nya)
- [ ] Harness benchmark di `benches/` atau `scripts/`: generator korpus
  realistis (PDF 2–10 MB campuran teks/gambar, duplikat, ebook besar),
  skenario cold-cache & warm-cache, metrik ingest MB/s, p50/p99 baca,
  waktu open, ukuran store, waktu verify
- [ ] Baseline pembanding: salin file ke folder + manifest SHA-256, dan
  SQLite (blob sebagai file terpisah, metadata di tabel) — engine harus
  menang di metrik yang diklaimnya, atau klaimnya yang diubah
- [ ] Validasi ulang angka kompresi/dedup pada skripsi asli (izin
  perpustakaan; simpan hanya hash & statistik, bukan isi dokumen, di
  artefak benchmark)

Selesai bila: ingest korpus 10 GB di NVMe mencapai ≥80% throughput
baseline salin-file, dan laporan benchmark bisa direproduksi dari satu
perintah.

## M4 — Metadata & retrieval (lapisan kearsipannya)

Tujuan: dari blob store menjadi sistem arsip yang bisa ditanya.

- [ ] Skema SQLite (WAL): `documents` (id, blob_hash, judul, penulis,
  prodi, tahun, pembimbing, abstrak, kata kunci), `versions` bila D1 =
  revisi ikut disimpan, `audit_log` (siapa, kapan, operasi apa)
- [ ] Migrasi: `meta.log` yang ada diimpor ke SQLite; setelah migrasi,
  SQLite adalah sumber kebenaran metadata dan `meta.log` pensiun
  (atau tetap sebagai jurnal append-only di depan SQLite — putuskan dan
  tulis alasannya)
- [ ] CLI: `get <id|hash|nama> [--out]`, `list`, `search <kata>` (metadata),
  `export` (manifest JSON/CSV untuk audit), `stats`
- [ ] Ekstraksi teks PDF async setelah ingest (pdftotext/pdfium): teks
  disimpan sebagai blob terpisah yang menunjuk dokumen asalnya
- [ ] Full-text search dengan Tantivy di atas teks terekstrak; index FTS
  harus bisa dibangun ulang dari blob + metadata (index bukan sumber
  kebenaran)
- [ ] Thumbnail halaman pertama (opsional, setelah FTS jalan)

Selesai bila: dari CLI, "cari skripsi tentang X tahun Y lalu ambil
filenya" selesai dalam satu perintah search + satu perintah get, dan
index FTS yang dihapus bisa dibangun ulang tanpa kehilangan data.

## M5 — Preservasi & serving

Tujuan: arsip yang bisa dipercaya 10 tahun, dan bisa diakses orang lain.

- [ ] Segment sealed: setelah rotasi, segment jadi read-only; manifest
  per segment berisi jumlah record, hash tiap record, dan Merkle root
  segment — perubahan diam-diam terdeteksi
- [ ] `scrub`: verify terjadwal per segment dengan laporan (OK/korup,
  segment mana, record mana); korup terdeteksi sebelum ada yang membaca
- [ ] Replikasi: salin segment sealed + snapshot + backup SQLite ke
  disk/NAS kedua; verifikasi manifest setelah salin; target 3-2-1
- [ ] HTTP range server (Axum): `GET /blob/<hash>` dengan dukungan
  `Range`, `ETag` = hash, `Content-Disposition` dari metadata;
  blob terkompresi di-decompress-then-slice dengan cache kecil
- [ ] File >32 MB: manifest chunk fixed 4 MiB (format record baru,
  versi format naik) untuk range-read dan verify parsial — bukan untuk
  dedup (lihat bukti eksperimen)
- [ ] Retensi: status dokumen (aktif/inaktif/permanen) + laporan
  kandidat pemusnahan; pemusnahan beneran adalah operasi teraudit,
  bukan `rm`

Selesai bila: satu segment yang byte-nya diubah manual terdeteksi oleh
scrub dan manifest, dan PDF 8 MB bisa di-preview di browser lewat
range request tanpa mengunduh utuh.

## Non-goals (sengaja tidak dikerjakan)

- **CDC / dedup chunking** — terbukti tidak membayar di PDF hasil
  generate ulang (lihat Bukti eksperimen). Buka lagi hanya bila data
  skripsi asli di M3 membantahnya.
- **Multi-node / erasure coding** — skala 200 GB satu server cukup;
  replikasi segment sealed memberi ketahanan yang dibutuhkan.
- **Enkripsi at-rest** — di luar cakupan v1; catat sebagai kandidat
  setelah M5 bila ada kebutuhan kerahasiaan dokumen.
- **GUI** — CLI + HTTP API dulu; antarmuka web adalah proyek terpisah
  di atas API M5.

## Urutan PR yang disarankan

1. Fix build Linux (M0) — kecil, membuka semua yang lain
2. Test format + engine (M0)
3. CI + README (M0)
4. Kontrak durability tertulis + validasi CRC saat recovery (M1)
5. File lock + mode read-only (M1)
6. Sniff kompresi (M2)
7. Ingest streaming satu thread dulu, baru pipeline paralel (M3)
8. Harness benchmark + baseline (M3)
9. SQLite metadata + CLI get/search (M4)
10. Ekstraksi teks + FTS (M4)
11. Sealed segment + scrub (M5)
12. HTTP range server (M5)

Setiap PR: test hijau, dan bila menyentuh format file, sertakan catatan
migrasi/kompatibilitas di deskripsi PR.
