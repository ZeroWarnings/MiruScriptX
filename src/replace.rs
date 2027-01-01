//! Rewriting a source file, for `fmt -w` and `migrate -w`.

/// Put `contents` in place of a source file, all of it or none of it.
///
/// `std::fs::write` empties the file before it writes, so a full disk leaves
/// nothing of a program that existed nowhere else. This writes a second file
/// beside the first and renames it over the original once it is complete.
///
/// The path is resolved first, so a symbolic link stays a link and the file it
/// names is the one that changes. The original is opened for writing and then
/// left alone, because a rename never asks whether the file it replaces may be
/// written, and `-w` on a read-only file has to stay an error.
pub fn replace_file(path: &str, contents: &str) -> std::io::Result<()> {
    let target = std::fs::canonicalize(path)?;
    let original = std::fs::OpenOptions::new().write(true).open(&target)?;
    let metadata = original.metadata()?;
    drop(original);
    // A device or a pipe has no contents to lose, and a rename would put a
    // plain file where it was.
    if !metadata.is_file() {
        return std::fs::write(&target, contents);
    }

    let directory = target.parent().unwrap_or(std::path::Path::new("."));
    let result = create_beside(directory).and_then(|(temporary, file)| {
        let replaced =
            fill(file, contents, &metadata).and_then(|()| std::fs::rename(&temporary, &target));
        if replaced.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        replaced
    });
    match result {
        // A file can be writable where no other file can take its place: the
        // directory is not writable, the file belongs to somebody else, or it
        // is mounted by itself, as in a container. Writing in place is then the
        // only way there is, and refusing would stop a command that works. A
        // full disk is neither of these errors.
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy
            ) =>
        {
            std::fs::write(&target, contents)
        }
        other => other,
    }
}

/// Create a new, empty file in `directory` under a name nothing has.
fn create_beside(
    directory: &std::path::Path,
) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // Closed to everybody else until the permissions of the original are on it,
    // so a private program is never readable on the way.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let mut attempt = 0;
    loop {
        let name = format!(".miru-{}-{attempt}.tmp", std::process::id());
        let path = directory.join(name);
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            // Left behind by a run that was killed. Never reuse it: the next
            // number is free or the one after that is.
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Write `contents` to the disk, and give the file what the original had.
fn fill(
    mut file: std::fs::File,
    contents: &str,
    original: &std::fs::Metadata,
) -> std::io::Result<()> {
    use std::io::Write;
    file.write_all(contents.as_bytes())?;
    // The owner first, because changing it can clear permission bits. Only
    // root can give a file away, and a person can give it only to a group they
    // are in. A refusal stops this: in a directory that people share, the new
    // file would belong to the wrong person, and the right one could lose it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let made = file.metadata()?;
        if (made.uid(), made.gid()) != (original.uid(), original.gid()) {
            std::os::unix::fs::fchown(&file, Some(original.uid()), Some(original.gid()))?;
        }
    }
    file.set_permissions(original.permissions())?;
    // Before the rename, so a loss of power cannot leave the new name on a file
    // whose contents never arrived.
    file.sync_all()
}
