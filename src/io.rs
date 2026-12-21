use std::{fs::File, io, os::unix::fs::FileExt, sync::Arc};

pub trait IoBackend: Send + Sync {
    fn read_at(&self, file: &File, buf: &mut [u8], offset: u64) -> io::Result<()>;
    fn write_at(&self, file: &File, buf: &[u8], offset: u64) -> io::Result<()>;
    fn sync(&self, file: &File) -> io::Result<()>;
}

pub struct PreadBackend;

#[cfg(target_os = "linux")]
mod linux {
    use super::IoBackend;
    use io_uring::{opcode, types, IoUring};
    use std::{
        fs::File,
        io,
        os::unix::io::AsRawFd,
        sync::Mutex
    };
    
    pub struct UringBackend {
        ring: Mutex<IoUring>,
    }
    
    impl UringBackend {
        pub fn new() -> io::Result<Self> {
            let ring = IoUring::builder
                .setup_cqsize(64)
                // .setup_sqpoll(100)
                .build(64)?;
            Ok(Self {ring: Mutex::new(ring)})
        }
        
        fn check(n: i32) -> io::Result<usize> {
            if n < 0 {
                Err(io::Error::from_raw_os_error(-n))
            } else {
                Ok(n as usize)
            }
        }
    }
    
    impl IoBackend for UringBackend {
        fn read_at(&self, file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
            if buf.is_empty {
                return Ok(());
            }
            let len = u32::try_from(buf.len())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "buffer too large"))?;
                
            let e = opcode::Read::new(types::Fd(file.as_raw_fd()), buf.as_mut_ptr(), len)
                .offset(offset)
                .build();
                
            let mut ring = self.ring.lock().unwrap();
            unsafe {
                ring.submission()
                    .push(&e)
                    .map_err(|_| io::Error::other("submission queue full"))?;
            }
            ring.submit_and_wait(1)?;
            
            let cqe = ring
                .completion()
                .next()
                .ok_or_else(|| io::Error::other("no completion event"))?;
            let n = Self::check(cqe.result())?;
            if n != buf.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read"));
            }
            Ok(())
        }
        
        fn write_at(&self, file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
            if buf.is_empty() {
                return Ok(());
            }
            let len = u32::try_from(buf.len())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "buffer too large"))?;
            
            let e = opcode::Write::new(types::Fd(file.as_raw_fd()), buf.as_ptr(), len)
                .offset(offset)
                .build();
            
            let mut ring = self.ring.lock().unwrap();
            unsafe {
                ring.submission()
                    .push(&e)
                    .map_err(|_| io::Error::other("submission queue full"))?;
            }
            ring.submit_and_wait(1)?;
            
            let cqe = ring
                .completion()
                .next()
                .ok_or_else(|| io::Error::other("no completiion event"))?;
                
            let n = Self::check(cqe.result())?;
            if n != buf.len() {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
            }
            Ok(())
        }
        
        fn sync(&self, file: &File) -> io::Result<()> {
            let e = opcode::Fsync::new(types::Fd(file.as_raw_fd))
                .flags(types::FsyncFlags::DATASYNC)
                .build();
                
            let mut ring = self.ring.lock().unwrap();
            unsafe {
                ring.submission()
                    .push(&e)
                    .map_err(|_| io::Error::other("submission queue full"))?;
            }
            ring.submit_and_wait(1)?;
            
            let cqe = ring
                .completion()
                .next()
                .ok_or_else(|| io::Error::other("no completion event"))?;
            Self::check(cqe.result())?;
            Ok(())
        }
    }
}


pub fn default_backend() -> io::Result<Arc<dyn IoBackend>> {
    #[cfg(target_os = "linux")]
    {
        match linux::UringBackend::new() {
            Ok(b) => Ok(Arc::new(b)),
            Err(e) => {
                use std::sync::Arc;

                eprintln!("[io] io_uring unavailable ({}), fallback to pread", e);
                Ok(Arc::new(PreadBackend))
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Arc::new(PreadBackend))
    }
}

impl IoBackend for PreadBackend {
    fn read_at(&self, file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
        file.read_exact_at(buf, offset)
    }
    fn write_at(&self, file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
        file.write_all_at(buf, offset)
    }
    fn sync(&self, file: &File) -> io::Result<()> {
        file.sync_data()
    }
}