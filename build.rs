use std::{
	fs,
	io::{self, Read},
	path::PathBuf,
};

fn main() -> io::Result<()> {
	let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()));
	let logo_path = manifest_dir.join("GModPatchToolLogo.png");

	println!("cargo::rerun-if-changed={}", logo_path.display());
	println!("cargo::rerun-if-changed={}", manifest_dir.join("GModPatchToolLogo.ico").display());
	println!("cargo::rerun-if-changed={}", manifest_dir.join("gmodpatchtool.exe.manifest").display());
	println!("cargo::rerun-if-changed={}", manifest_dir.join("fonts/JetBrainsMono-Medium.ttf").display());
	println!("cargo::rerun-if-changed={}", manifest_dir.join("fonts/JetBrainsMono-Bold.ttf").display());

	let mut buffer = [0; 8];
	{
		let mut file = fs::File::open(&logo_path)?;
		file.read_exact(&mut buffer)?;
	}
	if buffer.starts_with(b"version ") {
		println!("cargo::error=LFS files have not been checked out properly");
	}

	// Host cfg is required because winresource is only listed in target.'cfg(windows)'.build-dependencies
	#[cfg(target_os = "windows")]
	if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
		// HACK: Since we aren't using SemVer "correctly" and FILEVERSION only supports 16 bits per version point, we've gotta break it out
		// winresource also derives a numeric PRODUCTVERSION on its own, with the same truncation, so we override that too
		let version = std::env::var("CARGO_PKG_VERSION_MAJOR").unwrap();
		assert!(version.len() == 8 && version.bytes().all(|byte| byte.is_ascii_digit()), "version major must be an 8-digit YYYYMMDD, got {version:?}");
		let version_year = version[0..4].parse::<u64>().unwrap();
		let version_month = version[4..6].parse::<u64>().unwrap();
		let version_day = version[6..8].parse::<u64>().unwrap();

		let mut version = 0_u64;
		version |= version_year << 48;
		version |= version_month << 32;
		version |= version_day << 16;

		winresource::WindowsResource::new()
			.set_icon("GModPatchToolLogo.ico")
			.set_language(0x0009) // English
			.set_version_info(winresource::VersionInfo::FILEVERSION, version)
			.set_version_info(winresource::VersionInfo::PRODUCTVERSION, version)
			.set_manifest_file("gmodpatchtool.exe.manifest")
			.compile()?;
	}

	Ok(())
}
