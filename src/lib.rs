#[cfg(feature = "generate")]
pub mod generate;

#[cfg(feature = "patch")]
pub mod patch;

#[cfg(feature = "patch")]
mod gui;

#[cfg(feature = "patch")]
mod vdf;

const ABOUT: &str = r#"   ________  ___          ______        __       __  ______            __
  / ____/  |/  /___  ____/ / __ \____ _/ /______/ /_/_  __/___  ____  / /
 / / __/ /|_/ / __ \/ __  / /_/ / __ `/ __/ ___/ __ \/ / / __ \/ __ \/ /
/ /_/ / /  / / /_/ / /_/ / ____/ /_/ / /_/ /__/ / / / / / /_/ / /_/ / /
\____/_/  /_/\____/\__,_/_/    \__,_/\__/\___/_/ /_/_/  \____/\____/_/
GModPatchTool (formerly GModCEFCodecFix)

Copyright 2020-2026, Solstice Game Studios (solsticegamestudios.com)
LICENSE: GNU General Public License v3.0

Purpose: Patches Garry's Mod to Update/Improve Chromium Embedded Framework (CEF) and Fix common launch/performance issues (esp. on Linux/Proton/macOS).

Guide: https://solsticegamestudios.com/fixmedia/
FAQ/Common Issues: https://solsticegamestudios.com/fixmedia/faq/
Discord: https://solsticegamestudios.com/discord/
Email: contact@solsticegamestudios.com
"#;

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use indexmap::IndexMap;
use rayon::prelude::*;

type Manifest = IndexMap<String, IndexMap<String, IndexMap<String, IndexMap<String, String>>>>;

const HASH_BUF_SIZE: usize = 256 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn pathbuf_dir_not_empty(pathbuf: &Path) -> bool {
	if pathbuf.is_file() {
		return true;
	}

	pathbuf.read_dir().is_ok_and(|mut dir| dir.next().is_some())
}

fn path_to_canonical_pathbuf(path: impl AsRef<Path>, checkdirempty: bool) -> io::Result<PathBuf> {
	#[cfg(windows)]
	use dunce::canonicalize;
	#[cfg(not(windows))]
	let canonicalize = Path::canonicalize;

	let pathbuf = canonicalize(path.as_ref())?;

	if checkdirempty && !pathbuf_dir_not_empty(&pathbuf) {
		return Err(io::Error::other("Directory is empty"));
	}

	Ok(pathbuf)
}

fn extend_pathbuf_and_return(mut pathbuf: PathBuf, segments: &[&str]) -> PathBuf {
	pathbuf.extend(segments);

	pathbuf
}

/// Validates a relative slash-separated manifest path (non-empty, normal segments only, no backslashes or control chars).
pub(crate) fn is_safe_relative_path(path: &str) -> bool {
	if path.is_empty() || path.contains('\\') || path.chars().any(char::is_control) {
		return false;
	}

	let mut saw_component = false;
	for component in Path::new(path).components() {
		if !matches!(component, Component::Normal(_)) {
			return false;
		}
		saw_component = true;
	}

	saw_component
}

/// Validates a single path segment (e.g. platform or beta branch name).
#[cfg(feature = "patch")]
pub(crate) fn is_safe_segment(segment: &str) -> bool {
	!segment.is_empty()
		&& !segment.contains('/')
		&& !segment.contains('\\')
		&& is_safe_relative_path(segment)
}

/// Canonicalizes `candidate` and verifies the resolved path (after following symlinks) stays inside `root`.
#[cfg(feature = "patch")]
pub(crate) fn resolved_within_root(root: &Path, candidate: &Path) -> io::Result<PathBuf> {
	let canonical_root = path_to_canonical_pathbuf(root, false)?;
	let canonical = path_to_canonical_pathbuf(candidate, false)?;

	if !canonical.starts_with(&canonical_root) {
		return Err(io::Error::new(
			io::ErrorKind::PermissionDenied,
			format!("Resolved path escapes root directory: {}", canonical.display()),
		));
	}

	Ok(canonical)
}

/// Verifies the parent directory of `candidate` (even if `candidate` doesn't exist yet) stays inside `root`,
/// and checks that `candidate` itself is not a symlink escaping `root`.
#[cfg(feature = "patch")]
pub(crate) fn target_within_root(root: &Path, candidate: &Path) -> io::Result<PathBuf> {
	let canonical_root = path_to_canonical_pathbuf(root, false)?;
	if candidate.exists() || fs::symlink_metadata(candidate).is_ok() {
		let meta = fs::symlink_metadata(candidate)?;
		if meta.file_type().is_symlink() {
			match path_to_canonical_pathbuf(candidate, false) {
				Ok(resolved) => {
					if !resolved.starts_with(&canonical_root) {
						return Err(io::Error::new(
							io::ErrorKind::PermissionDenied,
							format!("Symlink target escapes root directory: {}", resolved.display()),
						));
					}
					return Ok(resolved);
				},
				// Dangling symlink: ensure the link's own parent stays inside root so atomic rename can replace the link itself
				Err(err) if err.kind() == io::ErrorKind::NotFound => {
					let link_target = fs::read_link(candidate)?;
					if link_target.is_absolute() && !link_target.starts_with(&canonical_root) {
						return Err(io::Error::new(
							io::ErrorKind::PermissionDenied,
							format!("Dangling symlink points outside root directory: {}", link_target.display()),
						));
					}
				},
				Err(err) => return Err(err),
			}
		}
	}

	let parent = candidate.parent().ok_or_else(|| {
		io::Error::new(io::ErrorKind::InvalidInput, "Target path has no parent directory")
	})?;
	let name = candidate.file_name().ok_or_else(|| {
		io::Error::new(io::ErrorKind::InvalidInput, "Target path has no file name")
	})?;

	// Walk up to the nearest existing ancestor so we can canonicalize before create_dir_all
	let mut existing = parent;
	let mut suffix = Vec::new();
	while !existing.exists() {
		let Some(part) = existing.file_name() else {
			return Err(io::Error::new(
				io::ErrorKind::NotFound,
				format!("No existing ancestor for {}", candidate.display()),
			));
		};
		suffix.push(part);
		existing = existing.parent().ok_or_else(|| {
			io::Error::new(io::ErrorKind::NotFound, "Reached filesystem root")
		})?;
	}

	let mut canonical = path_to_canonical_pathbuf(existing, false)?;
	for part in suffix.into_iter().rev() {
		if !is_safe_segment(&part.to_string_lossy()) {
			return Err(io::Error::new(io::ErrorKind::InvalidInput, "Unsafe directory component"));
		}
		canonical.push(part);
	}
	if !canonical.starts_with(&canonical_root) {
		return Err(io::Error::new(
			io::ErrorKind::PermissionDenied,
			format!("Target directory escapes root directory: {}", canonical.display()),
		));
	}

	canonical.push(name);
	Ok(canonical)
}

/// Computes the BLAKE3 hash via streaming reads (avoids mmap SIGBUS UB on externally mutable files
/// and avoids nested Rayon contention when called from async/parallel contexts).
fn get_file_hash(file_path: &Path) -> Result<String, String> {
	let file = File::open(file_path).map_err(|error| error.to_string())?;
	let mut reader = BufReader::with_capacity(HASH_BUF_SIZE, file);
	let mut hasher = blake3::Hasher::new();
	hasher.update_reader(&mut reader).map_err(|error| error.to_string())?;
	Ok(hasher.finalize().to_hex().to_string())
}

/// Adds execute bits corresponding to existing read bits (e.g. `0o644` -> `0o755`, `0o600` -> `0o700`).
#[cfg(all(unix, feature = "patch"))]
pub(crate) fn with_executable_bits(mode: u32) -> u32 {
	mode | ((mode & 0o444) >> 2)
}

/// Wraps a `Write` sink and computes a streaming BLAKE3 digest of all written bytes.
pub(crate) struct HashingWriter<W> {
	inner: W,
	hasher: blake3::Hasher,
	bytes_written: u64,
}

impl<W: Write> HashingWriter<W> {
	pub(crate) fn new(inner: W) -> Self {
		Self {
			inner,
			hasher: blake3::Hasher::new(),
			bytes_written: 0,
		}
	}

	pub(crate) fn into_parts(self) -> (W, String, u64) {
		(self.inner, self.hasher.finalize().to_hex().to_string(), self.bytes_written)
	}
}

impl<W: Write> Write for HashingWriter<W> {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		let written = self.inner.write(buf)?;
		self.hasher.update(&buf[..written]);
		self.bytes_written += written as u64;
		Ok(written)
	}

	fn flush(&mut self) -> io::Result<()> {
		self.inner.flush()
	}
}

/// RAII temporary file created in the same directory as its target so `persist()` is an atomic rename.
/// On macOS/APFS this creates a fresh inode, avoiding stale kernel `cs_blob` code-signature cache entries.
pub(crate) struct TempFile {
	path: PathBuf,
	file: Option<File>,
	persisted: bool,
}

impl TempFile {
	pub(crate) fn new_in(dir: &Path, label: &str) -> io::Result<Self> {
		fs::create_dir_all(dir)?;
		let pid = std::process::id();

		for _ in 0..64 {
			let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
			let safe_label: String = label
				.chars()
				.filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
				.take(24)
				.collect();
			let name = if safe_label.is_empty() {
				format!(".gmodpatchtool-{pid}-{seq}.tmp")
			} else {
				format!(".gmodpatchtool-{safe_label}-{pid}-{seq}.tmp")
			};
			let path = dir.join(name);
			match OpenOptions::new().write(true).create_new(true).open(&path) {
				Ok(file) => {
					return Ok(Self {
						path,
						file: Some(file),
						persisted: false,
					});
				},
				Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
				Err(error) => return Err(error),
			}
		}

		Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			"Failed to allocate a unique temporary file",
		))
	}

	pub(crate) fn file_mut(&mut self) -> &mut File {
		self.file.as_mut().expect("temporary file already closed")
	}

	#[cfg(all(unix, feature = "patch"))]
	pub(crate) fn set_mode(&self, mode: u32) -> io::Result<()> {
		use std::os::unix::fs::PermissionsExt;
		if let Some(file) = &self.file {
			file.set_permissions(fs::Permissions::from_mode(mode))
		} else {
			fs::set_permissions(&self.path, fs::Permissions::from_mode(mode))
		}
	}

	pub(crate) fn sync_and_persist(mut self, target: &Path) -> io::Result<()> {
		if let Some(file) = self.file.take() {
			file.sync_all()?;
			drop(file);
		}
		fs::rename(&self.path, target)?;
		self.persisted = true;
		Ok(())
	}
}

impl Drop for TempFile {
	fn drop(&mut self) {
		self.file.take();
		if !self.persisted {
			let _ = fs::remove_file(&self.path);
		}
	}
}
