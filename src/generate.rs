use crate::*;
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use qbsdiff::Bsdiff;
use serde::ser::Serialize;
use std::io::BufWriter;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Parser, Debug)]
#[command(version)]
struct Args {
	/// Path for Original files shipped with GMod
	original_src: PathBuf,

	/// Path for Fixed (already-patched) files
	fixed_src: PathBuf,

	/// Path for where to put the output Patch (bsdiff) files
	patch_dest: PathBuf,

	/// Path for where to copy the compressed versions of the Original files
	original_dest: PathBuf,

	/// Path for where to copy the compressed versions of the Symbol files
	symbol_dest: PathBuf,
}

fn is_mach_o_executable(bytes: &[u8]) -> bool {
	if bytes.len() < 4 {
		return false;
	}

	let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];

	// Thin Mach-O (32-bit / 64-bit, LE / BE)
	if matches!(
		magic,
		[0xCF, 0xFA, 0xED, 0xFE] // MH_MAGIC_64
			| [0xCE, 0xFA, 0xED, 0xFE] // MH_MAGIC
			| [0xFE, 0xED, 0xFA, 0xCF] // MH_CIGAM_64
			| [0xFE, 0xED, 0xFA, 0xCE] // MH_CIGAM
	) {
		return true;
	}

	// Fat / Universal Mach-O (32-bit / 64-bit).
	// Java .class files share 0xCAFEBABE, so verify nfat_arch is in a plausible range (1..=20)
	// rather than a classfile minor/major version (e.g. >= 45).
	if matches!(magic, [0xCA, 0xFE, 0xBA, 0xBE] | [0xCA, 0xFE, 0xBA, 0xBF]) && bytes.len() >= 8 {
		let nfat_arch = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
		return (1..=20).contains(&nfat_arch);
	}
	if matches!(magic, [0xBE, 0xBA, 0xFE, 0xCA] | [0xBF, 0xBA, 0xFE, 0xCA]) && bytes.len() >= 8 {
		let nfat_arch = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
		return (1..=20).contains(&nfat_arch);
	}

	false
}

fn is_executable_file(fixed: &[u8]) -> bool {
	// MZ (Windows PE/DOS)
	if fixed.starts_with(b"MZ") {
		return true;
	}
	// ELF (Linux)
	if fixed.starts_with(&[0x7F, b'E', b'L', b'F']) {
		return true;
	}
	// Mach-O (macOS thin & universal)
	if is_mach_o_executable(fixed) {
		return true;
	}
	// Shebang scripts (hl2_osx, hl2.sh)
	if fixed.starts_with(b"#!") {
		return true;
	}

	false
}

fn get_files_recursive(
	source: &str,
	path_base: &str,
	files: &mut HashMap<String, HashMap<String, PathBuf>>,
	dir_path: &Path,
) -> Result<(), String> {
	let entries = fs::read_dir(dir_path)
		.map_err(|error| format!("Failed to read directory {}: {error}", dir_path.display()))?;

	for entry in entries {
		let entry = entry
			.map_err(|error| format!("Failed to read directory entry in {}: {error}", dir_path.display()))?;
		let entry_path = entry.path();
		let file_type = entry
			.file_type()
			.map_err(|error| format!("Failed to inspect {}: {error}", entry_path.display()))?;

		// Skip symlinks to prevent directory recursion loops
		if file_type.is_symlink() {
			continue;
		}

		let entry_filename = entry
			.file_name()
			.into_string()
			.map_err(|name| format!("Non-UTF-8 file name in {}: {name:?}", dir_path.display()))?;

		// TODO: Move gmod-update.txt from these directories
		if entry_filename == "gmod-update.txt" {
			continue;
		}

		if file_type.is_dir() {
			let next_base = if path_base.is_empty() {
				entry_filename
			} else {
				format!("{path_base}/{entry_filename}")
			};
			get_files_recursive(source, &next_base, files, &entry_path)?;
		} else if file_type.is_file() {
			// Only strip .sym on regular files (never on directories like .dSYM bundles)
			let (entry_source, clean_name) = match entry_filename.strip_suffix(".sym") {
				Some(stripped) => ("symbol", stripped.to_string()),
				None => (source, entry_filename),
			};
			let rel_path = if path_base.is_empty() {
				clean_name
			} else {
				format!("{path_base}/{clean_name}")
			};

			// Files must sit under platform/branch/ or the manifest build misfiles them
			if rel_path.split('/').count() < 3 || !is_safe_relative_path(&rel_path) {
				return Err(format!(
					"Unexpected file outside a valid platform/branch directory: {}",
					entry_path.display()
				));
			}

			files
				.entry(rel_path)
				.or_default()
				.insert(entry_source.to_string(), entry_path);
		}
	}

	Ok(())
}

fn atomic_compress_file(src: &Path, dst: &Path) -> Result<(), String> {
	let parent = dst
		.parent()
		.ok_or_else(|| format!("Destination has no parent: {}", dst.display()))?;
	let label = dst
		.file_name()
		.and_then(|n| n.to_str())
		.unwrap_or("zst");
	let mut temp = TempFile::new_in(parent, label).map_err(|e| e.to_string())?;
	let input = File::open(src).map_err(|e| e.to_string())?;
	{
		let writer = BufWriter::with_capacity(HASH_BUF_SIZE, temp.file_mut());
		zstd::stream::copy_encode(input, writer, 0).map_err(|e| e.to_string())?;
	}
	temp.sync_and_persist(dst).map_err(|e| e.to_string())
}

fn hash_diff_compress_file(
	patch_dest: &Path,
	filename: &str,
	file_paths: &HashMap<String, PathBuf>,
	original_dest: &Path,
	symbol_dest: &Path,
) -> Result<(f64, IndexMap<String, String>), (bool, String)> {
	let now = Instant::now();
	let mut hashes: IndexMap<String, String> = IndexMap::new();

	let original_src = file_paths.get("original");
	let fixed_src = file_paths.get("fixed");
	let symbol_src = file_paths.get("symbol");
	let original_hash = match original_src {
		Some(path) => get_file_hash(path).map_err(|e| (true, e))?,
		None => "null".to_string(),
	};
	let fixed_hash = match fixed_src {
		Some(path) => get_file_hash(path).map_err(|e| (true, e))?,
		None => "null".to_string(),
	};

	if original_hash == fixed_hash {
		return Err((false, "Skipped: Original hash matches Fixed hash".to_string()));
	}

	// Create patch file (skip if fixed version deletes the file)
	if fixed_hash != "null" {
		let original = match original_src {
			Some(path) => fs::read(path).map_err(|e| (true, e.to_string()))?,
			None => Vec::new(),
		};
		let fixed = match fixed_src {
			Some(path) => fs::read(path).map_err(|e| (true, e.to_string()))?,
			None => Vec::new(),
		};

		// A git-lfs pointer means LFS wasn't checked out; diffing it would ship corruption
		if original.starts_with(b"version https://git-lfs")
			|| fixed.starts_with(b"version https://git-lfs")
		{
			return Err((
				true,
				"git-lfs pointer file (is git-lfs installed and checked out?)".to_string(),
			));
		}

		if is_executable_file(&fixed) {
			hashes.insert("executable".to_string(), "true".to_string());
		}

		let patch_filename = format!("{filename}.bsdiff");
		let file_parts: Vec<&str> = patch_filename.split('/').collect();
		let patch_file_path = extend_pathbuf_and_return(patch_dest.to_path_buf(), &file_parts);
		let patch_dir = patch_file_path
			.parent()
			.ok_or_else(|| (true, "Patch path has no parent".to_string()))?;

		let mut temp_patch = TempFile::new_in(patch_dir, "bsdiff").map_err(|e| (true, e.to_string()))?;
		let patch_hash = {
			let buffered = BufWriter::with_capacity(HASH_BUF_SIZE, temp_patch.file_mut());
			let mut hashing_writer = HashingWriter::new(buffered);
			Bsdiff::new(&original, &fixed)
				.compare(&mut hashing_writer)
				.map_err(|e| (true, e.to_string()))?;
			let (mut buffered, hash, _) = hashing_writer.into_parts();
			buffered.flush().map_err(|e| (true, e.to_string()))?;
			hash
		};

		drop(original);
		drop(fixed);

		temp_patch
			.sync_and_persist(&patch_file_path)
			.map_err(|e| (true, e.to_string()))?;
		hashes.insert("patch".to_string(), patch_hash);
	}

	// Create a compressed copy of the original file
	if original_hash != "null"
		&& let Some(original_src) = original_src
	{
		let rel = format!("{filename}.zst");
		let parts: Vec<&str> = rel.split('/').collect();
		let dst = extend_pathbuf_and_return(original_dest.to_path_buf(), &parts);
		atomic_compress_file(original_src, &dst).map_err(|e| (true, e))?;
	}

	// Create compressed copies of fixed symbols
	if let Some(symbol_src) = symbol_src {
		let rel = format!("{filename}.sym.zst");
		let parts: Vec<&str> = rel.split('/').collect();
		let dst = extend_pathbuf_and_return(symbol_dest.to_path_buf(), &parts);
		atomic_compress_file(symbol_src, &dst).map_err(|e| (true, e))?;
	}

	hashes.insert("original".to_string(), original_hash);
	hashes.insert("fixed".to_string(), fixed_hash);

	Ok((now.elapsed().as_secs_f64(), hashes))
}

fn resolve_output_dir(path: &Path) -> io::Result<PathBuf> {
	if !path.exists() {
		fs::create_dir_all(path)?;
	}
	path_to_canonical_pathbuf(path, false)
}

fn format_manifest_json(manifest: &Manifest) -> Result<String, String> {
	let mut buf = Vec::new();
	let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
	let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
	manifest.serialize(&mut ser).map_err(|e| e.to_string())?;
	let mut json = String::from_utf8(buf).map_err(|e| e.to_string())?;
	json.push('\n');
	Ok(json)
}

fn reset_output_dir(dir: &Path, name: &str) -> Result<(), String> {
	if dir.exists() {
		fs::remove_dir_all(dir)
			.map_err(|error| format!("Failed to remove old {name} dir ({}): {error}", dir.display()))?;
	}
	fs::create_dir_all(dir)
		.map_err(|error| format!("Failed to create new {name} dir ({}): {error}", dir.display()))
}

pub fn main() {
	let now = Instant::now();

	println!("{ABOUT}");

	let args = Args::parse();
	let mut cmd = Args::command();

	let original_src = match path_to_canonical_pathbuf(&args.original_src, true) {
		Ok(path) => path,
		Err(error) => cmd
			.error(ErrorKind::InvalidValue, format!("Original Path (Input): {error}"))
			.exit(),
	};
	println!("Original Path (Input): {}\n", original_src.display());

	let fixed_src = match path_to_canonical_pathbuf(&args.fixed_src, true) {
		Ok(path) => path,
		Err(error) => cmd
			.error(ErrorKind::InvalidValue, format!("Fixed Path (Input): {error}"))
			.exit(),
	};
	println!("Fixed Path (Input): {}\n", fixed_src.display());

	let patch_dest = match resolve_output_dir(&args.patch_dest) {
		Ok(path) => path,
		Err(error) => cmd
			.error(ErrorKind::InvalidValue, format!("Patch Path (Output): {error}"))
			.exit(),
	};
	println!("Patch Path (Output): {}\n", patch_dest.display());

	let original_dest = match resolve_output_dir(&args.original_dest) {
		Ok(path) => path,
		Err(error) => cmd
			.error(
				ErrorKind::InvalidValue,
				format!("Original Compressed Path (Output): {error}"),
			)
			.exit(),
	};
	println!("Original Compressed Path (Output): {}\n", original_dest.display());

	let symbol_dest = match resolve_output_dir(&args.symbol_dest) {
		Ok(path) => path,
		Err(error) => cmd
			.error(ErrorKind::InvalidValue, format!("Symbol Path (Output): {error}"))
			.exit(),
	};
	println!("Symbol Path (Output): {}\n", symbol_dest.display());

	if original_src == fixed_src {
		cmd.error(
			ErrorKind::ValueValidation,
			"Original Source cannot match Fixed Source.",
		)
		.exit();
	}

	// The dest dirs get wiped with remove_dir_all, so none may overlap a source directory or another dest
	for (dest_name, dest) in [
		("Patch Dest", &patch_dest),
		("Original Dest", &original_dest),
		("Symbol Dest", &symbol_dest),
	] {
		if dest.starts_with(&original_src)
			|| original_src.starts_with(dest)
			|| dest.starts_with(&fixed_src)
			|| fixed_src.starts_with(dest)
		{
			cmd.error(
				ErrorKind::ValueValidation,
				format!("{dest_name} cannot overlap a source directory."),
			)
			.exit();
		}
	}

	if patch_dest.starts_with(&original_dest)
		|| original_dest.starts_with(&patch_dest)
		|| patch_dest.starts_with(&symbol_dest)
		|| symbol_dest.starts_with(&patch_dest)
		|| original_dest.starts_with(&symbol_dest)
		|| symbol_dest.starts_with(&original_dest)
	{
		cmd.error(
			ErrorKind::ValueValidation,
			"Patch, Original, and Symbol Dest must not overlap.",
		)
		.exit();
	}

	let Some(manifest_parent) = patch_dest.parent() else {
		eprintln!("Patch Dest has no parent directory for manifest.json");
		std::process::exit(1);
	};
	let manifest_file_path = manifest_parent.join("manifest.json");

	println!("Deleting Old Patches Dir, Compressed Original Dir, Symbol Dir, and Manifest...");
	for (dir, label) in [
		(&patch_dest, "patches"),
		(&original_dest, "original compressed"),
		(&symbol_dest, "symbol"),
	] {
		if let Err(error) = reset_output_dir(dir, label) {
			eprintln!("{error}");
			std::process::exit(1);
		}
	}
	if manifest_file_path.exists()
		&& let Err(error) = fs::remove_file(&manifest_file_path)
	{
		eprintln!("Failed to remove old manifest: {error}");
		std::process::exit(1);
	}

	println!("\n*** GENERATING PATCH FILES ***\n");

	let mut files: HashMap<String, HashMap<String, PathBuf>> = HashMap::new();
	if let Err(error) = get_files_recursive("original", "", &mut files, &original_src) {
		eprintln!("{error}");
		std::process::exit(1);
	}
	if let Err(error) = get_files_recursive("fixed", "", &mut files, &fixed_src) {
		eprintln!("{error}");
		std::process::exit(1);
	}

	let manifest: Mutex<Manifest> = Mutex::new(IndexMap::new());
	let fatal_errors: Mutex<Vec<String>> = Mutex::new(Vec::new());

	files.par_iter().for_each(|(filename, file_paths)| {
		match hash_diff_compress_file(&patch_dest, filename, file_paths, &original_dest, &symbol_dest)
		{
			Ok((time, hashes)) => {
				println!("\t{filename}\n\t\tTook {time:.3} second(s)");

				let file_parts: Vec<&str> = filename.split('/').collect();
				let platform = file_parts[0].to_string();
				let gmod_branch = file_parts[1].to_string();
				let rel_name = file_parts[2..].join("/");

				let mut manifest_locked = manifest.lock().unwrap_or_else(|e| e.into_inner());
				manifest_locked
					.entry(platform)
					.or_default()
					.entry(gmod_branch)
					.or_default()
					.insert(rel_name, hashes);
			},
			Err((fatal, error_string)) => {
				println!("\t{filename}\n\t\t{error_string}");
				if fatal {
					fatal_errors
						.lock()
						.unwrap_or_else(|e| e.into_inner())
						.push(format!("{filename}: {error_string}"));
				}
			},
		}
	});

	let fatal_errors = fatal_errors.into_inner().unwrap_or_else(|e| e.into_inner());
	if !fatal_errors.is_empty() {
		eprintln!("\n*** FATAL ERRORS ({}) ***", fatal_errors.len());
		for err in &fatal_errors {
			eprintln!("\t{err}");
		}
		std::process::exit(1);
	}

	let mut manifest = manifest.into_inner().unwrap_or_else(|e| e.into_inner());
	for branches in manifest.values_mut() {
		for files_map in branches.values_mut() {
			for hashes in files_map.values_mut() {
				hashes.sort_unstable_keys();
			}
			files_map.sort_unstable_keys();
		}
		branches.sort_unstable_keys();
	}
	manifest.sort_unstable_keys();

	println!("\n*** GENERATING MANIFEST JSON ***\n");

	let manifest_json = match format_manifest_json(&manifest) {
		Ok(json) => json,
		Err(error) => {
			eprintln!("Failed to serialize manifest JSON: {error}");
			std::process::exit(1);
		},
	};

	let write_res = (|| -> io::Result<()> {
		let mut temp = TempFile::new_in(manifest_parent, "manifest")?;
		temp.file_mut().write_all(manifest_json.as_bytes())?;
		temp.sync_and_persist(&manifest_file_path)
	})();

	if let Err(error) = write_res {
		eprintln!("Failed to write manifest.json: {error}");
		std::process::exit(1);
	}

	println!(
		"Patch generation complete! Took {:.3} second(s).",
		now.elapsed().as_secs_f64()
	);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mach_o_detection_handles_thin_universal_and_rejects_java_class() {
		assert!(is_mach_o_executable(&[0xCF, 0xFA, 0xED, 0xFE, 0, 0, 0, 0])); // 64-bit LE
		assert!(is_mach_o_executable(&[0xCE, 0xFA, 0xED, 0xFE, 0, 0, 0, 0])); // 32-bit LE
		assert!(is_mach_o_executable(&[0xFE, 0xED, 0xFA, 0xCF, 0, 0, 0, 0])); // 64-bit BE
		assert!(is_mach_o_executable(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 2])); // Fat BE (2 arches)
		assert!(is_mach_o_executable(&[0xBE, 0xBA, 0xFE, 0xCA, 2, 0, 0, 0])); // Fat LE (2 arches)
		// Java class file (minor=0, major=52 -> 0x00000034 = 52)
		assert!(!is_mach_o_executable(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 52]));
		assert!(!is_mach_o_executable(&[0x00, 0x01, 0x02]));
	}

	#[test]
	fn manifest_json_uses_tabs_and_trailing_newline() {
		let mut manifest: Manifest = IndexMap::new();
		manifest
			.entry("macos".to_string())
			.or_default()
			.entry("x86-64".to_string())
			.or_default()
			.insert(
				"hl2_osx".to_string(),
				IndexMap::from([("fixed".to_string(), "abc".to_string())]),
			);
		let json = format_manifest_json(&manifest).unwrap();
		assert!(json.contains("\t\"x86-64\""));
		assert!(json.ends_with('\n'));
		let reparsed: Manifest = serde_json::from_str(&json).unwrap();
		assert_eq!(reparsed["macos"]["x86-64"]["hl2_osx"]["fixed"], "abc");
	}
}
