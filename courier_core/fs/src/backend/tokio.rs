//! Tokio-backed implementations of filesystem operations.

use std::{
  ffi::OsString,
  fs::{FileType, Metadata, Permissions},
  io,
  path::{Path, PathBuf},
};

/// An asynchronous iterator over the entries in a directory.
///
/// Instances are created by [`read_dir`].
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let mut entries = fs::read_dir(".").await?;
///
/// while let Some(entry) = entries.next_entry().await? {
///   println!("{}", entry.file_name().to_string_lossy());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ReadDir(tokio::fs::ReadDir);

impl ReadDir {
  /// Returns the next directory entry.
  ///
  /// Returns `Ok(None)` once the directory has been fully read.
  ///
  /// # Errors
  ///
  /// Returns an error if the next entry cannot be read.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() -> std::io::Result<()> {
  /// let mut entries = fs::read_dir(".").await?;
  ///
  /// if let Some(entry) = entries.next_entry().await? {
  ///   println!("{}", entry.file_name().to_string_lossy());
  /// }
  /// # Ok(())
  /// # }
  /// ```
  pub async fn next_entry(&mut self) -> io::Result<Option<DirEntry>> {
    Ok(self.0.next_entry().await?.map(DirEntry))
  }
}

/// A single entry inside a directory.
///
/// Instances are returned by [`ReadDir::next_entry`].
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let mut entries = fs::read_dir(".").await?;
///
/// if let Some(entry) = entries.next_entry().await? {
///   println!("{}", entry.path().display());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct DirEntry(tokio::fs::DirEntry);

impl DirEntry {
  /// Returns the full path to the entry.
  ///
  /// The path is formed by joining the path passed to [`read_dir`] with the
  /// file name of the entry.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() -> std::io::Result<()> {
  /// let mut entries = fs::read_dir(".").await?;
  ///
  /// if let Some(entry) = entries.next_entry().await? {
  ///   println!("{}", entry.path().display());
  /// }
  /// # Ok(())
  /// # }
  /// ```
  pub fn path(&self) -> PathBuf {
    self.0.path()
  }

  /// Returns the file name of the entry.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() -> std::io::Result<()> {
  /// let mut entries = fs::read_dir(".").await?;
  ///
  /// if let Some(entry) = entries.next_entry().await? {
  ///   println!("{}", entry.file_name().to_string_lossy());
  /// }
  /// # Ok(())
  /// # }
  /// ```
  pub fn file_name(&self) -> OsString {
    self.0.file_name()
  }

  /// Returns the file type of the entry.
  ///
  /// # Errors
  ///
  /// Returns an error if the file type cannot be determined.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() -> std::io::Result<()> {
  /// let mut entries = fs::read_dir(".").await?;
  ///
  /// while let Some(entry) = entries.next_entry().await? {
  ///   if entry.file_type().await?.is_file() {
  ///     println!("{}", entry.path().display());
  ///   }
  /// }
  /// # Ok(())
  /// # }
  /// ```
  pub async fn file_type(&self) -> io::Result<FileType> {
    self.0.file_type().await
  }

  /// Returns the metadata of the entry.
  ///
  /// **Note**: This does not traverse symbolic links; use [`metadata`] when
  /// the metadata of the link target is wanted instead.
  ///
  /// # Errors
  ///
  /// Returns an error if the metadata cannot be read.
  ///
  /// # Examples
  ///
  /// ```no_run
  /// # #[tokio::main(flavor = "current_thread")]
  /// # async fn main() -> std::io::Result<()> {
  /// let mut entries = fs::read_dir(".").await?;
  ///
  /// while let Some(entry) = entries.next_entry().await? {
  ///   let metadata = entry.metadata().await?;
  ///   println!("{} bytes", metadata.len());
  /// }
  /// # Ok(())
  /// # }
  /// ```
  pub async fn metadata(&self) -> io::Result<Metadata> {
    self.0.metadata().await
  }
}

/// Runs a blocking filesystem closure on the runtime's blocking pool.
///
/// This is useful for composing several blocking filesystem calls without
/// paying a thread-pool round trip for each one.
///
/// # Errors
///
/// Returns an error if the blocking task cannot be completed, for example
/// because the runtime is shutting down or the closure panicked.
///
/// # Examples
///
/// ```rust
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let value = fs::run_blocking(|| 42).await?;
/// assert_eq!(value, 42);
/// # Ok(())
/// # }
/// ```
pub async fn run_blocking<T, F>(f: F) -> io::Result<T>
where
  T: Send + 'static,
  F: FnOnce() -> T + Send + 'static,
{
  tokio::task::spawn_blocking(f).await.map_err(io::Error::other)
}

/// Opens a file for reading and returns the standard library handle.
///
/// The blocking open runs on the selected runtime's blocking pool. The
/// returned [`std::fs::File`] can be sent to a driver for zero-copy sending
/// or positional reads.
///
/// # Errors
///
/// Returns an error if the file does not exist or cannot be opened.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let file = fs::open("logo.svg").await?;
/// println!("{} bytes", file.metadata()?.len());
/// # Ok(())
/// # }
/// ```
pub async fn open(path: impl AsRef<Path>) -> io::Result<std::fs::File> {
  let path = path.as_ref().to_path_buf();
  tokio::task::spawn_blocking(move || std::fs::File::open(path))
    .await
    .map_err(io::Error::other)?
}

/// Reads the entire contents of a file as bytes.
///
/// # Errors
///
/// Returns an error if the file does not exist, cannot be opened, or cannot
/// be read.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let bytes = fs::read("logo.svg").await?;
/// println!("{} bytes", bytes.len());
/// # Ok(())
/// # }
/// ```
pub async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
  tokio::fs::read(path).await
}

/// Reads the entire contents of a file as a UTF-8 string.
///
/// # Errors
///
/// Returns an error if the file does not exist, cannot be opened, cannot be
/// read, or does not contain valid UTF-8.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let text = fs::read_to_string("config.toml").await?;
/// println!("{} lines", text.lines().count());
/// # Ok(())
/// # }
/// ```
pub async fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
  tokio::fs::read_to_string(path).await
}

/// Writes the entire contents of a byte slice to a file.
///
/// This creates the file if it does not exist and replaces its contents if
/// it does.
///
/// # Errors
///
/// Returns an error if the file cannot be created or written.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::write("hello.txt", b"hello").await?;
/// # Ok(())
/// # }
/// ```
pub async fn write<C: AsRef<[u8]>>(
  path: impl AsRef<Path>, contents: C,
) -> io::Result<()> {
  tokio::fs::write(path, contents).await
}

/// Returns the metadata of the target a path refers to.
///
/// Symbolic links are traversed, so the metadata of the link target is
/// returned.
///
/// # Errors
///
/// Returns an error if the path does not exist or its metadata cannot be
/// read.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let metadata = fs::metadata("Cargo.toml").await?;
/// println!("{} bytes", metadata.len());
/// # Ok(())
/// # }
/// ```
pub async fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
  tokio::fs::metadata(path).await
}

/// Returns the metadata of a path without following symbolic links.
///
/// # Errors
///
/// Returns an error if the path does not exist or its metadata cannot be
/// read.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let metadata = fs::symlink_metadata("link.txt").await?;
/// println!("is symlink: {}", metadata.file_type().is_symlink());
/// # Ok(())
/// # }
/// ```
pub async fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
  tokio::fs::symlink_metadata(path).await
}

/// Returns whether a path exists on the filesystem.
///
/// # Errors
///
/// Returns an error if the existence of the path cannot be checked, for
/// example because a parent directory cannot be accessed. A missing path is
/// reported as `Ok(false)`.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// if fs::try_exists("config.toml").await? {
///   println!("config found");
/// }
/// # Ok(())
/// # }
/// ```
pub async fn try_exists(path: impl AsRef<Path>) -> io::Result<bool> {
  tokio::fs::try_exists(path).await
}

/// Returns the canonical, absolute form of a path.
///
/// This resolves symbolic links and normalizes `.` and `..` components.
///
/// # Errors
///
/// Returns an error if the path does not exist or cannot be resolved.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let absolute = fs::canonicalize("./Cargo.toml").await?;
/// println!("{}", absolute.display());
/// # Ok(())
/// # }
/// ```
pub async fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
  tokio::fs::canonicalize(path).await
}

/// Creates a single directory.
///
/// # Errors
///
/// Returns an error if the directory cannot be created, including when its
/// parent does not exist or the path already exists.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::create_dir("logs").await?;
/// # Ok(())
/// # }
/// ```
pub async fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
  tokio::fs::create_dir(path).await
}

/// Creates a directory and all of its missing parent directories.
///
/// # Errors
///
/// Returns an error if any directory in the path cannot be created.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::create_dir_all("data/cache/files").await?;
/// # Ok(())
/// # }
/// ```
pub async fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
  tokio::fs::create_dir_all(path).await
}

/// Removes an empty directory.
///
/// # Errors
///
/// Returns an error if the directory does not exist or is not empty.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::remove_dir("empty").await?;
/// # Ok(())
/// # }
/// ```
pub async fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
  tokio::fs::remove_dir(path).await
}

/// Removes a directory and all of its contents.
///
/// # Errors
///
/// Returns an error if the directory does not exist or its contents cannot be
/// removed.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::remove_dir_all("data/cache").await?;
/// # Ok(())
/// # }
/// ```
pub async fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
  tokio::fs::remove_dir_all(path).await
}

/// Removes a file from the filesystem.
///
/// # Errors
///
/// Returns an error if the file does not exist or cannot be removed.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::remove_file("old.log").await?;
/// # Ok(())
/// # }
/// ```
pub async fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
  tokio::fs::remove_file(path).await
}

/// Renames a file or directory.
///
/// # Errors
///
/// Returns an error if the source does not exist or the rename fails.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::rename("old.txt", "new.txt").await?;
/// # Ok(())
/// # }
/// ```
pub async fn rename(
  from: impl AsRef<Path>, to: impl AsRef<Path>,
) -> io::Result<()> {
  tokio::fs::rename(from, to).await
}

/// Copies the contents of one file to another, returning the number of bytes
/// copied.
///
/// # Errors
///
/// Returns an error if either file cannot be opened or the copy fails.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let copied = fs::copy("source.txt", "backup.txt").await?;
/// println!("copied {copied} bytes");
/// # Ok(())
/// # }
/// ```
pub async fn copy(
  from: impl AsRef<Path>, to: impl AsRef<Path>,
) -> io::Result<u64> {
  tokio::fs::copy(from, to).await
}

/// Creates a hard link to an existing file.
///
/// # Errors
///
/// Returns an error if the original file does not exist or the link cannot be
/// created.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// fs::hard_link("original.txt", "link.txt").await?;
/// # Ok(())
/// # }
/// ```
pub async fn hard_link(
  original: impl AsRef<Path>, link: impl AsRef<Path>,
) -> io::Result<()> {
  tokio::fs::hard_link(original, link).await
}

/// Reads the target of a symbolic link.
///
/// # Errors
///
/// Returns an error if the path does not exist or is not a symbolic link.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let target = fs::read_link("current").await?;
/// println!("{}", target.display());
/// # Ok(())
/// # }
/// ```
pub async fn read_link(path: impl AsRef<Path>) -> io::Result<PathBuf> {
  tokio::fs::read_link(path).await
}

/// Sets the permissions of the file or directory at a path.
///
/// # Errors
///
/// Returns an error if the path does not exist or its permissions cannot be
/// changed.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let mut permissions = fs::metadata("secret.key").await?.permissions();
/// permissions.set_readonly(true);
/// fs::set_permissions("secret.key", permissions).await?;
/// # Ok(())
/// # }
/// ```
pub async fn set_permissions(
  path: impl AsRef<Path>, perm: Permissions,
) -> io::Result<()> {
  tokio::fs::set_permissions(path, perm).await
}

/// Returns an asynchronous handle for reading the entries in a directory.
///
/// The order in which entries are returned is not specified.
///
/// # Errors
///
/// Returns an error if the directory does not exist or cannot be read.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let mut entries = fs::read_dir(".").await?;
///
/// while let Some(entry) = entries.next_entry().await? {
///   println!("{}", entry.file_name().to_string_lossy());
/// }
/// # Ok(())
/// # }
/// ```
pub async fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
  Ok(ReadDir(tokio::fs::read_dir(path).await?))
}

#[cfg(test)]
mod tests {
  use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
  };

  use super::*;

  static NEXT_ID: AtomicU64 = AtomicU64::new(0);

  struct TempDir(PathBuf);

  impl TempDir {
    fn new() -> Self {
      let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
      let path = std::env::temp_dir()
        .join(format!("fs-tokio-test-{}-{id}", std::process::id()));
      std::fs::create_dir_all(&path).expect("create temporary directory");
      Self(path)
    }

    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  #[tokio::test]
  async fn runs_blocking_closures() {
    assert_eq!(run_blocking(|| 42).await.unwrap(), 42);
  }

  #[tokio::test]
  async fn reads_and_writes_files() {
    let dir = TempDir::new();
    let path = dir.path().join("hello.txt");

    assert!(!try_exists(&path).await.unwrap());
    write(&path, b"hello").await.unwrap();
    assert!(try_exists(&path).await.unwrap());
    assert_eq!(read(&path).await.unwrap(), b"hello");
    assert_eq!(read_to_string(&path).await.unwrap(), "hello");

    let file = open(&path).await.unwrap();
    assert_eq!(file.metadata().unwrap().len(), 5);

    write(&path, "world").await.unwrap();
    assert_eq!(read(&path).await.unwrap(), b"world");

    let missing = dir.path().join("missing.txt");
    assert!(read(&missing).await.is_err());
  }

  #[tokio::test]
  async fn reports_metadata_and_canonical_paths() {
    let dir = TempDir::new();
    let path = dir.path().join("data.bin");
    write(&path, [1, 2, 3]).await.unwrap();

    let metadata = metadata(&path).await.unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.len(), 3);

    let canonical = canonicalize(&path).await.unwrap();
    assert!(canonical.is_absolute());
    assert_eq!(canonical.file_name(), path.file_name());

    let link_metadata = symlink_metadata(&path).await.unwrap();
    assert!(!link_metadata.file_type().is_symlink());
  }

  #[tokio::test]
  async fn creates_and_removes_directories() {
    let dir = TempDir::new();
    let nested = dir.path().join("a").join("b");
    create_dir_all(&nested).await.unwrap();
    assert!(metadata(&nested).await.unwrap().is_dir());

    let single = dir.path().join("single");
    create_dir(&single).await.unwrap();
    assert!(metadata(&single).await.unwrap().is_dir());
    remove_dir(&single).await.unwrap();
    assert!(!try_exists(&single).await.unwrap());

    remove_dir_all(dir.path().join("a")).await.unwrap();
    assert!(!try_exists(dir.path().join("a")).await.unwrap());
  }

  #[tokio::test]
  async fn reads_directory_entries() {
    let dir = TempDir::new();
    write(dir.path().join("a.txt"), b"a").await.unwrap();
    write(dir.path().join("b.txt"), b"bb").await.unwrap();

    let mut entries = read_dir(dir.path()).await.unwrap();
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await.unwrap() {
      assert!(entry.path().starts_with(dir.path()));
      if entry.file_type().await.unwrap().is_file() {
        let len = entry.metadata().await.unwrap().len();
        names.push((entry.file_name(), len));
      }
    }
    names.sort();

    let expected: Vec<(OsString, u64)> =
      vec![(OsString::from("a.txt"), 1), (OsString::from("b.txt"), 2)];
    assert_eq!(names, expected);
    assert!(entries.next_entry().await.unwrap().is_none());
  }

  #[tokio::test]
  async fn copies_renames_and_removes_files() {
    let dir = TempDir::new();
    let source = dir.path().join("source.txt");
    let target = dir.path().join("target.txt");
    write(&source, b"copy me").await.unwrap();

    assert_eq!(copy(&source, &target).await.unwrap(), 7);
    assert_eq!(read(&target).await.unwrap(), b"copy me");

    let renamed = dir.path().join("renamed.txt");
    rename(&target, &renamed).await.unwrap();
    assert!(!try_exists(&target).await.unwrap());
    assert!(try_exists(&renamed).await.unwrap());

    remove_file(&renamed).await.unwrap();
    assert!(!try_exists(&renamed).await.unwrap());
  }

  #[tokio::test]
  async fn creates_hard_links() {
    let dir = TempDir::new();
    let original = dir.path().join("original.txt");
    let link = dir.path().join("link.txt");
    write(&original, b"linked").await.unwrap();

    hard_link(&original, &link).await.unwrap();
    assert_eq!(read(&link).await.unwrap(), b"linked");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn reads_symbolic_links() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new();
    let target = dir.path().join("target.txt");
    let link = dir.path().join("link.txt");
    write(&target, b"target").await.unwrap();
    symlink(&target, &link).unwrap();

    assert_eq!(read_link(&link).await.unwrap(), target);
    assert_eq!(read(&link).await.unwrap(), b"target");
    assert!(symlink_metadata(&link).await.unwrap().file_type().is_symlink());
    assert!(metadata(&link).await.unwrap().is_file());
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn sets_file_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let path = dir.path().join("secret.txt");
    write(&path, b"secret").await.unwrap();

    let mut permissions = metadata(&path).await.unwrap().permissions();
    permissions.set_mode(0o600);
    set_permissions(&path, permissions).await.unwrap();

    let mode = metadata(&path).await.unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
  }
}
