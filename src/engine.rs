use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
    sync::Arc,
    io,
};
use rayon::prelude::*;

use crate::snapshot;
use crate::io::{IoBackend, default_backend};
use crate::format::{
    FLAG_RAW, FLAG_ZSTD, REC_HEADER_SIZE, 
    RecordHeader, SEG_HEADER_SIZE, SegmentHeader, padding_len,
    BLOCK_SIZE
};

pub const SEGMENT_SOFT_CAP: u64 = 1024 * 1024 * 1024;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct IndexEntry {
    pub blake3_hash: [u8; 32],
    pub offset: u64,
    pub raw_size: u64,
    pub stored_size: u64,
    pub segment_id: u32,
    pub flags: u16,
    pub payload_crc: u32,
    pub _pad: u16,
}

pub struct Engine {
    dir: PathBuf,
    segments: HashMap<u32, File>,
    active_seg_id: u32,
    active_offset: u64,
    pub index: HashMap<[u8; 32], IndexEntry>,
    backend: Arc<dyn IoBackend>,
}

impl Engine {
    pub fn open<P: AsRef<Path>>(dir: P) -> io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        let backend : Arc<dyn IoBackend> = default_backend()?;
        fs::create_dir_all(&dir)?;

        let mut seg_ids = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(num_str) = name
                .strip_prefix("seg_")
                .and_then(|s| s.strip_suffix(".pak"))
            {
                if let Ok(id) = num_str.parse::<u32>() {
                    seg_ids.push(id);
                }
            }
        }
        seg_ids.sort_unstable();

        let snap = snapshot::load_snapshot(&dir).and_then(|(snap_seg, snap_off, index)| {
            if !seg_ids.contains(&snap_seg) {
                return None;
            }
            let snap_len = fs::metadata(Self::seg_path(&dir, snap_seg))
                .map(|m| m.len())
                .unwrap_or(0);
            if snap_len < snap_off {
                eprintln!("[snapshot] segment shorter than snapshot offset, fallback to full scan");
                return None;
            }
            if !Self::snapshot_entries_valid(&dir, &seg_ids, snap_seg, snap_off, &index) {
                return None;
            }
            Some((snap_seg, snap_off, index))
        });
        
        let (snap_seg_id, snap_offset, mut index) = match snap {
            Some((s, o, idx)) => (s, o, idx),
            None => (0,0, HashMap::new()),
        };

        let mut segments = HashMap::new();
        //let mut index = HashMap::new();
        let mut active_seg_id = 0;
        let mut active_offset = 0;

        for &seg_id in &seg_ids {
            let path = Self::seg_path(&dir, seg_id);
            let file = OpenOptions::new().read(true).write(true).open(&path)?;
            let file_len = file.metadata()?.len();

            if file_len < SEG_HEADER_SIZE as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("segment {} too small", seg_id),
                ));
            }
            
            if seg_id < snap_seg_id {
                segments.insert(seg_id, file);
                continue;
            }

            let mut seg_hdr_buf = [0u8; SEG_HEADER_SIZE];
            backend.read_at(&file, &mut seg_hdr_buf, 0)?;
            let _hdr = SegmentHeader::from_bytes(&seg_hdr_buf)?;

            let mut offset = if seg_id == snap_seg_id {
                snap_offset
            } else {
                SEG_HEADER_SIZE as u64
            };
            
            while offset < file_len {
                let header_end = offset
                    .checked_add(REC_HEADER_SIZE as u64)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "offset overflow"))?;
                if header_end > file_len {
                    eprintln!(
                        "[recover] truncated header in {} at offset {}, truncating",
                        seg_id, offset
                    );
                    file.set_len(offset)?;
                    break;
                }

                let mut rec_buf = [0u8; REC_HEADER_SIZE];
                backend.read_at(&file, &mut rec_buf, offset)?;
                let rec = match RecordHeader::from_bytes(&rec_buf) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!(
                            "[recover] corrupt header in seg {} at offset {} ({}), truncating",
                            seg_id, offset, e
                        );
                        file.set_len(offset)?;
                        break;
                    }
                };

                let pad = padding_len(rec.stored_size) as u64;
                let next_offset = header_end
                    .checked_add(rec.stored_size)
                    .and_then(|v| v.checked_add(pad));
                
                let Some(next_offset) = next_offset else {
                    eprintln!("[recover] record size overflow in seg {} at offset {} (stored_size={}), truncating",
                        seg_id, offset, rec.stored_size
                    );
                    file.set_len(offset)?;
                    break;
                };
                
                if next_offset > file_len {
                    eprintln!(
                        "[recover] partial payload in seg {} at offset {}, truncating",
                        seg_id, offset
                    );
                    file.set_len(offset)?;
                    break;
                }

                index.insert(
                    rec.blake3_hash,
                    IndexEntry {
                        blake3_hash: rec.blake3_hash,
                        offset,
                        raw_size: rec.raw_size,
                        stored_size: rec.stored_size,
                        segment_id: seg_id,
                        flags: rec.flags,
                        payload_crc: rec.payload_crc,
                        _pad: 0,
                    },
                );
                offset = next_offset;
            }
            active_seg_id = seg_id;
            active_offset = offset;
            segments.insert(seg_id, file);
        }
        let mut engine = Self {
            dir,
            segments,
            active_seg_id,
            active_offset,
            index,
            backend,
        };

        if engine.active_seg_id == 0 {
            engine.rotate_segment()?;
        }
        Ok(engine)
    }

    fn seg_path(dir: &Path, seg_id: u32) -> PathBuf {
        dir.join(format!("seg_{:06}.pak", seg_id))
    }

    fn snapshot_entries_valid(
        dir: &Path,
        seg_ids: &[u32],
        snap_seg: u32,
        snap_offset: u64,
        index: &HashMap<[u8; 32], IndexEntry>,
        ) -> bool {
        let mut lens = HashMap::with_capacity(seg_ids.len());
        for &id in seg_ids {
            match fs::metadata(Self::seg_path(dir, id)) {
                Ok(meta) => {
                    lens.insert(id, meta.len());
                }
                Err(e) => {
                    eprintln!("[snapshot] cannot stat seg {}: {}, fallback to full scan", id, e);
                    return false;
                }
            }
        }

        for entry in index.values() {
            if entry.segment_id > snap_seg {
                eprintln!("[snapshot] entry from future seg {}, fallback to full scan", entry.segment_id);
                return false;
            }
            
            if entry.segment_id == snap_seg && entry.offset >= snap_offset {
                eprintln!(
                    "[snapshot] stale entry in snap_seg at offset {} >= snap_offset {}, fallback",
                    entry.offset, snap_offset
                );
                return false;
            }
            
            let Some(&len) = lens.get(&entry.segment_id) else {
                eprintln!("[snapshot] entry references missing seg {}, fallback to full scan", entry.segment_id);
                return false;
            };
            let end = entry
                .offset
                .checked_add(REC_HEADER_SIZE as u64)
                .and_then(|v| v.checked_add(entry.stored_size))
                .and_then(|v| v.checked_add(padding_len(entry.stored_size) as u64));

            if entry.offset < SEG_HEADER_SIZE as u64
                || end.map_or(true, |v| v > len)
            {
                eprintln!(
                    "[snapshot] stale entry in seg {} at offset {}, fallback to full scan",
                    entry.segment_id, entry.offset
                );
                return false;
            }
        }
        true
    }

    fn rotate_segment(&mut self) -> io::Result<()> {
        let next_id = self.active_seg_id + 1;
        let path = Self::seg_path(&self.dir, next_id);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&path)?;

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as i64;

        let hdr = SegmentHeader {
            version: 1,
            flags: 0,
            segment_id: next_id,
            created_at: now,
        };
        self.backend.write_at(&file, &hdr.to_bytes(), 0)?;
        file.sync_data()?;

        self.segments.insert(next_id, file);
        self.active_seg_id = next_id;
        self.active_offset = SEG_HEADER_SIZE as u64;
        Ok(())
    }

    pub fn put(
        &mut self,
        raw: &[u8],
        try_compress: bool,
        sync: bool,
        ) -> io::Result<([u8; 32], bool)> {
        let hash = *blake3::hash(raw).as_bytes();
        if self.index.contains_key(&hash) {
            return Ok((hash, false));
        }

        let (payload, flags): (Vec<u8>, u16) = if try_compress && !raw.is_empty() {
            match zstd::bulk::compress(raw, 1) {
                Ok(comp) if comp.len() * 10 < raw.len() * 9 => (comp, FLAG_ZSTD),
                _ => (Vec::new(), FLAG_RAW),
            }
        } else {
            (Vec::new(), FLAG_RAW)
        };

        let data_slice: &[u8] = if flags == FLAG_ZSTD { &payload } else { raw };
        let payload_crc = crc32fast::hash(data_slice);
        let stored_size = data_slice.len() as u64;
        let pad = padding_len(stored_size);
        let total_rec_size = (REC_HEADER_SIZE as u64)
            .checked_add(stored_size)
            .and_then(|v| v.checked_add(pad as u64))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "record too large"))?; 

        if self.active_offset > SEG_HEADER_SIZE as u64
        {
            let end = self.active_offset
                .checked_add(total_rec_size)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset overflow"))?;
            if end > SEGMENT_SOFT_CAP {
                self.rotate_segment()?;
            }
        }

        let rec = RecordHeader {
            flags,
            blake3_hash: hash,
            raw_size: raw.len() as u64,
            stored_size,
            payload_crc,
        };

        let backend = self.backend.clone();
        let offset = self.active_offset;
        let file = self.segments.get_mut(&self.active_seg_id).unwrap();
        
        backend.write_at(file, &rec.to_bytes(), offset)?;
        backend.write_at(file, data_slice, offset + REC_HEADER_SIZE as u64)?;
    
        if pad > 0 {
            static ZEROS: [u8; BLOCK_SIZE] = [0u8; BLOCK_SIZE];
            backend.write_at(
                file, 
                &ZEROS[..pad], 
                offset + REC_HEADER_SIZE as u64 + stored_size,
            )?;
        }
        if sync {
            backend.sync(file)?;
        }

        self.index.insert(
            hash,
            IndexEntry {
                blake3_hash: hash,
                offset,
                raw_size: raw.len() as u64,
                stored_size,
                segment_id: self.active_seg_id,
                flags,
                payload_crc,    
                _pad: 0,
            },
        );
        self.active_offset = self.active_offset
            .checked_add(total_rec_size)
            .ok_or_else(|| io::Error::new(
                io::ErrorKind::InvalidData, 
                "active offset overflow",
                ))?;
        Ok((hash, true))
    }

    pub fn sync_active(&self) -> io::Result<()> {
        if let Some(f) = self.segments.get(&self.active_seg_id) {
            self.backend.sync(f)?;
        }
        Ok(())
    }

    pub fn save_snapshot(&self) -> io::Result<()> {
        snapshot::save_snapshot(&self.dir, self.active_seg_id, self.active_offset, &self.index)
    }

    pub fn active_seg_id(&self) -> u32 {
        self.active_seg_id
    }

    pub fn active_offset(&self) -> u64 {
        self.active_offset
    }

    pub fn get(&self, hash: &[u8; 32]) -> io::Result<Vec<u8>> {
        let entry = self
            .index
            .get(hash)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "blob not found"))?;
        let backend = self.backend.clone();
        let file = &self.segments[&entry.segment_id];
        
        let file_len = file.metadata()?.len();
        let payload_off = entry.offset
            .checked_add(REC_HEADER_SIZE as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "offset overflow"))?;
        let payload_end = payload_off
            .checked_add(entry.stored_size)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "size overflow"))?;
            
        if payload_end > file_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData, 
                "entry beyond segment file",
            ));
        }
        let stored_len : usize = entry.stored_size.try_into().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "size exceeds usize")
        })?;
        
        let mut buf = vec![0u8; stored_len];
        backend.read_at(file, &mut buf, payload_off)?;

        if crc32fast::hash(&buf) != entry.payload_crc {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "payload crc mismatch"));
        }

        let raw = if entry.flags == FLAG_ZSTD {
            zstd::bulk::decompress(&buf, entry.raw_size as usize)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
        } else {
            buf
        };
        
        if blake3::hash(&raw).as_bytes() != &entry.blake3_hash {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "blob hash mismatch"));
        }
        Ok(raw) 
    }

    pub fn get_raw_range(&self, hash: &[u8; 32], start: u64, len: u64) -> io::Result<Vec<u8>> {
        let entry = self
            .index
            .get(hash)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "blob not found"))?;
        if entry.flags != FLAG_RAW {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "byte-range only supported on raw blobs",
            ));
        }
        
        let end = start
            .checked_add(len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "range overflow"))?;
        if end > entry.raw_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "range out of bounds",
            ));
        }
        
        let backend = self.backend.clone();
        let file = &self.segments[&entry.segment_id];
        
        let read_off = entry
            .offset
            .checked_add(REC_HEADER_SIZE as u64)
            .and_then(|v| v.checked_add(start))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "offset overflow"))?;
        
        let read_end = read_off
            .checked_add(len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "range overflow"))?;
        
        if read_end > file.metadata()?.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "range beyond segment file",
            ));
        }
        let len_usize: usize = len.try_into().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "len exceeds usize")
        })?;
        let mut buf = vec![0u8; len_usize];
        backend.read_at(file, &mut buf, read_off)?;
        Ok(buf)
    }

    pub fn verify_all(&self) -> io::Result<(usize, usize)> {
        // get() sudah memverifikasi CRC payload dan blake3 terhadap hash,
        // jadi tidak perlu hash dua kali di sini.
        let ok = self
            .index
            .par_iter()
            .filter(|(hash, _)| self.get(hash).is_ok())
            .count();
        Ok((ok, self.index.len() - ok))
    }
    
    pub fn sync_all(&self) -> io::Result<()> {
        for f in self.segments.values() {
            self.backend.sync(f)?;
        }
        Ok(())
    }
}
