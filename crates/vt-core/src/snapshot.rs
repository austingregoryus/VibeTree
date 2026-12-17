//! Snapshot files (`.vts`): a scan saved to disk so it can be reopened instantly,
//! compared later, or handed from the elevated fast-scan process back to the app.
//!
//! Layout: magic `VTS1`, u32 meta length, JSON meta, then each column as
//! u64 element count followed by raw little-endian elements.

use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use crate::model::{ScanMeta, Tree};

const MAGIC: &[u8; 4] = b"VTS1";

pub fn save(tree: &Tree, path: &Path) -> anyhow::Result<()> {
    let tmp = path.with_extension("vts.part");
    write(tree, std::fs::File::create(&tmp)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Writes the snapshot to `out` without the temporary-file step of [`save`].
pub fn write(tree: &Tree, out: impl Write) -> anyhow::Result<()> {
    let mut w = BufWriter::with_capacity(1 << 20, out);
    w.write_all(MAGIC)?;
    let meta = serde_json::to_vec(&tree.meta)?;
    w.write_all(&(meta.len() as u32).to_le_bytes())?;
    w.write_all(&meta)?;
    let c = tree.columns();
    col(&mut w, c.names)?;
    col(&mut w, c.name_off)?;
    col(&mut w, c.name_len)?;
    col(&mut w, c.parent)?;
    col(&mut w, c.first_child)?;
    col(&mut w, c.n_children)?;
    col(&mut w, c.size)?;
    col(&mut w, c.alloc)?;
    col(&mut w, c.files)?;
    col(&mut w, c.mtime)?;
    col(&mut w, c.flags)?;
    w.flush()?;
    Ok(())
}

pub fn load(path: &Path) -> anyhow::Result<Tree> {
    let f = std::fs::File::open(path)?;
    // Every length in the file is checked against the bytes actually left before
    // anything is allocated, so a corrupt or tampered snapshot can't ask for more
    // memory than the file itself holds.
    let mut left = f.metadata()?.len();
    let mut r = BufReader::with_capacity(1 << 20, f);
    take(&mut left, 8)?;
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    anyhow::ensure!(&magic == MAGIC, "not a VibeTree snapshot");
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as u64;
    take(&mut left, len)?;
    let mut meta = vec![0u8; len as usize];
    r.read_exact(&mut meta)?;
    let meta: ScanMeta = serde_json::from_slice(&meta)?;
    let l = &mut left;
    let t = Tree::from_columns(
        meta,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
        read_col(&mut r, l)?,
    )?;
    anyhow::ensure!(left == 0, "snapshot has trailing bytes");
    Ok(t)
}

/// Reads only the scan details at the start of a snapshot, without its tree.
pub fn read_meta(path: &Path) -> anyhow::Result<ScanMeta> {
    let f = std::fs::File::open(path)?;
    let mut left = f.metadata()?.len();
    let mut r = BufReader::new(f);
    take(&mut left, 8)?;
    let mut head = [0u8; 8];
    r.read_exact(&mut head)?;
    anyhow::ensure!(&head[..4] == MAGIC, "not a VibeTree snapshot");
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
    take(&mut left, len)?;
    let mut meta = vec![0u8; len as usize];
    r.read_exact(&mut meta)?;
    Ok(serde_json::from_slice(&meta)?)
}

/// Claims `n` of the `left` bytes still unread, or fails if the file is shorter.
fn take(left: &mut u64, n: u64) -> anyhow::Result<()> {
    anyhow::ensure!(n <= *left, "snapshot is truncated or corrupt");
    *left -= n;
    Ok(())
}

fn col<T: bytemuck::Pod>(w: &mut impl Write, v: &[T]) -> std::io::Result<()> {
    w.write_all(&(v.len() as u64).to_le_bytes())?;
    w.write_all(bytemuck::cast_slice(v))
}

fn read_col<T: bytemuck::Pod>(r: &mut impl Read, left: &mut u64) -> anyhow::Result<Vec<T>> {
    take(left, 8)?;
    let mut n = [0u8; 8];
    r.read_exact(&mut n)?;
    let n = u64::from_le_bytes(n);
    let bytes = n.checked_mul(std::mem::size_of::<T>() as u64).ok_or_else(|| anyhow::anyhow!("snapshot column too large"))?;
    take(left, bytes)?;
    let mut v = vec![T::zeroed(); usize::try_from(n)?];
    r.read_exact(bytemuck::cast_slice_mut(&mut v))?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    #[test]
    fn round_trip() {
        let mut r = RawTree::default();
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        r.push(NONE, &w("D:\\"), F_DIR, 0, 0, 0);
        r.push(0, &w("x.bin"), 0, 1234, 4096, 99);
        let t = Tree::from_raw(r, ScanMeta { root_path: "D:\\".into(), mode: "walk".into(), ..Default::default() });
        let p = std::env::temp_dir().join(format!("vt-snap-{}.vts", std::process::id()));
        save(&t, &p).unwrap();
        let u = load(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert_eq!(u.len(), 2);
        assert_eq!(u.path(1), "D:\\x.bin");
        assert_eq!(u.alloc(0), 4096);
        assert_eq!(u.meta.mode, "walk");
    }

    /// Writes `MAGIC`, a valid meta block, then `tail`, and tries to load it.
    fn load_with(tag: &str, meta_len: Option<u32>, tail: &[u8]) -> anyhow::Result<Tree> {
        let meta = serde_json::to_vec(&ScanMeta::default()).unwrap();
        let mut b = MAGIC.to_vec();
        b.extend_from_slice(&meta_len.unwrap_or(meta.len() as u32).to_le_bytes());
        b.extend_from_slice(&meta);
        b.extend_from_slice(tail);
        let p = std::env::temp_dir().join(format!("vt-snap-{tag}-{}.vts", std::process::id()));
        std::fs::write(&p, &b).unwrap();
        let r = load(&p);
        std::fs::remove_file(&p).unwrap();
        r
    }

    #[test]
    fn column_count_beyond_file_is_rejected() {
        // Claims 2^40 u16 names, followed by 6 bytes. Must fail before allocating.
        let mut tail = (1u64 << 40).to_le_bytes().to_vec();
        tail.extend_from_slice(&[0; 6]);
        let e = load_with("count", None, &tail).err().expect("must fail");
        assert!(format!("{e}").contains("truncated"), "{e}");
        // A count that overflows when multiplied by the element size.
        let e = load_with("ovf", None, &u64::MAX.to_le_bytes()).err().expect("must fail");
        assert!(format!("{e}").contains("too large"), "{e}");
    }

    #[test]
    fn meta_length_beyond_file_is_rejected() {
        assert!(load_with("meta", Some(u32::MAX), &[]).is_err());
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut r = RawTree::default();
        r.push(NONE, &"D:\\".encode_utf16().collect::<Vec<u16>>(), F_DIR, 0, 0, 0);
        let t = Tree::from_raw(r, ScanMeta::default());
        let p = std::env::temp_dir().join(format!("vt-snap-trail-{}.vts", std::process::id()));
        save(&t, &p).unwrap();
        let mut b = std::fs::read(&p).unwrap();
        b.push(0);
        std::fs::write(&p, &b).unwrap();
        let r = load(&p);
        std::fs::remove_file(&p).unwrap();
        assert!(r.is_err());
    }
}
