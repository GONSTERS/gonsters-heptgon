//! `heptgonctl backup` (FR-M09): the files to restore a gateway with, in one tar archive.
//!
//! The archive is written by hand (POSIX ustar, no compression): it is small, and `tar` of any
//! system reads it. It holds what the directories hold, keys and passwords included, so it is
//! created readable by its owner only.
//!
//! Root runs it, and a service owns some of the directories. So every entry is opened first, below
//! its open directory and never through a link, and what is stored is what was opened.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, Dir, Mode, OFlags, openat};
use rustix::io::Errno;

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
    // No file of a gateway runs as its owner, so a set-user-ID bit is not one to restore.
    let bits = if kind == b'0' { 0o777 } else { 0o7777 };
    octal(&mut h[100..108], u64::from(meta.mode() & bits))?;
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

/// Adds `name` in the open directory `parent` and, for a directory, what is in it. `path` is what
/// it is stored as, without the leading `/`.
fn add(
    out: &mut dyn Write,
    parent: BorrowedFd<'_>,
    name: &OsStr,
    path: &Path,
    files: &mut Counts,
    err: &mut dyn Write,
) -> io::Result<()> {
    let shown = || crate::printable(&path.display().to_string());
    // NONBLOCK: opening a pipe would wait for its other end.
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let opened = match openat(parent, name, flags, Mode::empty()) {
        Ok(fd) => Some(File::from(fd)),
        // A link, or a socket.
        Err(Errno::LOOP | Errno::NXIO) => None,
        // Removed since the directory was listed.
        Err(Errno::NOENT) if path.parent().is_some_and(|p| p != Path::new("/")) => {
            files.missed += 1;
            return writeln!(err, "left out, gone meanwhile: {}", shown());
        }
        Err(e) => return Err(e.into()),
    };
    let opened = match opened {
        Some(file) => {
            let meta = file.metadata()?;
            (meta.is_dir() || meta.is_file()).then_some((file, meta))
        }
        None => None,
    };
    let Some((file, meta)) = opened else {
        writeln!(err, "left out, not a file or directory: {}", shown())?;
        return Ok(());
    };
    let Some(stored) = path.to_str() else {
        files.missed += 1;
        return writeln!(err, "left out, its name is not UTF-8: {}", shown());
    };
    let stored = stored.trim_start_matches('/');
    if meta.is_dir() {
        out.write_all(&header(&format!("{stored}/"), &meta, 0, b'5')?)?;
        let mut names = Vec::new();
        for entry in Dir::read_from(&file)? {
            let name = entry?.file_name().to_owned();
            if !matches!(name.to_bytes(), b"." | b"..") {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            let name = OsStr::from_bytes(name.to_bytes());
            add(out, file.as_fd(), name, &path.join(name), files, err)?;
        }
    } else {
        let size = meta.len();
        out.write_all(&header(stored, &meta, size, b'0')?)?;
        if io::copy(&mut file.take(size), out)? != size {
            return Err(io::Error::other("a file became shorter while it was read"));
        }
        let padding = size.next_multiple_of(BLOCK as u64) - size;
        io::copy(&mut io::repeat(0).take(padding), out)?;
        files.files += 1;
    }
    Ok(())
}

fn write_archive(out: &mut dyn Write, dirs: &[PathBuf], err: &mut dyn Write) -> io::Result<Counts> {
    let mut files = Counts::default();
    for dir in dirs {
        add(out, CWD, dir.as_os_str(), dir, &mut files, err)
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
        Ok(Counts { files, missed }) => {
            let _ = writeln!(out, "{}: {files} files", file.display());
            let _ = writeln!(
                err,
                "The archive holds passwords and keys. Keep it as safe as the gateway."
            );
            if missed > 0 {
                let _ = writeln!(err, "NOT complete: {missed} left out, see above");
                return EXIT_INCOMPLETE;
            }
            0
        }
        Err(e) => {
            // Half a backup must not look like one.
            let _ = fs::remove_file(file);
            let _ = writeln!(err, "{}", crate::printable(&e.to_string()));
            1
        }
    }
}

/// A file that could not be stored was left out: the archive is there, but not complete.
const EXIT_INCOMPLETE: u8 = 3;

/// Counts of one archive.
#[derive(Default)]
struct Counts {
    files: u64,
    missed: u64,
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

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("heptgon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("dir")).unwrap();
        root
    }

    /// Root makes the backup, and a service owns some of the directories.
    #[test]
    fn a_file_exchanged_for_a_link_is_not_followed() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = scratch("swap");
        let dir = root.join("dir");
        fs::write(root.join("secret"), "TOP-SECRET").unwrap();
        fs::create_dir(root.join("other")).unwrap();
        fs::write(root.join("other/inner"), "TOP-SECRET").unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let (file, link) = (root.join("f"), root.join("l"));
                while !stop.load(Ordering::Relaxed) {
                    fs::write(&file, "plain").unwrap();
                    fs::rename(&file, dir.join("a")).unwrap();
                    std::os::unix::fs::symlink(root.join("secret"), &link).unwrap();
                    fs::rename(&link, dir.join("a")).unwrap();
                    let _ = fs::remove_file(dir.join("sub"));
                    let _ = fs::create_dir(dir.join("sub"));
                    let _ = fs::write(dir.join("sub/inner"), "plain");
                    let _ = fs::remove_dir_all(dir.join("sub"));
                    let _ = std::os::unix::fs::symlink(root.join("other"), dir.join("sub"));
                }
            });
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut leaked = false;
            while !leaked && std::time::Instant::now() < until {
                let mut archive = Vec::new();
                let _ = write_archive(&mut archive, std::slice::from_ref(&dir), &mut io::sink());
                leaked = archive.windows(10).any(|w| w == b"TOP-SECRET");
            }
            stop.store(true, Ordering::Relaxed);
            assert!(!leaked);
        });
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn set_user_id_bits_of_files_are_not_kept() {
        let root = scratch("suid");
        let file = root.join("dir/f");
        fs::write(&file, "x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o6755)).unwrap();
        fs::set_permissions(root.join("dir"), fs::Permissions::from_mode(0o2750)).unwrap();
        let mut archive = Vec::new();
        write_archive(&mut archive, &[root.join("dir")], &mut io::sink()).unwrap();
        assert_eq!(&archive[100..107], b"0002750");
        assert_eq!(&archive[BLOCK + 100..BLOCK + 107], b"0000755");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_name_that_cannot_be_stored_is_left_out_and_told_without_control_characters() {
        use std::os::unix::ffi::OsStrExt as _;
        let root = std::env::temp_dir().join(format!("heptgon-backup-odd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("etc");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("good"), "x").unwrap();
        fs::write(dir.join(OsStr::from_bytes(b"bad\xff\x1b")), "x").unwrap();
        let file = root.join("b.tar");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(backup(&file, &[dir], &mut out, &mut err), EXIT_INCOMPLETE);
        assert!(file.exists(), "the rest is in the archive");
        assert!(String::from_utf8_lossy(&out).ends_with("1 files\n"));
        assert!(!err.contains(&0x1b));
        let _ = fs::remove_dir_all(root);
    }
}
