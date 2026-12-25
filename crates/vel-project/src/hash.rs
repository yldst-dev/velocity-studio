use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use xxhash_rust::xxh3::Xxh3;

use crate::{PARTIAL_HASH_CHUNK_BYTES, ProjectError};

pub fn compute_partial_xxh3(path: &Path) -> Result<(String, u64), ProjectError> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut hasher = Xxh3::new();
    let mut buf = vec![0u8; PARTIAL_HASH_CHUNK_BYTES];

    let read_window =
        |f: &mut File, offset: u64, h: &mut Xxh3, b: &mut [u8]| -> Result<(), ProjectError> {
            f.seek(SeekFrom::Start(offset))?;
            let mut total = 0usize;
            while total < b.len() {
                let n = f.read(&mut b[total..])?;
                if n == 0 {
                    break;
                }
                total += n;
            }
            h.update(&b[..total]);
            Ok(())
        };

    read_window(&mut file, 0, &mut hasher, &mut buf)?;

    if size > PARTIAL_HASH_CHUNK_BYTES as u64 {
        let mid_offset = (size / 2).saturating_sub((PARTIAL_HASH_CHUNK_BYTES / 2) as u64);
        read_window(&mut file, mid_offset, &mut hasher, &mut buf)?;

        let tail_offset = size.saturating_sub(PARTIAL_HASH_CHUNK_BYTES as u64);
        read_window(&mut file, tail_offset, &mut hasher, &mut buf)?;
    }

    hasher.update(&size.to_le_bytes());
    Ok((format!("{:016x}", hasher.digest()), size))
}
