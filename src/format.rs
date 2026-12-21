use std::io;

pub const SEG_MAGIC: [u8; 8] = *b"ARSIPPAK";
pub const REC_MAGIC: [u8; 4] = *b"BLOB";
pub const BLOCK_SIZE: usize = 4096;
pub const SEG_HEADER_SIZE: usize = BLOCK_SIZE;
pub const REC_HEADER_SIZE: usize = 64;

pub const FLAG_RAW: u16 = 0;
pub const FLAG_ZSTD: u16 = 1;

#[derive(Debug, Clone, Copy)]
pub struct SegmentHeader {
    pub version: u16,
    pub flags: u16,
    pub segment_id: u32,
    pub created_at: i64,
}

impl SegmentHeader {
    // add code here
    pub fn to_bytes(&self) -> [u8; SEG_HEADER_SIZE] {
        let mut buf = [0u8; SEG_HEADER_SIZE];
        buf[0..8].copy_from_slice(&SEG_MAGIC);
        buf[8..10].copy_from_slice(&self.version.to_le_bytes());
        buf[10..12].copy_from_slice(&self.flags.to_le_bytes());
        buf[12..16].copy_from_slice(&self.segment_id.to_le_bytes());
        buf[16..24].copy_from_slice(&self.created_at.to_le_bytes());
        buf
    }

    pub fn from_bytes(buf: &[u8; SEG_HEADER_SIZE]) -> io::Result<Self> {
        if buf[0..8] != SEG_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid segment magic!",
            ));
        }

        Ok(Self {
            version: u16::from_le_bytes(buf[8..10].try_into().unwrap()),
            flags: u16::from_le_bytes(buf[10..12].try_into().unwrap()),
            segment_id: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
            created_at: i64::from_le_bytes(buf[16..24].try_into().unwrap()),
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RecordHeader {
    pub flags: u16,
    pub blake3_hash: [u8; 32],
    pub raw_size: u64,
    pub stored_size: u64,
    pub payload_crc: u32
}

impl RecordHeader {
    pub fn to_bytes(&self) -> [u8; REC_HEADER_SIZE] {
        let mut buf = [0u8; REC_HEADER_SIZE];
        buf[0..4].copy_from_slice(&REC_MAGIC);
        buf[4..6].copy_from_slice(&self.flags.to_le_bytes());
        buf[8..40].copy_from_slice(&self.blake3_hash);
        buf[40..48].copy_from_slice(&self.raw_size.to_le_bytes());
        buf[48..56].copy_from_slice(&self.stored_size.to_le_bytes());
        buf[56..60].copy_from_slice(&self.payload_crc.to_le_bytes());

        let crc = crc16_header(&buf);
        buf[6..8].copy_from_slice(&crc.to_le_bytes());
        buf
    }

    pub fn from_bytes(buf: &[u8; REC_HEADER_SIZE]) -> io::Result<Self> {
        if buf[0..4] != REC_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid record magic",
            ));
        }
        let stored_crc = u16::from_le_bytes(buf[6..8].try_into().unwrap());
        if stored_crc != crc16_header(buf) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "header crc mismatch",
            ));
        }
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&buf[8..40]);
        Ok(Self {
            flags: u16::from_le_bytes(buf[4..6].try_into().unwrap()),
            blake3_hash: hash,
            raw_size: u64::from_le_bytes(buf[40..48].try_into().unwrap()),
            stored_size: u64::from_le_bytes(buf[48..56].try_into().unwrap()),
            payload_crc: u32::from_le_bytes(buf[56..60].try_into().unwrap()),
        })
    }
}

pub fn padding_len(stored_size: u64) -> usize {
    let block = BLOCK_SIZE as u64;
    let rem = ((REC_HEADER_SIZE as u64 % block) + (stored_size % block)) % block;
    let rem = rem as usize;
    if rem == 0 { 0 } else { BLOCK_SIZE - rem }
}

pub fn crc16_header(buf: &[u8; REC_HEADER_SIZE]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for (i, &b) in buf.iter().enumerate() {
        if i == 6 || i == 7 {
            continue;
        }
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}
