//! Writing executables in a process that also spawns children.
#![cfg(unix)]

use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::{TempDir, TempPath};

/// A closed executable on the destination filesystem. Dropping it discards the staging directory.
#[derive(Debug)]
pub struct Staged {
    path: TempPath,
    _dir: TempDir,
}

impl Staged {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn persist_noclobber(self, dest: &Path) -> io::Result<()> {
        self.path.persist_noclobber(dest).map_err(Into::into)
    }

    pub fn replace(self, dest: &Path) -> io::Result<()> {
        self.path.persist(dest).map_err(Into::into)
    }
}

/// A fork in another thread can inherit a write descriptor until exec, even with CLOEXEC.
/// Linux then refuses to execute the file (ETXTBSY), even after we close and rename it.
/// Only the writer child ever opens this inode for writing. Wait for it before publication.
pub fn stage(dir: &Path, mut source: impl Read, mode: u32) -> io::Result<Staged> {
    stage_with(dir, mode, |out| io::copy(&mut source, out).map(|_| ()))
}

/// Stream into a private file. Publish nothing if the producer or the child fails.
pub fn stage_with(
    dir: &Path,
    mode: u32,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<Staged> {
    let dir = tempfile::tempdir_in(dir)?;
    let path = TempPath::try_from_path(dir.path().join("hird"))?;
    let mut writer = Command::new("/usr/bin/tee")
        .current_dir(dir.path())
        .arg("hird")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let copied = write(&mut writer.stdin.take().unwrap());
    let status = writer.wait()?;
    copied?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "writing executable failed ({status})"
        )));
    }
    let file = File::open(&path)?;
    file.set_permissions(Permissions::from_mode(mode))?;
    file.sync_all()?;
    Ok(Staged { path, _dir: dir })
}

/// Replace a script in a test fixture.
pub fn write_script(path: &Path, script: impl AsRef<[u8]>, mode: u32) -> io::Result<()> {
    stage(
        path.parent().unwrap_or(Path::new(".")),
        script.as_ref(),
        mode,
    )?
    .replace(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writer_on_the_old_file_cannot_keep_the_replacement_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a file with spaces");
        let _writer = File::create(&path).unwrap();
        write_script(&path, "#!/bin/sh\nexit 17\n", 0o700).unwrap();
        assert_eq!(Command::new(path).status().unwrap().code(), Some(17));
    }

    #[test]
    fn a_failed_producer_leaves_no_partial_executable() {
        let dir = tempfile::tempdir().unwrap();
        let err = stage_with(dir.path(), 0o755, |out| {
            out.write_all(b"truncated")?;
            Err(io::Error::other("incomplete download"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "incomplete download");
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn no_clobber_keeps_an_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hird");
        std::fs::write(&path, b"old").unwrap();
        let new = stage(dir.path(), &b"new"[..], 0o755).unwrap();
        assert_eq!(
            new.persist_noclobber(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(path).unwrap(), b"old");
    }
}
