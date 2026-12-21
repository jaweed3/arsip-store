use crate::engine::IndexEntry;
use crc32fast::Hasher;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::Path
};

const SNAP_MAGIC: [u8; 8] = *b"ARSIPIDX";
const SNAP_HEADER_SIZE: usize = 32;
const SNAP_VERSION: u16 = 2;
const ENTRY_SIZE: usize = 72;
const FOOTER_SIZE: usize = 4;

pub fn save_snapshot(
    dir: &Path,
    last_seg_id: u32,
    last_offset: u64,
    index: &HashMap<[u8; 32], IndexEntry>
) -> io::Result<()> {
    let tmp_path = dir.join("index.snap.tmp") ;
    let final_path = dir.join("index.snap");

    let file = File::create(&tmp_path)?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut hasher = Hasher::new();

    let mut hdr = [0u8; SNAP_HEADER_SIZE];
    hdr[0..8].copy_from_slice(&SNAP_MAGIC);
    hdr[8..10].copy_from_slice(&SNAP_VERSION.to_le_bytes());
    hdr[12..16].copy_from_slice(&last_seg_id.to_le_bytes());
    hdr[16..24].copy_from_slice(&last_offset.to_le_bytes());
    hdr[24..32].copy_from_slice(&(index.len() as u64).to_le_bytes());

    writer.write_all(&hdr)?;
    hasher.update(&hdr);

    let mut buf = [0u8; ENTRY_SIZE];
    for entry in index.values() {
        buf[0..32].copy_from_slice(&entry.blake3_hash);
        buf[32..40].copy_from_slice(&entry.offset.to_le_bytes());
        buf[40..48].copy_from_slice(&entry.raw_size.to_le_bytes());
        buf[48..56].copy_from_slice(&entry.stored_size.to_le_bytes());
        buf[56..60].copy_from_slice(&entry.segment_id.to_le_bytes());
        buf[60..62].copy_from_slice(&entry.flags.to_le_bytes());
        buf[62..64].fill(0);
        buf[64..68].copy_from_slice(&entry.payload_crc.to_le_bytes());
        buf[68..72].fill(0);
        
        writer.write_all(&buf)?;
        hasher.update(&buf);
    }
    
    let crc = hasher.finalize();
    writer.write_all(&crc.to_le_bytes())?;
    writer.flush()?;
    
    let file = writer.into_inner().map_err(|e| e.into_error())?;
    file.sync_data()?;
    fs::rename(&tmp_path, &final_path)?;
    
    Ok(())
}

pub fn load_snapshot(dir: &Path) -> Option<(u32, u64, HashMap<[u8; 32], IndexEntry>)> {
    let path = dir.join("index.snap");
    let data = fs::read(&path).ok()?;
    
    if data.len() < SNAP_HEADER_SIZE + FOOTER_SIZE {
        return None;
    }
    
    let payload_len = data.len() - FOOTER_SIZE;
    let stored_crc = u32::from_le_bytes(data[payload_len..].try_into().ok()?);
    
    if crc32fast::hash(&data[..payload_len]) != stored_crc {
        eprintln!("[snapshot] crc mismatch, fallback to full scan");
        return None;
    }
    
    if data[0..8] != SNAP_MAGIC {
        return None;
    }
    
    let version = u16::from_le_bytes(data[8..10].try_into().ok()?);
    if version != SNAP_VERSION {
        return None;
    }
    
    let last_seg_id = u32::from_le_bytes(data[12..16].try_into().ok()?);
    let last_offset = u64::from_le_bytes(data[16..24].try_into().ok()?);
    let entry_count = u64::from_le_bytes(data[24..32].try_into().ok()?) as usize;
    
    let expected = entry_count
    .checked_mul(ENTRY_SIZE)
    .and_then(|n| n.checked_add(SNAP_HEADER_SIZE));
    
    if expected != Some(payload_len) {
        eprintln!("[snapshot] size mismatch, fallback to full scan");
        return None;
    }
    
    let mut index = HashMap::with_capacity(entry_count);
    let mut pos =  SNAP_HEADER_SIZE;
    
    for _ in 0..entry_count {
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&data[pos..pos + 32]);
        let entry = IndexEntry {
            blake3_hash: hash,
            offset: u64::from_le_bytes(data[pos + 32..pos + 40].try_into().ok()?),
            raw_size: u64::from_le_bytes(data[pos + 40..pos + 48].try_into().ok()?),
            stored_size: u64::from_le_bytes(data[pos + 48..pos + 56].try_into().ok()?),
            segment_id: u32::from_le_bytes(data[pos + 56..pos + 60].try_into().ok()?),
            flags: u16::from_le_bytes(data[pos + 60..pos + 62].try_into().ok()?),
            payload_crc: u32::from_le_bytes(data[pos + 64..pos +  68].try_into().ok()?),
            _pad: 0
        };
        index.insert(hash, entry);
        pos += ENTRY_SIZE;
    }
    
    Some((last_seg_id, last_offset, index))
}
