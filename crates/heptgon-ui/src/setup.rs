//! `heptgon-ui setup` and `setup --undo`: hands the daemon's config file to the web service and
//! back (FR-U05).
//!
//! This runs as root and the service can write `managed/`. So `managed/` is taken back to root
//! before anything is done in it, and no link is followed to write, `chown` or `chmod`.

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
            (Some(Ok(uid)), Some(Ok(gid)), Some(Ok(mode))) => Ok(Some(Original { uid, gid, mode })),
            _ => Err(format!("{}: not readable", self.record.display())),
        }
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
        let found = self.config()?;
        let done = |what: &str| format!("{}: {what}\n", self.config.display());
        let Some(meta) = found else {
            return Err(format!("{}: does not exist", self.config.display()));
        };
        if meta.is_symlink() {
            let held = look(&self.held)?.is_some();
            if !held && look(&self.file)?.is_none() {
                return Err(self.lost());
            }
            if !look(&self.file)?.is_some_and(|m| m.is_file()) {
                return Err(format!(
                    "{}: not a regular file; run `heptgon-ui setup --undo`",
                    self.file.display()
                ));
            }
            return Ok(done("already set up"));
        }
        if look(&self.held)?.is_some() {
            return Err(format!(
                "{}: left by an unfinished undo; compare it with {} and remove one, or run \
                 `heptgon-ui setup --undo`",
                self.held.display(),
                self.config.display()
            ));
        }
        let text = fs::read(self.config).map_err(cannot(self.config))?;
        // Only once: a later run sees what a hand edit left, not what the operator had.
        if look(&self.record)?.is_none() {
            let original = format!("{} {} {}\n", meta.uid(), meta.gid(), meta.mode() & 0o7777);
            files::replace(&self.record, original.as_bytes()).map_err(cannot(&self.record))?;
        }
        if look(&self.managed)?.is_none() {
            let mut builder = fs::DirBuilder::new();
            builder
                .mode(0o750)
                .create(&self.managed)
                .map_err(cannot(&self.managed))?;
        }
        self.reclaim()?;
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

    /// Gives a file its original owner and mode, if it is a regular file with one name.
    fn restore(path: &Path, original: Original) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(cannot(path))?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(format!(
                "{}: not a regular file with one name; left as it is",
                path.display()
            ));
        }
        let file = File::open(path).map_err(cannot(path))?;
        fchown(&file, Some(original.uid), Some(original.gid))
            .and_then(|()| file.set_permissions(Permissions::from_mode(original.mode)))
            .and_then(|()| file.sync_all())
            .map_err(cannot(path))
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
        if found.is_some_and(|m| m.is_file()) {
            // Setup or undo stopped early, or a hand edit replaced the link: this file counts.
            if held {
                return Err(format!(
                    "{}: left by an unfinished undo; compare it with {config} and remove one",
                    self.held.display()
                ));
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
                if look(&self.file)?.is_none() {
                    return Err(self.lost());
                }
                self.reclaim()?;
                fs::rename(&self.file, &self.held).map_err(cannot(&self.file))?;
            }
            if let Err(e) = Self::restore(&self.held, original) {
                fs::rename(&self.held, &self.file).map_err(cannot(&self.held))?;
                self.hand_over()?;
                return Err(e);
            }
            fs::rename(&self.held, self.config)
                .and_then(|()| files::sync_parent(self.config))
                .map_err(cannot(self.config))?;
        }
        fs::remove_file(&self.record).map_err(cannot(&self.record))?;
        // Stays if something else is in it.
        let _ = fs::remove_dir(&self.managed);
        Ok(format!("{note}{config}: restored\n"))
    }
}

/// Moves `config` into `managed/`, which the web service owns, and leaves a link. Can be run again.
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
        assert!(e.setup().unwrap_err().contains("does not exist"));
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

    #[test]
    fn ids_come_from_the_account_files() {
        let table = "root:x:0:0::/root:/bin/sh\nheptgon-ui:x:991:990::/x:/usr/sbin/nologin\n";
        assert_eq!(id_of(table, "heptgon-ui"), Some(991));
        assert_eq!(id_of(table, "heptgon"), None);
        assert_eq!(id_of("heptgon:x:989:\n", "heptgon"), Some(989));
    }
}
