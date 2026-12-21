use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::FileExt,
    path::Path,
};

use serde::{Deserialize, Serialize};
const FRAME_HEADER_SIZE: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaRecord {
    pub v: u16,
    pub op: String,
    pub ts: i64,
    #[serde(with = "serde_bytes")]
    pub blob_hash: Vec<u8>,
    pub orig_path: String,
    pub orig_name: String,
    pub mime: String,
    pub source: String,
}

pub struct MetaLog {
    file: File,
    offset: u64,
    pub records: Vec<MetaRecord>,
}

impl MetaLog {
    pub fn open<P: AsRef<Path>>(dir: P) -> io::Result<Self> {
        let path = dir.as_ref().join("meta.log");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)?;

        let file_len = file.metadata()?.len();
        let mut offset = 0u64;
        let mut records = Vec::new();

        while offset < file_len {
            if offset + FRAME_HEADER_SIZE as u64 > file_len {
                eprintln!(
                    "[meta recover] truncated frame header at {}, truncating",
                    offset
                );
                file.set_len(offset)?;
                break;
            }

            let mut hdr = [0u8; FRAME_HEADER_SIZE];
            file.read_exact_at(&mut hdr, offset)?;
            let len = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as u64;
            let expected_crc = u32::from_le_bytes(hdr[4..8].try_into().unwrap());

            let payload_start = offset + FRAME_HEADER_SIZE as u64;
            let next_offset = payload_start + len;
            if next_offset > file_len {
                eprintln!("[meta recover] partial payload at {}, truncating", offset);
                file.set_len(offset)?;
                break;
            }

            let mut payload = vec![0u8; len as usize];
            file.read_exact_at(&mut payload, payload_start)?;

            if crc32fast::hash(&payload) != expected_crc {
                eprintln!("[meta recover] crc mismatch at {}, truncating", offset);
                file.set_len(offset)?;
                break;
            }

            let rec: MetaRecord = match ciborium::from_reader(&payload[..]) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!(
                        "[meta recover] cbor decode error at {} ({}), truncating",
                        offset, e
                    );
                    file.set_len(offset)?;
                    break;
                }
            };

            records.push(rec);
            offset = next_offset;
        }

        Ok(Self {
            file,
            offset,
            records,
        })
    }

    pub fn append(&mut self, record: MetaRecord, sync: bool) -> io::Result<()> {
        let mut payload = Vec::new();
        ciborium::into_writer(&record, &mut payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

        let len = payload.len() as u32;
        let crc = crc32fast::hash(&payload);

        let mut frame = Vec::with_capacity(FRAME_HEADER_SIZE + payload.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(&payload);

        self.file.write_all_at(&frame, self.offset)?;
        if sync {
            self.file.sync_data()?;
        }

        self.offset += frame.len() as u64;
        self.records.push(record);
        Ok(())
    }

    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }
}
