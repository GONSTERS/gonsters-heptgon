//! `heptgonctl backup` (FR-M09): the files to restore a gateway with, in one tar archive.
//!
//! The archive is written by hand (POSIX ustar, no compression): it is small, and `tar` of any
//! system reads it. It holds what the directories hold, keys and passwords included, so it is
//! created readable by its owner only.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// What a backup takes without `--dir` (docs/operations.md). The queue is data in transit.
pub(crate) const DIRS: [&str; 3] = ["/etc/heptgon", "/etc/heptgon-ui", "/var/lib/heptgon-ui"];

const BLOCK: usize = 512;

/// The name field of a ustar header holds 100 bytes, the prefix field 155.
fn split_name(name: &str) -> io::Result<(&str, &str)> {
    if name.len() <= 100 {
        return Ok(("", name));
    }
    name.match_indices('/')
        .map(|(at, _)| (&name[..at], &name[at + 1..]))
        .find(|(prefix, rest)| prefix.len() <= 155 && !rest.is_empty() && rest.len() <= 100)
        .ok_or_else(|| io::Error::other(format!("the path is too long for the archive: {name}")))
}

fn octal(field: &mut [u8], value: u64) -> io::Result<()> {
    let width = field.len() - 1;
    let text = format!("{value:0width$o}");
    if text.len() > width {
        return Err(io::Error::other("a number does not fit the archive header"));
    }
    field[..width].copy_from_slice(text.as_bytes());
    Ok(())
}

fn header(name: &str, meta: &fs::Metadata, size: u64, kind: u8) -> io::Result<[u8; BLOCK]> {
    let mut h = [0_u8; BLOCK];
    let (prefix, name) = split_name(name)?;
    h[..name.len()].copy_from_slice(name.as_bytes());
    octal(&mut h[100..108], u64::from(meta.mode() & 0o7777))?;
    octal(&mut h[108..116], u64::from(meta.uid()))?;
    octal(&mut h[116..124], u64::from(meta.gid()))?;
    octal(&mut h[124..136], size)?;
    octal(&mut h[136..148], u64::try_from(meta.mtime()).unwrap_or(0))?;
    h[148..156].fill(b' ');
    h[156] = kind;
    h[257..265].copy_from_slice(b"ustar\x0000");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    let sum: u64 = h.iter().map(|b| u64::from(*b)).sum();
    octal(&mut h[148..155], sum)?;
    Ok(h)
}

/// Adds `path` and, for a directory, what is in it. Paths are stored without the leading `/`.
fn add(out: &mut dyn Write, path: &Path, files: &mut u64, err: &mut dyn Write) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let name = path
        .to_str()
        .ok_or_else(|| io::Error::other("a file name is not UTF-8"))?
        .trim_start_matches('/');
    if meta.is_dir() {
        out.write_all(&header(&format!("{name}/"), &meta, 0, b'5')?)?;
        let mut entries: Vec<PathBuf> = fs::read_dir(path)?
            .map(|e| e.map(|e| e.path()))
            .collect::<io::Result<_>>()?;
        entries.sort();
        for entry in entries {
            add(out, &entry, files, err)?;
        }
    } else if meta.is_file() {
        let mut data = Vec::new();
        File::open(path)?.read_to_end(&mut data)?;
        out.write_all(&header(name, &meta, data.len() as u64, b'0')?)?;
        out.write_all(&data)?;
        out.write_all(&vec![0; data.len().next_multiple_of(BLOCK) - data.len()])?;
        *files += 1;
    } else {
        writeln!(err, "left out, not a file or directory: {}", path.display())?;
    }
    Ok(())
}

fn write_archive(out: &mut dyn Write, dirs: &[PathBuf], err: &mut dyn Write) -> io::Result<u64> {
    let mut files = 0;
    for dir in dirs {
        add(out, dir, &mut files, err)
            .map_err(|e| io::Error::other(format!("{}: {e}", dir.display())))?;
    }
    out.write_all(&[0; 2 * BLOCK])?;
    out.flush()?;
    Ok(files)
}

/// Writes `file`. Without `dirs`, those of [`DIRS`] that exist.
pub(crate) fn backup(
    file: &Path,
    dirs: &[PathBuf],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let dirs: Vec<PathBuf> = if dirs.is_empty() {
        DIRS.iter()
            .map(PathBuf::from)
            .filter(|d| d.exists())
            .collect()
    } else {
        dirs.to_vec()
    };
    if dirs.is_empty() {
        let _ = writeln!(err, "nothing to back up: {} do not exist", DIRS.join(", "));
        return 1;
    }
    if dirs.iter().any(|d| !d.is_absolute()) {
        let _ = writeln!(err, "--dir takes an absolute path");
        return 1;
    }
    let archive = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
    {
        Ok(f) => f,
        Err(e) => {
            let _ = writeln!(err, "{}: {}", file.display(), e.kind());
            return 1;
        }
    };
    match write_archive(&mut io::BufWriter::new(archive), &dirs, err) {
        Ok(files) => {
            let _ = writeln!(out, "{}: {files} files", file.display());
            let _ = writeln!(
                err,
                "The archive holds passwords and keys. Keep it as safe as the gateway."
            );
            0
        }
        Err(e) => {
            // Half a backup must not look like one.
            let _ = fs::remove_file(file);
            let _ = writeln!(err, "{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn tar_of_the_system_restores_the_files_and_their_modes() {
        let root = std::env::temp_dir().join(format!("heptgon-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let long = "d".repeat(90);
        let config = root.join("etc").join(&long);
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("heptgon.yaml"), "node: {}\n").unwrap();
        let key = config.join("key.pem");
        fs::write(&key, vec![7_u8; 600]).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&key, config.join("link")).unwrap();

        let file = root.join("backup.tar");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let dirs = [root.join("etc")];
        assert_eq!(backup(&file, &dirs, &mut out, &mut err), 0);
        assert!(String::from_utf8_lossy(&out).ends_with("2 files\n"));
        assert!(String::from_utf8_lossy(&err).contains("left out"));
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let restore = root.join("restore");
        fs::create_dir(&restore).unwrap();
        let status = std::process::Command::new("tar")
            .arg("-xpf")
            .arg(&file)
            .arg("-C")
            .arg(&restore)
            .status()
            .unwrap();
        assert!(status.success());
        let restored = restore.join(config.strip_prefix("/").unwrap());
        assert_eq!(fs::read(restored.join("key.pem")).unwrap(), vec![7_u8; 600]);
        assert_eq!(
            fs::metadata(restored.join("key.pem"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        assert!(restored.join("heptgon.yaml").is_file());

        // An existing file is not overwritten.
        assert_eq!(backup(&file, &dirs, &mut out, &mut err), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
