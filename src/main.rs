use std::{
    env,
    fs::{self, OpenOptions},
    io::{Result, Write},
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
    u64,
};

use crate::{engine::Engine, meta::{MetaLog, MetaRecord}};

mod engine;
mod format;
mod meta;
mod snapshot;
mod io;

#[cfg(unix)]
fn sync_dir(path: &Path) -> Result<()> {
    fs::File::open(path)?.sync_all()
}

fn should_compress(path: &Path) -> bool {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        Some(ext)
            if matches!(
                ext.as_str(),
                "txt" | "html" | "json" | "docx" | "xml" | "csv"
            ) =>
        {
            true
        }
        _ => false,
    }
}

fn should_skip(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.starts_with("._") {
            return true;
        }
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if ext.eq_ignore_ascii_case("db") {
            return true;
        }
    }

    false
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    collect_files(&path, out);
                } else if meta.is_file() && meta.len() > 0 && !should_skip(&path) {
                    out.push(path);
                }
            }
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage:");
        eprintln!("     {} ingest <store_dir> <src_dir> [max_mb]", args[0]);
        eprintln!("     {} bench-read <store_dir> [ops]", args[0]);
        eprintln!("     {} verify <store_dir>", args[0]);
        eprintln!("     {} snapshot <store_dir>", args[0]);
        eprintln!("     {} test-crash <store_dir>", args[0]);
        return Ok(());
    }

    match args[1].as_str() {
        "ingest" => {
            let store_dir = &args[2];
            let src_dir = Path::new(&args[3]);
            let max_bytes: u64 = args
                .get(4)
                .and_then(|s| s.parse::<u64>().ok())
                .map(|mb| mb * 1024 * 1024)
                .unwrap_or(u64::MAX);

            let mut engine = Engine::open(store_dir)?;
            let mut metalog = MetaLog::open(store_dir)?;
            let mut files = Vec::new();
            collect_files(src_dir, &mut files);
            println!("found {} candidate files", files.len());

            let start = Instant::now();
            let mut total_bytes: u64 = 0;
            let mut inserted = 0usize;
            let mut deduped = 0usize;

            for path in files {
                if total_bytes >= max_bytes {
                    break;
                }
                let data = match fs::read(&path) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                let comp = should_compress(&path);

                let (hash, is_new) = engine.put(&data, comp, false)?;

                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos() as i64;

                let orig_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();

                let mime = match path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("pdf") => "application/pdf",
                    Some("jpg") | Some("jpeg") => "image/jpeg",
                    Some("png") => "image/png",
                    Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                    Some("txt") => "text/plain",
                    _ => "application/octet-stream",
                };

                metalog.append(
                    MetaRecord {
                        v: 1,
                        op: "PUT".to_string(),
                        ts: now,
                        blob_hash: hash.to_vec(),
                        orig_path: path.to_string_lossy().into_owned(),
                        orig_name,
                        mime: mime.to_string(),
                        source: "local".to_string(),
                    },
                    false
                )?;

                total_bytes += data.len() as u64;
                if is_new {
                    inserted += 1;
                } else {
                    deduped += 1;
                }
            }
            engine.sync_all()?;
            metalog.sync()?;
            engine.save_snapshot()?;
            sync_dir(Path::new(store_dir))?;
            
            let elapsed = start.elapsed().as_secs_f64();
            let mb_s = (total_bytes as f64 / 1_000_000.0) / elapsed;
            println!(
                "ingested {:.2} MB in {:.2}s ({:.2} MB/s) | new: {}, dedup: {}, index entries: {}",
                total_bytes as f64 / 1_000_000.0,
                elapsed,
                mb_s,
                inserted,
                deduped,
                engine.index.len()
            );
        }

        "meta-stats" => {
            let start = Instant::now();
            let metalog = MetaLog::open(&args[2])?;
            println!(
                "loaded {} meta records in {:.2} ms",
                metalog.records.len(),
                start.elapsed().as_secs_f64() * 1000.0
            );

            if let Some(first) = metalog.records.first() {
                println!("sample: {} ({})", first.orig_name, first.mime);
            }
        }

        "snapshot" => {
            let engine = Engine::open(&args[2])?;
            engine.save_snapshot()?;
            println!(
                "snapshot saved: {} entries, seg {}, offset {}",
                engine.index.len(),
                engine.active_seg_id(),
                engine.active_offset()
            );
        }

        "bench-read" => {
            let store_dir = &args[2];
            let ops: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1000);
            let engine = Engine::open(store_dir)?;
            let keys: Vec<[u8; 32]> = engine.index.keys().copied().collect();
            if keys.is_empty() {
                println!("store kosong.");
                return Ok(());
            }

            let mut latencies_us = Vec::with_capacity(ops);
            let mut total_bytes = 0u64;
            let start_all = Instant::now();

            for i in 0..ops {
                let key = &keys[(i * 7919) % keys.len()];
                let t0 = Instant::now();
                let data = engine.get(key)?;
                latencies_us.push(t0.elapsed().as_micros() as u64);
                total_bytes += data.len() as u64;
            }

            let elapsed = start_all.elapsed().as_secs_f64();
            latencies_us.sort_unstable();
            let p50 = latencies_us[ops / 2];
            let p99 = latencies_us[(ops * 99) / 100];
            println!(
                "read {} blob ({:.2} MB) in {:.2}s ({:.2} MB/s) | p50: {} us, p99: {} us",
                ops,
                total_bytes as f64 / 1_000_000.0,
                elapsed,
                (total_bytes as f64 / 1_000_000.0) / elapsed,
                p50,
                p99
            );
        }
        "verify" => {
            let engine = Engine::open(&args[2])?;
            let start = Instant::now();
            let (ok, fail) = engine.verify_all()?;
            println!(
                "verify done in {:.2}s | ok: {}, fail: {}",
                start.elapsed().as_secs_f64(),
                ok,
                fail
            );
        }
        
        "bench-open" => {
            let start = Instant::now();
            let engine = Engine::open(&args[2])?;
            println!(
                "opened {} entries in {:.2} ms",
                engine.index.len(),
                start.elapsed().as_secs_f64() * 1000.0
            );
        }

        "test-crash" => {
            let store_dir = &args[2];
            {
                let mut engine = Engine::open(store_dir)?;
                engine.put(b"arsip valid pertama", false, true)?;
                engine.put(b"arsip valid kedua", false, true)?;
            }

            let seg_path = Path::new(store_dir).join("seg_000001.pak");
            let mut f = OpenOptions::new().append(true).open(&seg_path)?;
            f.write_all(b"BLOB\x00\x00\xFF\xFFpartial_corrupt_bytes")?;
            f.sync_data()?;

            let engine = Engine::open(store_dir)?;
            let (ok, fail) = engine.verify_all()?;
            println!(
                "post-crash index: {}, verify OK: {}, FAIL: {}",
                engine.index.len(),
                ok,
                fail
            );
        }
        _ => eprintln!("Unknown command"),
    }
    Ok(())
}
