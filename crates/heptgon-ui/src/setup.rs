//! `heptgon-ui setup` and `setup --undo`: hands the daemon's config file to the web service and
//! back (FR-U05).
//!
//! This runs as root and the service can write `managed/`. So `managed/` is taken back to root
//! before anything is done in it, and no link is followed to write, `chown` or `chmod`.
//!
//! With no config yet, setup makes only `managed/` and a link to nothing; the service writes the
//! first file (FR-U07).

use std::fs::{self, File, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, PermissionsExt as _, fchown, lchown, symlink,
};
use std::path::{Path, PathBuf};

use crate::files;

/// The accounts that own the parts.
#[derive(Debug, Clone, Copy)]
pub struct Ids {
    /// Owner of the config directory and of what setup records.
    pub root: u32,
    /// The web service.
    pub service: u32,
    /// Group of the daemon.
    pub group: u32,
}

impl Ids {
    /// The accounts of the packages.
    ///
    /// # Errors
    /// An account is missing.
    pub fn of_the_packages() -> Result<Self, String> {
        // shortcut: local accounts only, which is what the packages create; use getent for others.
        let find = |file: &str, name: &str| {
            let table = fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            id_of(&table, name).ok_or_else(|| format!("{file}: there is no `{name}`"))
        };
        Ok(Self {
            root: 0,
            service: find("/etc/passwd", "heptgon-ui")?,
            group: find("/etc/group", "heptgon")?,
        })
    }
}

fn id_of(table: &str, name: &str) -> Option<u32> {
    let mut fields = table
        .lines()
        .map(|l| l.split(':'))
        .find_map(|mut f| (f.next() == Some(name)).then_some(f))?;
    fields.nth(1)?.parse().ok()
}

fn cannot(path: &Path) -> impl Fn(io::Error) -> String {
    move |e| format!("{}: {e}", path.display())
}

/// What is at `path`, the link itself if it is one.
fn look(path: &Path) -> Result<Option<Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(cannot(path)(e)),
    }
}

/// Owner and mode of the config file before setup.
#[derive(Clone, Copy)]
struct Original {
    uid: u32,
    gid: u32,
    mode: u32,
    /// There was no file; the three above are what an undo gives the first one.
    new: bool,
}

struct Layout<'a> {
    ids: Ids,
    /// The path the daemon reads.
    config: &'a Path,
    /// Where `config` points after setup, relative to its directory.
    target: PathBuf,
    managed: PathBuf,
    file: PathBuf,
    /// The original owner and mode, in the directory of root.
    record: PathBuf,
    /// The file on its way back.
    held: PathBuf,
}

impl<'a> Layout<'a> {
    fn new(config: &'a Path, ids: Ids) -> Result<Self, String> {
        let (Some(dir), Some(name)) = (config.parent(), config.file_name()) else {
            return Err(format!("{}: not a file name", config.display()));
        };
        let meta = fs::metadata(dir).map_err(cannot(dir))?;
        if meta.uid() != ids.root || meta.mode() & 0o022 != 0 {
            return Err(format!(
                "{}: only root may own and write the directory of the config",
                dir.display()
            ));
        }
        let with = |prefix: &str, suffix: &str| {
            let mut file = std::ffi::OsString::from(prefix);
            file.push(name);
            file.push(suffix);
            dir.join(file)
        };
        let target = Path::new("managed").join(name);
        Ok(Self {
            ids,
            config,
            managed: dir.join("managed"),
            file: dir.join(&target),
            target,
            record: with("", ".setup"),
            held: with(".", ".undo"),
        })
    }

    /// The config path, which is our link, a plain file or nothing.
    fn config(&self) -> Result<Option<Metadata>, String> {
        let found = look(self.config)?;
        if let Some(meta) = &found {
            let ours = meta.is_symlink()
                && fs::read_link(self.config).map_err(cannot(self.config))? == self.target;
            if !ours && !meta.is_file() {
                return Err(format!(
                    "{}: a link that does not point to {}, or not a file; left as it is",
                    self.config.display(),
                    self.target.display()
                ));
            }
        }
        Ok(found)
    }

    /// Takes `managed/` back to root: the service can then change no name in it.
    fn reclaim(&self) -> Result<(), String> {
        let path = &self.managed;
        let meta = look(path)?.ok_or_else(|| format!("{}: does not exist", path.display()))?;
        if !meta.is_dir() || ![self.ids.root, self.ids.service].contains(&meta.uid()) {
            return Err(format!(
                "{}: not a directory of root or of the service; left as it is",
                path.display()
            ));
        }
        lchown(path, Some(self.ids.root), Some(self.ids.group)).map_err(cannot(path))?;
        fs::set_permissions(path, Permissions::from_mode(0o750)).map_err(cannot(path))
    }

    /// Gives `managed/` to the service. Setgid: what it writes there stays readable by the daemon.
    fn hand_over(&self) -> Result<(), String> {
        let path = &self.managed;
        lchown(path, Some(self.ids.service), Some(self.ids.group)).map_err(cannot(path))?;
        fs::set_permissions(path, Permissions::from_mode(0o2750)).map_err(cannot(path))
    }

    fn read_record(&self) -> Result<Option<Original>, String> {
        if look(&self.record)?.is_none() {
            return Ok(None);
        }
        let text = fs::read_to_string(&self.record).map_err(cannot(&self.record))?;
        let mut numbers = text.split_whitespace().map(str::parse::<u32>);
        match (numbers.next(), numbers.next(), numbers.next()) {
            (Some(Ok(uid)), Some(Ok(gid)), Some(Ok(mode))) => Ok(Some(Original {
                uid,
                gid,
                mode,
                new: text.split_whitespace().nth(3) == Some("new"),
            })),
            _ => Err(format!("{}: not readable", self.record.display())),
        }
    }

    fn write_record(&self, uid: u32, gid: u32, mode: u32, end: &str) -> Result<(), String> {
        let original = format!("{uid} {gid} {mode}{end}\n");
        files::replace(&self.record, original.as_bytes()).map_err(cannot(&self.record))
    }

    /// Makes `managed/` if need be, as root's.
    fn take_managed(&self) -> Result<(), String> {
        if look(&self.managed)?.is_none() {
            let mut builder = fs::DirBuilder::new();
            builder
                .mode(0o750)
                .create(&self.managed)
                .map_err(cannot(&self.managed))?;
        }
        self.reclaim()
    }

    fn unfinished_undo(&self) -> Result<(), String> {
        if look(&self.held)?.is_none() {
            return Ok(());
        }
        Err(format!(
            "{}: left by an unfinished undo; compare it with {} and remove one, or run \
             `heptgon-ui setup --undo`",
            self.held.display(),
            self.config.display()
        ))
    }

    /// The link and `managed/` for a config that the service has yet to write. Can be run again.
    fn setup_empty(&self, linked: bool) -> Result<String, String> {
        let config = self.config.display();
        if !linked {
            self.unfinished_undo()?;
            match self.read_record()? {
                Some(record) if !record.new => return Err(format!("{config}: does not exist")),
                Some(_) => {}
                None if look(&self.file)?.is_some() => {
                    return Err(format!(
                        "{config}: does not exist, but {} does; move one of them there",
                        self.file.display()
                    ));
                }
                None => {
                    self.write_record(self.ids.root, self.ids.group, 0o640, " new")?;
                }
            }
        }
        self.take_managed()?;
        self.hand_over()?;
        if linked {
            return Ok(format!("{config}: already set up\n"));
        }
        // Fails, and replaces nothing, if a file has appeared meanwhile.
        symlink(&self.target, self.config)
            .and_then(|()| files::sync_parent(self.config))
            .map_err(cannot(self.config))?;
        if look(&self.file)?.is_some() {
            return Ok(format!(
                "{config}: the link to {} was made again\n",
                self.file.display()
            ));
        }
        Ok(format!(
            "{config}: there is no config yet; heptgon-ui will write the first one. Next: \
             sudo systemctl enable --now heptgon-first-run.path heptgon-ui && \
             sudo systemctl restart heptgon-ui\n"
        ))
    }

    /// A name for an earlier version in `managed/` that nothing has yet.
    fn free_name(&self) -> Result<PathBuf, String> {
        let mut base = self.file.clone().into_os_string();
        base.push(".before-setup");
        let mut name = PathBuf::from(&base);
        let mut number = 0_u32;
        while look(&name)?.is_some() {
            number += 1;
            let mut next = base.clone();
            next.push(format!(".{number}"));
            name = next.into();
        }
        Ok(name)
    }

    /// The link is there but not the file it points to.
    fn lost(&self) -> String {
        let config = self.config.display();
        format!(
            "{}: is gone, and {config} is a link to it. Remove the link (`sudo rm {config}`), \
             write the config to {config} (from a backup, or from the example beside it), then run \
             `heptgon-ui setup` or `heptgon-ui setup --undo` again",
            self.file.display()
        )
    }

    fn setup(&self) -> Result<String, String> {
        let done = |what: &str| format!("{}: {what}\n", self.config.display());
        let Some(meta) = self.config()? else {
            return self.setup_empty(false);
        };
        if meta.is_symlink() {
            let held = look(&self.held)?.is_some();
            let file = look(&self.file)?;
            if !held && file.is_none() {
                return match self.read_record()? {
                    Some(record) if record.new => self.setup_empty(true),
                    _ => Err(self.lost()),
                };
            }
            if !file.is_some_and(|m| m.is_file()) {
                return Err(format!(
                    "{}: not a regular file; run `heptgon-ui setup --undo`",
                    self.file.display()
                ));
            }
            return Ok(done("already set up"));
        }
        self.unfinished_undo()?;
        let text = fs::read(self.config).map_err(cannot(self.config))?;
        // Only once: a later run sees what a hand edit left, not what the operator had. After an
        // empty install there was nothing, and from now on a missing file is a lost one.
        match self.read_record()? {
            None => self.write_record(meta.uid(), meta.gid(), meta.mode() & 0o7777, "")?,
            Some(r) if r.new => self.write_record(r.uid, r.gid, r.mode, "")?,
            Some(_) => {}
        }
        self.take_managed()?;
        // Someone edited the file by hand over the link: what was in `managed/` is kept.
        if let Some(old) = look(&self.file)?
            && (!old.is_file() || fs::read(&self.file).map_err(cannot(&self.file))? != text)
        {
            fs::rename(&self.file, self.free_name()?).map_err(cannot(&self.file))?;
        }
        let temp = files::write_temp(&self.file, 0o640, &text).map_err(cannot(&self.file))?;
        File::open(&temp)
            .and_then(|f| fchown(&f, Some(self.ids.service), Some(self.ids.group)))
            .and_then(|()| fs::rename(&temp, &self.file))
            .and_then(|()| files::sync_parent(&self.file))
            .map_err(cannot(&self.file))?;
        self.hand_over()?;
        // Last, and in one step: until here the daemon reads the untouched file.
        let link = self.held.with_extension("link");
        let _ = fs::remove_file(&link);
        symlink(&self.target, &link)
            .and_then(|()| fs::rename(&link, self.config))
            .and_then(|()| files::sync_parent(self.config))
            .map_err(cannot(self.config))?;
        Ok(done(
            "handed to heptgon-ui. Restart it: sudo systemctl try-restart heptgon-ui",
        ))
    }

    fn one_name(path: &Path) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(cannot(path))?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(format!(
                "{}: not a regular file with one name; left as it is",
                path.display()
            ));
        }
        Ok(())
    }

    /// Gives a file its original owner and mode, if it is a regular file with one name.
    fn restore(path: &Path, original: Original) -> Result<(), String> {
        Self::one_name(path)?;
        let file = File::open(path).map_err(cannot(path))?;
        fchown(&file, Some(original.uid), Some(original.gid))
            .and_then(|()| file.set_permissions(Permissions::from_mode(original.mode)))
            .and_then(|()| file.sync_all())
            .map_err(cannot(path))
    }

    /// Puts the held file at `config` as a new file: a descriptor the service still has open
    /// then writes to nothing anyone reads.
    fn copy_back(&self, original: Original) -> Result<(), String> {
        Self::one_name(&self.held)?;
        let bytes = fs::read(&self.held).map_err(cannot(&self.held))?;
        let temp = files::write_temp(self.config, 0o600, &bytes).map_err(cannot(self.config))?;
        Self::restore(&temp, original)?;
        fs::rename(&temp, self.config)
            .and_then(|()| files::sync_parent(self.config))
            .map_err(cannot(self.config))
    }

    /// Undoes [`Self::setup_empty`] while no file has been written.
    fn remove_empty(&self, linked: bool) -> Result<String, String> {
        if linked {
            fs::remove_file(self.config)
                .and_then(|()| files::sync_parent(self.config))
                .map_err(cannot(self.config))?;
        }
        fs::remove_file(&self.record).map_err(cannot(&self.record))?;
        // Stays if something else is in it.
        let _ = fs::remove_dir(&self.managed);
        Ok(format!(
            "{}: removed, there was no config before setup. If you enabled it, run: \
             sudo systemctl disable --now heptgon-first-run.path\n",
            self.config.display()
        ))
    }

    fn undo(&self) -> Result<String, String> {
        let found = self.config()?;
        let config = self.config.display();
        let held = look(&self.held)?.is_some();
        let Some(original) = self.read_record()? else {
            return match found {
                Some(meta) if meta.is_file() => Ok(format!("{config}: nothing to undo\n")),
                Some(_) => Err(format!(
                    "{}: does not exist, so the original owner and mode are unknown",
                    self.record.display()
                )),
                None => Err(format!("{config}: does not exist")),
            };
        };
        let mut note = String::new();
        if found.as_ref().is_some_and(Metadata::is_file) {
            // Setup or undo stopped early, or a hand edit replaced the link: this file counts.
            if held {
                // Stopped after the copy: the held file is then the same as this one.
                let same = fs::read(&self.held).map_err(cannot(&self.held))?
                    == fs::read(self.config).map_err(cannot(self.config))?;
                if !same {
                    return Err(format!(
                        "{}: left by an unfinished undo; compare it with {config} and remove one",
                        self.held.display()
                    ));
                }
                fs::remove_file(&self.held).map_err(cannot(&self.held))?;
            }
            Self::restore(self.config, original)?;
            if look(&self.managed)?.is_some() {
                self.reclaim()?;
                if look(&self.file)?.is_some_and(|m| m.is_file()) {
                    let same = fs::read(&self.file).map_err(cannot(&self.file))?
                        == fs::read(self.config).map_err(cannot(self.config))?;
                    if same {
                        fs::remove_file(&self.file).map_err(cannot(&self.file))?;
                    } else {
                        note = format!(
                            "{config} was not a link any more. The other version stays in {}\n",
                            self.file.display()
                        );
                    }
                }
            }
        } else {
            if !held {
                if !original.new && look(&self.file)?.is_none() {
                    return Err(self.lost());
                }
                // From here the service can create nothing, so what is absent stays absent.
                if look(&self.managed)?.is_some() {
                    self.reclaim()?;
                }
                if original.new && look(&self.file)?.is_none() {
                    return self.remove_empty(found.is_some());
                }
                fs::rename(&self.file, &self.held).map_err(cannot(&self.file))?;
            }
            if let Err(e) = self.copy_back(original) {
                fs::rename(&self.held, &self.file).map_err(cannot(&self.held))?;
                self.hand_over()?;
                return Err(e);
            }
            fs::remove_file(&self.held)
                .and_then(|()| files::sync_parent(self.config))
                .map_err(cannot(&self.held))?;
        }
        fs::remove_file(&self.record).map_err(cannot(&self.record))?;
        // Stays if something else is in it.
        let _ = fs::remove_dir(&self.managed);
        Ok(format!("{note}{config}: restored\n"))
    }
}

/// Moves `config` into `managed/`, which the web service owns, and leaves a link. With no config
/// yet, only `managed/` and the link are made. Can be run again.
///
/// # Errors
/// The layout is not one that can be changed safely, or a file operation failed.
pub fn setup(config: &Path, ids: Ids) -> Result<String, String> {
    Layout::new(config, ids)?.setup()
}

/// Puts the file back at `config`, with its original owner and mode. Can be run again.
///
/// # Errors
/// As for [`setup`].
pub fn undo(config: &Path, ids: Ids) -> Result<String, String> {
    Layout::new(config, ids)?.undo()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs::{self, Permissions};
    use std::io::Write as _;
    use std::os::unix::fs::{chown, symlink};
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    const TEXT: &[u8] = b"node:\r\n\tid: a\n";
    const TARGET: &str = "managed/heptgon.yaml";

    /// As root the three accounts differ and so does the owner of the file; else all are the caller.
    struct Env {
        dir: TempDir,
        ids: Ids,
        config: PathBuf,
        file: PathBuf,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let me = fs::metadata(dir.path()).unwrap();
        let ids = if me.uid() == 0 {
            Ids {
                root: 0,
                service: 60001,
                group: 60002,
            }
        } else {
            Ids {
                root: me.uid(),
                service: me.uid(),
                group: me.gid(),
            }
        };
        let config = dir.path().join("heptgon.yaml");
        fs::write(&config, TEXT).unwrap();
        fs::set_permissions(&config, Permissions::from_mode(0o604)).unwrap();
        if me.uid() == 0 {
            chown(&config, Some(60003), Some(60004)).unwrap();
        }
        let file = dir.path().join(TARGET);
        Env {
            dir,
            ids,
            config,
            file,
        }
    }

    impl Env {
        fn setup(&self) -> Result<String, String> {
            setup(&self.config, self.ids)
        }
        fn undo(&self) -> Result<String, String> {
            undo(&self.config, self.ids)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }
    }

    fn stat(path: &Path) -> (u32, u32, u32) {
        let m = fs::symlink_metadata(path).unwrap();
        (m.uid(), m.gid(), m.mode() & 0o7777)
    }

    fn names(dir: &Path) -> Vec<String> {
        let entries = fs::read_dir(dir).unwrap();
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[track_caller]
    fn restored(e: &Env, original: (u32, u32, u32)) {
        assert!(fs::symlink_metadata(&e.config).unwrap().is_file());
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);
        assert_eq!(stat(&e.config), original);
        assert_eq!(names(e.dir.path()), ["heptgon.yaml"]);
    }

    #[test]
    fn setup_twice_then_undo() {
        let e = env();
        let original = stat(&e.config);
        e.setup().unwrap();
        assert_eq!(fs::read_link(&e.config).unwrap(), Path::new(TARGET));
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);
        let Ids {
            service,
            group,
            root,
        } = e.ids;
        assert_eq!(stat(&e.path("managed")), (service, group, 0o2750));
        assert_eq!(stat(&e.file), (service, group, 0o640));
        assert_eq!(stat(&e.path("heptgon.yaml.setup")).0, root);

        // The service has replaced the file since. A second run leaves it alone.
        fs::write(&e.file, b"newer").unwrap();
        let inode = fs::metadata(&e.file).unwrap().ino();
        assert!(e.setup().unwrap().contains("already"));
        assert_eq!(fs::read(&e.config).unwrap(), b"newer");
        assert_eq!(fs::metadata(&e.file).unwrap().ino(), inode);

        fs::write(&e.file, TEXT).unwrap();
        e.undo().unwrap();
        restored(&e, original);
        assert!(e.undo().unwrap().contains("nothing"));
        restored(&e, original);
    }

    #[test]
    fn refuses() {
        let e = env();
        fs::remove_file(&e.config).unwrap();
        assert!(e.undo().unwrap_err().contains("does not exist"));

        let e = env();
        fs::rename(&e.config, e.path("other")).unwrap();
        symlink("other", &e.config).unwrap();
        for result in [e.setup(), e.undo()] {
            assert!(result.unwrap_err().contains("link"));
        }
        assert_eq!(names(e.dir.path()), ["heptgon.yaml", "other"]);

        let e = env();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), e.path("managed")).unwrap();
        let before = stat(elsewhere.path());
        assert!(e.setup().unwrap_err().contains("directory"));
        assert_eq!(stat(elsewhere.path()), before);
        assert!(names(elsewhere.path()).is_empty());
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);

        // A directory that others can write gives no protection.
        let e = env();
        fs::set_permissions(e.dir.path(), Permissions::from_mode(0o777)).unwrap();
        assert!(e.setup().unwrap_err().contains("only root"));
    }

    #[test]
    fn setup_does_not_follow_links_planted_in_managed() {
        let e = env();
        let victim = e.path("victim");
        fs::write(&victim, b"secret").unwrap();
        let before = stat(&victim);
        fs::create_dir(e.path("managed")).unwrap();
        chown(e.path("managed"), Some(e.ids.service), Some(e.ids.group)).unwrap();
        symlink(&victim, &e.file).unwrap();
        let temp = format!("managed/.heptgon.yaml.{}.tmp", std::process::id());
        symlink(&victim, e.path(&temp)).unwrap();
        e.setup().unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"secret");
        assert_eq!(stat(&victim), before);
        assert!(fs::symlink_metadata(&e.file).unwrap().is_file());
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);
    }

    #[test]
    fn undo_wants_a_regular_file_with_one_name() {
        let e = env();
        e.setup().unwrap();
        let victim = e.path("victim");
        fs::write(&victim, b"secret").unwrap();
        let before = stat(&victim);

        fs::remove_file(&e.file).unwrap();
        symlink(&victim, &e.file).unwrap();
        assert!(e.undo().unwrap_err().contains("regular file"));
        fs::remove_file(&e.file).unwrap();
        fs::hard_link(&victim, &e.file).unwrap();
        assert!(e.undo().unwrap_err().contains("regular file"));

        assert_eq!(stat(&victim), before);
        assert_eq!(fs::read(&victim).unwrap(), b"secret");
        // As before the refused run.
        assert_eq!(fs::read_link(&e.config).unwrap(), Path::new(TARGET));
        assert_eq!(fs::read(&e.config).unwrap(), b"secret");
        assert_eq!(stat(&e.path("managed")).2, 0o2750);
    }

    #[test]
    fn a_half_finished_setup_runs_again_or_is_undone() {
        for again in [true, false] {
            let e = env();
            let original = stat(&e.config);
            e.setup().unwrap();
            // As if it had stopped before the link.
            fs::remove_file(&e.config).unwrap();
            fs::write(&e.config, TEXT).unwrap();
            fs::set_permissions(&e.config, Permissions::from_mode(original.2)).unwrap();
            chown(&e.config, Some(original.0), Some(original.1)).unwrap();
            if again {
                e.setup().unwrap();
                assert_eq!(fs::read(&e.config).unwrap(), TEXT);
            }
            e.undo().unwrap();
            restored(&e, original);
        }
    }

    #[test]
    fn a_half_finished_undo_runs_again() {
        let e = env();
        let original = stat(&e.config);
        e.setup().unwrap();
        // As if it had stopped after the first step.
        fs::rename(&e.file, e.path(".heptgon.yaml.undo")).unwrap();
        assert!(e.setup().unwrap_err().contains("setup --undo"));
        e.undo().unwrap();
        restored(&e, original);
    }

    #[test]
    fn a_hand_edit_over_the_link_is_never_lost() {
        let edit = |e: &Env| {
            fs::remove_file(&e.config).unwrap();
            fs::write(&e.config, b"by hand").unwrap();
        };
        let e = env();
        e.setup().unwrap();
        edit(&e);
        assert!(e.undo().unwrap().contains(TARGET));
        assert_eq!(fs::read(&e.config).unwrap(), b"by hand");
        assert_eq!(fs::read(&e.file).unwrap(), TEXT);

        let e = env();
        let original = stat(&e.config);
        e.setup().unwrap();
        edit(&e);
        // What `sed -i` or an editor as root may leave: the service as owner, another mode.
        fs::set_permissions(&e.config, Permissions::from_mode(0o666)).unwrap();
        chown(&e.config, Some(e.ids.service), Some(e.ids.group)).unwrap();
        e.setup().unwrap();
        assert_eq!(fs::read(&e.config).unwrap(), b"by hand");
        let kept = |name: &str| fs::read(e.path(&format!("managed/heptgon.yaml.{name}"))).unwrap();
        assert_eq!(kept("before-setup"), TEXT);

        // A second edit does not overwrite the first copy.
        edit(&e);
        fs::write(&e.config, b"again").unwrap();
        e.setup().unwrap();
        assert_eq!(kept("before-setup"), TEXT);
        assert_eq!(kept("before-setup.1"), b"by hand");

        e.undo().unwrap();
        assert_eq!(fs::read(&e.config).unwrap(), b"again");
        assert_eq!(stat(&e.config), original);
    }

    #[test]
    fn a_lost_managed_file_is_explained() {
        let e = env();
        let original = stat(&e.config);
        e.setup().unwrap();
        fs::remove_file(&e.file).unwrap();
        for result in [e.setup(), e.undo()] {
            let message = result.unwrap_err();
            assert!(
                message.contains("is gone") && message.contains("sudo rm"),
                "{message}"
            );
        }
        // The steps of the message.
        fs::remove_file(&e.config).unwrap();
        fs::write(&e.config, TEXT).unwrap();
        e.undo().unwrap();
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);
        assert_eq!(stat(&e.config), original);
    }

    /// No config yet, as after installing the packages.
    fn empty() -> Env {
        let e = env();
        fs::remove_file(&e.config).unwrap();
        e
    }

    #[track_caller]
    fn linked_to_nothing(e: &Env) {
        assert_eq!(fs::read_link(&e.config).unwrap(), Path::new(TARGET));
        let managed = (e.ids.service, e.ids.group, 0o2750);
        assert_eq!(stat(&e.path("managed")), managed);
        assert!(names(&e.path("managed")).is_empty());
    }

    #[test]
    fn empty_install_gets_a_link_and_no_file() {
        let e = empty();
        assert!(e.setup().unwrap().contains("heptgon-first-run.path"));
        linked_to_nothing(&e);
        let record = fs::read_to_string(e.path("heptgon.yaml.setup")).unwrap();
        assert_eq!(record, format!("{} {} 416 new\n", e.ids.root, e.ids.group));
    }

    #[test]
    fn setup_twice_on_an_empty_install_is_already_set_up() {
        let e = empty();
        e.setup().unwrap();
        assert!(e.setup().unwrap().contains("already"));
        linked_to_nothing(&e);
        // As if an undo had stopped after taking `managed/` back.
        fs::set_permissions(e.path("managed"), Permissions::from_mode(0o750)).unwrap();
        e.setup().unwrap();
        linked_to_nothing(&e);
        // The link removed by hand: made again.
        fs::remove_file(&e.config).unwrap();
        e.setup().unwrap();
        linked_to_nothing(&e);
    }

    #[test]
    fn a_link_made_again_to_a_written_file_asks_for_nothing_more() {
        let e = empty();
        e.setup().unwrap();
        fs::write(&e.file, TEXT).unwrap();
        fs::remove_file(&e.config).unwrap();
        let message = e.setup().unwrap();
        // Following the steps of an empty install would start a daemon that someone stopped.
        assert!(
            message.contains("made again") && !message.contains("systemctl"),
            "{message}"
        );
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);
    }

    #[test]
    fn undo_leaves_the_service_no_open_file() {
        let e = env();
        let original = stat(&e.config);
        e.setup().unwrap();
        // As a descriptor that heptgon-ui still holds.
        let mut held = fs::OpenOptions::new().write(true).open(&e.file).unwrap();
        e.undo().unwrap();
        held.write_all(b"later").unwrap();
        restored(&e, original);
    }

    #[test]
    fn an_undo_stopped_after_the_copy_runs_again() {
        let e = env();
        let original = stat(&e.config);
        e.setup().unwrap();
        e.undo().unwrap();
        // As if it had stopped before removing the file it copied, with the record still there.
        e.setup().unwrap();
        fs::remove_file(&e.config).unwrap();
        fs::write(&e.config, TEXT).unwrap();
        fs::rename(&e.file, e.path(".heptgon.yaml.undo")).unwrap();
        e.undo().unwrap();
        assert_eq!(fs::read(&e.config).unwrap(), TEXT);
        assert_eq!(stat(&e.config).2, original.2);
        assert_eq!(names(e.dir.path()), ["heptgon.yaml"]);

        // A copy that differs is not removed.
        let e = env();
        e.setup().unwrap();
        fs::remove_file(&e.config).unwrap();
        fs::write(&e.config, b"by hand").unwrap();
        fs::rename(&e.file, e.path(".heptgon.yaml.undo")).unwrap();
        assert!(e.undo().unwrap_err().contains("unfinished undo"));
        assert_eq!(fs::read(e.path(".heptgon.yaml.undo")).unwrap(), TEXT);
    }

    #[test]
    fn a_file_that_was_there_and_is_gone_still_says_lost() {
        let e = env();
        e.setup().unwrap();
        fs::remove_file(&e.file).unwrap();
        assert!(e.setup().unwrap_err().contains("is gone"));
        fs::remove_file(&e.config).unwrap();
        assert!(e.setup().unwrap_err().contains("does not exist"));

        // Also after an empty install that then got a file by hand.
        let e = empty();
        e.setup().unwrap();
        fs::remove_file(&e.config).unwrap();
        fs::write(&e.config, TEXT).unwrap();
        e.setup().unwrap();
        fs::remove_file(&e.file).unwrap();
        assert!(e.setup().unwrap_err().contains("is gone"));
    }

    #[test]
    fn a_file_in_managed_without_a_record_is_not_taken() {
        let e = empty();
        fs::create_dir(e.path("managed")).unwrap();
        fs::write(&e.file, TEXT).unwrap();
        assert!(e.setup().unwrap_err().contains("does not exist"));
        assert_eq!(names(e.dir.path()), ["managed"]);
    }

    #[test]
    fn undo_of_an_empty_install_leaves_nothing() {
        let e = empty();
        e.setup().unwrap();
        let message = e.undo().unwrap();
        assert!(message.contains("sudo systemctl disable --now heptgon-first-run.path"));
        assert!(names(e.dir.path()).is_empty());

        // Stopped before the link, or the link removed by hand.
        e.setup().unwrap();
        fs::remove_file(&e.config).unwrap();
        e.undo().unwrap();
        assert!(names(e.dir.path()).is_empty());
    }

    #[test]
    fn undo_after_the_first_file_restores_root_heptgon_0640() {
        let e = empty();
        e.setup().unwrap();
        // As the service writes it.
        fs::write(&e.file, TEXT).unwrap();
        fs::set_permissions(&e.file, Permissions::from_mode(0o600)).unwrap();
        chown(&e.file, Some(e.ids.service), Some(e.ids.group)).unwrap();
        assert!(e.setup().unwrap().contains("already"));
        e.undo().unwrap();
        restored(&e, (e.ids.root, e.ids.group, 0o640));
    }

    #[test]
    fn setup_on_an_empty_install_follows_no_link() {
        let e = empty();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), e.path("managed")).unwrap();
        let before = stat(elsewhere.path());
        for _ in 0..2 {
            assert!(e.setup().unwrap_err().contains("directory"));
        }
        assert!(e.undo().unwrap_err().contains("directory"));
        assert_eq!(stat(elsewhere.path()), before);
        assert!(names(elsewhere.path()).is_empty());
        assert!(!names(e.dir.path()).contains(&"heptgon.yaml".to_owned()));

        // A link at the file, planted by the service: neither followed nor removed.
        let e = empty();
        e.setup().unwrap();
        symlink(e.path("victim"), &e.file).unwrap();
        assert!(e.setup().unwrap_err().contains("regular file"));
        assert!(e.undo().unwrap_err().contains("regular file"));
        assert!(!e.path("victim").exists());
    }

    #[test]
    fn ids_come_from_the_account_files() {
        let table = "root:x:0:0::/root:/bin/sh\nheptgon-ui:x:991:990::/x:/usr/sbin/nologin\n";
        assert_eq!(id_of(table, "heptgon-ui"), Some(991));
        assert_eq!(id_of(table, "heptgon"), None);
        assert_eq!(id_of("heptgon:x:989:\n", "heptgon"), Some(989));
    }
}
