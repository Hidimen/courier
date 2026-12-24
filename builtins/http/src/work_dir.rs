use std::{
  io,
  path::{Component, Path, PathBuf},
};

/// Errors produced while resolving a request path inside the work directory.
#[derive(Debug)]
pub(crate) enum ResolveError {
  /// The path attempted to escape the work directory or used an absolute path.
  Forbidden,
  /// The target file does not exist or is not a regular file.
  NotFound,
  /// An unexpected filesystem error occurred.
  Io(io::Error),
}

/// A directory that safely maps request paths to files inside its root.
#[derive(Debug, Clone)]
pub(crate) struct WorkDir {
  root: PathBuf,
}

impl WorkDir {
  /// Creates a work directory rooted at `root`.
  pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
    Self { root: root.into() }
  }

  /// Resolves a decoded relative request path to a canonical file path.
  ///
  /// Parent and root components are rejected, directories fall back to
  /// `index.html`, and the canonical target must stay inside the canonical
  /// work directory.
  pub(crate) fn resolve(
    &self, relative: &str,
  ) -> Result<PathBuf, ResolveError> {
    let mut rel = PathBuf::new();
    for component in Path::new(relative).components() {
      match component {
        Component::Normal(part) => rel.push(part),
        Component::CurDir => {},
        Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
          return Err(ResolveError::Forbidden);
        },
      }
    }

    if rel.as_os_str().is_empty() {
      rel.push("index.html");
    }

    let root = self.root.canonicalize().map_err(map_io)?;
    let candidate = root.join(rel);
    let metadata = std::fs::metadata(&candidate).map_err(map_io)?;

    let candidate =
      if metadata.is_dir() { candidate.join("index.html") } else { candidate };
    let canonical = candidate.canonicalize().map_err(map_io)?;

    if !canonical.starts_with(&root) {
      return Err(ResolveError::Forbidden);
    }

    let metadata = std::fs::metadata(&canonical).map_err(map_io)?;
    if !metadata.is_file() {
      return Err(ResolveError::NotFound);
    }

    Ok(canonical)
  }

  /// Returns the configured root path.
  #[cfg(test)]
  pub(crate) fn root(&self) -> &Path {
    &self.root
  }
}

fn map_io(error: io::Error) -> ResolveError {
  match error.kind() {
    io::ErrorKind::NotFound => ResolveError::NotFound,
    io::ErrorKind::PermissionDenied => ResolveError::Forbidden,
    _ => ResolveError::Io(error),
  }
}

#[cfg(test)]
mod tests {
  use std::{fs, path::Path};

  use super::*;

  fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
      .join(format!("courier-http-workdir-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
  }

  #[test]
  fn resolves_files_inside_the_root() {
    let root = temp_dir("resolve");
    fs::write(root.join("hello.txt"), b"hello").unwrap();
    let work_dir = WorkDir::new(&root);

    let resolved = work_dir.resolve("hello.txt").unwrap();
    assert_eq!(resolved, root.canonicalize().unwrap().join("hello.txt"));
    assert_eq!(work_dir.root(), root.as_path());

    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn resolves_directories_to_index_html() {
    let root = temp_dir("index");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs").join("index.html"), b"<h1>ok</h1>").unwrap();
    let work_dir = WorkDir::new(&root);

    let resolved = work_dir.resolve("docs").unwrap();
    assert!(resolved.ends_with(Path::new("docs").join("index.html")));

    fs::remove_dir_all(root).unwrap();
  }

  #[test]
  fn rejects_parent_traversal_and_missing_files() {
    let root = temp_dir("reject");
    let work_dir = WorkDir::new(&root);

    assert!(matches!(
      work_dir.resolve("../escape"),
      Err(ResolveError::Forbidden)
    ));
    assert!(matches!(
      work_dir.resolve("missing.txt"),
      Err(ResolveError::NotFound)
    ));

    fs::remove_dir_all(root).unwrap();
  }

  #[cfg(unix)]
  #[test]
  fn rejects_symlinks_that_escape_the_root() {
    use std::os::unix::fs::symlink;

    let root = temp_dir("symlink-root");
    let outside = temp_dir("symlink-outside");
    fs::write(outside.join("secret.txt"), b"secret").unwrap();
    symlink(outside.join("secret.txt"), root.join("link.txt")).unwrap();
    let work_dir = WorkDir::new(&root);

    assert!(matches!(
      work_dir.resolve("link.txt"),
      Err(ResolveError::Forbidden)
    ));

    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(outside).unwrap();
  }
}
