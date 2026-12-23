// SPDX-License-Identifier: Apache-2.0

use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
};

/// Provisions the signed public realm's private storage before any store starts.
/// Older builds can have created this directory with the default process mode.
pub(super) fn prepare(state_root: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(state_root)?;
    let root = fs::symlink_metadata(state_root)?;
    if !root.is_dir() {
        return Err(ErrorKind::InvalidData.into());
    }

    let path = state_root.join("private");
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }

    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_dir() || metadata.uid() != root.uid() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut permissions = metadata.permissions();
    if permissions.mode() & 0o077 != 0 {
        // Update the existing directory itself. Never change the permissions
        // of a different directory if the path has been replaced.
        let directory = fs::File::open(&path)?;
        let opened = directory.metadata()?;
        if (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino()) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        permissions.set_mode(permissions.mode() & !0o077);
        directory.set_permissions(permissions)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::fs::symlink,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "oxid-public-private-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).expect("create isolated test root");
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).expect("test directory").mode() & 0o777
    }

    #[test]
    fn creates_owner_only_storage_for_a_fresh_realm() {
        let scratch = Scratch::new();
        let realm = scratch.0.join("preprod");
        let private = prepare(&realm).expect("initialize fresh realm");
        assert_eq!(private, realm.join("private"));
        assert_eq!(mode(&private), 0o700);
    }

    #[test]
    fn tightens_existing_realm_storage_without_rewriting_checkpoints() {
        let scratch = Scratch::new();
        let private = scratch.0.join("private");
        fs::create_dir(&private).expect("legacy directory");
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755))
            .expect("legacy permissions");
        let checkpoint = private.join("midnight-account-checkpoints.json");
        fs::write(&checkpoint, b"retained fixture checkpoint").expect("legacy checkpoint");
        for _ in 0..2 {
            assert_eq!(
                prepare(&scratch.0).expect("prepare existing realm"),
                private
            );
            assert_eq!(mode(&private), 0o700);
            assert_eq!(
                fs::read(&checkpoint).expect("checkpoint retained"),
                b"retained fixture checkpoint",
            );
        }
    }

    #[test]
    fn rejects_a_symlink_or_file_instead_of_private_storage() {
        let scratch = Scratch::new();
        let private = scratch.0.join("private");
        let unrelated = scratch.0.join("unrelated");
        fs::create_dir(&unrelated).expect("symlink target");
        fs::set_permissions(&unrelated, fs::Permissions::from_mode(0o755))
            .expect("test target permissions");
        symlink(&unrelated, &private).expect("test symlink");
        assert!(prepare(&scratch.0).is_err());
        assert_eq!(mode(&unrelated), 0o755);
        fs::remove_file(&private).expect("remove test symlink");
        fs::write(&private, b"test file").expect("invalid path");
        assert!(prepare(&scratch.0).is_err());
        assert_eq!(fs::read(&private).expect("file retained"), b"test file");
    }
}
