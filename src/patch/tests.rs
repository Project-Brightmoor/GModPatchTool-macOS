use super::*;
use qbsdiff::Bsdiff;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicUsize;

fn make_temp_dir(label: &str) -> PathBuf {
	let dir = std::env::temp_dir().join(format!(
		"gmodpatchtool-test-{label}-{}-{}",
		std::process::id(),
		TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
	));
	fs::create_dir_all(&dir).unwrap();
	dir
}

struct DirGuard(PathBuf);
impl Drop for DirGuard {
	fn drop(&mut self) {
		let _ = fs::remove_dir_all(&self.0);
	}
}

#[test]
fn strip_localconfig_webstorage_unbalanced_bracket_in_value() {
	let localconfig = r#""UserLocalConfigStore"
{
	"WebStorage"
	{
		"OverlaySavedDataV2_334920_webrequests"		"{\"strTitle\":\"function widget:GetInfo() return { name\"}"
		"SomePath"		"C:\\Users\\"
	}
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"4000"
					{
						"LaunchOptions"		"-test"
					}
				}
			}
		}
	}
}
"#;

	let stripped = strip_localconfig_webstorage(localconfig.to_string());
	assert!(stripped.contains("\"WebStorage\"\n\t{}"));

	let parsed: SteamUserLocalConfig = vdf::from_str(&stripped).unwrap();
	assert_eq!(
		parsed.software.valve.steam.apps.gmod.unwrap().launch_options.as_deref(),
		Some("-test")
	);
}

#[test]
fn strip_localconfig_webstorage_no_section() {
	let localconfig = "\"UserLocalConfigStore\"\n{\n}\n";
	assert_eq!(
		strip_localconfig_webstorage(localconfig.to_string()),
		localconfig
	);
}

#[test]
fn strip_localconfig_webstorage_ignores_value_and_comment_mentions() {
	let localconfig = r#""UserLocalConfigStore"
{
	// "WebStorage" { "fake": "1" }
	"Persona"		"WebStorage {"
	"webstorage"{
		"k"		"v"
	}
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"4000"
					{
						"LaunchOptions"		"-novid"
					}
				}
			}
		}
	}
}
"#;

	let stripped = strip_localconfig_webstorage(localconfig.to_string());
	assert!(stripped.contains("\"Persona\"\t\t\"WebStorage {\""));
	assert!(stripped.contains("\"webstorage\"{}"));
	let parsed: SteamUserLocalConfig = vdf::from_str(&stripped).unwrap();
	assert_eq!(
		parsed.software.valve.steam.apps.gmod.unwrap().launch_options.as_deref(),
		Some("-novid")
	);
}

#[test]
fn vdf_strips_utf8_bom() {
	let vdf_text = "\u{FEFF}\"users\"\n{\n\t\"76561198059701474\"\n\t{\n\t\t\"AccountName\"\t\"someuser\"\n\t}\n}\n";
	let parsed: HashMap<&str, SteamUser> = vdf::from_str(vdf_text).unwrap();
	assert_eq!(parsed["76561198059701474"].account_name, "someuser");
}

#[test]
fn libraryfolders_tolerates_non_folder_entries() {
	let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\"/home/x/.steam\"\n\t}\n\t\"contentstatsid\"\t\"12345\"\n}\n";
	let parsed: IndexMap<&str, SteamLibraryFolderEntry> = vdf::from_str(vdf).unwrap();
	let folders = parsed
		.values()
		.filter(|entry| matches!(entry, SteamLibraryFolderEntry::Folder(_)))
		.count();
	assert_eq!(folders, 1);
}

#[test]
fn libraryfolders_apps_lists_gmod() {
	let libraryfolders = r#""libraryfolders"
{
	"0"
	{
		"path"		"Z:\\SteamLibrary"
		"apps"
		{
			"220"		"1000"
		}
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
		"apps"
		{
			"228980"		"123"
			"4000"		"7326127784"
		}
	}
	"2"
	{
		"path"		"E:\\SteamLibrary"
	}
	"3"
	{
		"path"		"F:\\SteamLibrary"
		"apps"
		{
			"4000"		""
		}
	}
}
"#;

	let parsed: IndexMap<&str, SteamLibraryFolderEntry> = vdf::from_str(libraryfolders).unwrap();
	let lists_gmod: Vec<Option<bool>> = parsed
		.values()
		.map(|entry| match entry {
			SteamLibraryFolderEntry::Folder(folder) => {
				Some(folder.apps.as_ref().is_some_and(|apps| apps.gmod.is_some()))
			},
			SteamLibraryFolderEntry::Other(_) => None,
		})
		.collect();
	assert_eq!(lists_gmod, vec![Some(false), Some(true), Some(false), Some(true)]);
}

#[test]
fn loginusers_missing_mostrecent_and_timestamp() {
	let loginusers = "\"users\"\n{\n\t\"76561198059701474\"\n\t{\n\t\t\"AccountName\"\t\"someuser\"\n\t\t\"PersonaName\"\t\"Some User\"\n\t}\n}\n";

	let parsed: HashMap<&str, SteamUser> = vdf::from_str(loginusers).unwrap();
	let user = &parsed["76561198059701474"];
	assert!(!user.most_recent);
	assert_eq!(user.timestamp, 0);
	assert_eq!(user.account_name, "someuser");
}

#[test]
fn pick_steam_user_tiebreaks_multiple_most_recent_by_timestamp() {
	let mut users = HashMap::new();
	users.insert(
		"76561198000000001",
		SteamUser {
			account_name: "older".into(),
			persona_name: "Older".into(),
			most_recent: true,
			timestamp: 100,
		},
	);
	users.insert(
		"76561198000000002",
		SteamUser {
			account_name: "newer".into(),
			persona_name: "Newer".into(),
			most_recent: true,
			timestamp: 200,
		},
	);
	users.insert(
		"76561198000000003",
		SteamUser {
			account_name: "not_recent".into(),
			persona_name: "NotRecent".into(),
			most_recent: false,
			timestamp: 999,
		},
	);

	let (id, picked) = pick_steam_user(&users).unwrap();
	assert_eq!(id, "76561198000000002");
	assert_eq!(picked.account_name, "newer");
}

#[test]
fn steam_id_parsing() {
	let sid = ParsedSteamId::parse("76561198059701474").unwrap();
	assert_eq!(sid.account_id, 99435746);
	assert_eq!(sid.steam3id(), "[U:1:99435746]");
	assert!(ParsedSteamId::parse("not-a-number").is_none());
	assert!(ParsedSteamId::parse("0").is_none());
}

#[test]
fn appmanifest_optional_fields_and_stateflags_bitmask() {
	let acf = r#""AppState"
{
	"appid"		"4000"
	"StateFlags"		"4"
	"installdir"		"GarrysMod"
}
"#;
	let parsed: SteamAppManifest = vdf::from_str(acf).unwrap();
	assert_eq!(parsed.state_flags, 4);
	assert_eq!(parsed.scheduled_auto_update, 0);
	assert!(parsed.mounted_config.is_none());

	assert!(is_gmod_state_ready(4, 0, false, 0, 0, 0, 0));
	assert!(is_gmod_state_ready(4 | 64, 0, false, 0, 0, 0, 0)); // FullyInstalled + AppRunning bit
	assert!(!is_gmod_state_ready(4 | 2, 0, false, 0, 0, 0, 0)); // UpdateRequired
	assert!(!is_gmod_state_ready(4, 100, false, 0, 0, 0, 0)); // ScheduledAutoUpdate
	assert!(!is_gmod_state_ready(4, 0, true, 0, 0, 0, 0)); // FullValidate
	assert!(!is_gmod_state_ready(4, 0, false, 5, 10, 0, 0)); // Downloading bytes
}

#[test]
fn path_validation_and_url_encoding() {
	assert!(is_safe_relative_path(
		"GarrysMod_Signed.app/Contents/Frameworks/gmod Helper (GPU).app/Contents/MacOS/gmod Helper (GPU)"
	));
	assert!(!is_safe_relative_path(""));
	assert!(!is_safe_relative_path("../evil"));
	assert!(!is_safe_relative_path("/etc/passwd"));
	assert!(!is_safe_relative_path("foo\\bar"));
	assert!(!is_safe_relative_path("foo\x1B[31mbar"));

	assert!(is_safe_segment("x86-64"));
	assert!(!is_safe_segment("a/b"));
	assert!(!is_safe_segment(".."));
	assert!(!is_safe_segment(""));

	assert_eq!(
		encode_url_path("patches/macos/x86-64/gmod Helper (GPU).bsdiff"),
		"patches/macos/x86-64/gmod%20Helper%20%28GPU%29.bsdiff"
	);
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_blocked() {
	let root = DirGuard(make_temp_dir("symlink-root"));
	let outside = DirGuard(make_temp_dir("symlink-outside"));
	let outside_file = outside.0.join("secret.txt");
	fs::write(&outside_file, b"keep").unwrap();

	let link = root.0.join("escape.txt");
	std::os::unix::fs::symlink(&outside_file, &link).unwrap();

	assert!(resolved_within_root(&root.0, &link).is_err());
	assert!(target_within_root(&root.0, &link).is_err());

	// Dangling relative symlink inside root is safe to replace atomically
	let dangling_inside = root.0.join("dangling_inside.txt");
	std::os::unix::fs::symlink("missing_target.txt", &dangling_inside).unwrap();
	assert!(target_within_root(&root.0, &dangling_inside).is_ok());

	// Dangling absolute symlink pointing outside root is blocked
	let dangling_outside = root.0.join("dangling_outside.txt");
	std::os::unix::fs::symlink(outside.0.join("missing.txt"), &dangling_outside).unwrap();
	assert!(target_within_root(&root.0, &dangling_outside).is_err());
}

#[cfg(unix)]
#[test]
fn executable_bits_respect_read_bits() {
	assert_eq!(with_executable_bits(0o644), 0o755);
	assert_eq!(with_executable_bits(0o600), 0o700);
	assert_eq!(with_executable_bits(0o444), 0o555);
	assert_eq!(with_executable_bits(0o755), 0o755);
}

#[test]
fn gmod_process_name_matching() {
	assert!(is_gmod_process_name("gmod"));
	assert!(is_gmod_process_name("GMod"));
	assert!(is_gmod_process_name("gmod.exe"));
	assert!(is_gmod_process_name("hl2_osx"));
	assert!(is_gmod_process_name("gmod Helper (GPU)"));
	assert!(is_gmod_process_name("gmod Helper (Renderer)"));
	assert!(!is_gmod_process_name("steam_osx"));
}

#[test]
fn manifest_validation_rejects_missing_keys() {
	let incomplete = IndexMap::from([("original".to_string(), "aaa".to_string())]);
	assert!(validate_manifest_entry("foo", &incomplete).is_err());

	let delete_entry = IndexMap::from([
		("original".to_string(), "aaa".to_string()),
		("fixed".to_string(), "null".to_string()),
	]);
	assert!(validate_manifest_entry("foo", &delete_entry).is_ok());

	let patch_missing = IndexMap::from([
		("original".to_string(), "aaa".to_string()),
		("fixed".to_string(), "bbb".to_string()),
	]);
	assert!(validate_manifest_entry("foo", &patch_missing).is_err());
}

#[test]
fn atomic_patch_file_covers_fix_wipe_original_delete_and_mismatch() {
	let gmod_dir = DirGuard(make_temp_dir("patch-gmod"));
	let cache_dir = DirGuard(make_temp_dir("patch-cache"));
	let reporter = Reporter::cli(false);
	let labels = HashMap::from([
		(IntegrityStatus::NeedDelete, "Needs Delete"),
		(IntegrityStatus::NeedOriginal, "Needs Original + Fix"),
		(IntegrityStatus::NeedWipeFix, "Needs Wipe + Fix"),
		(IntegrityStatus::NeedFix, "Needs Fix"),
		(IntegrityStatus::Fixed, "Already Fixed"),
	]);

	let original = b"hello original world 1234567890";
	let fixed = b"hello patched world 0987654321!";
	let orig_hash = blake3::hash(original).to_hex().to_string();
	let fixed_hash = blake3::hash(fixed).to_hex().to_string();

	let mut patch_bytes = Vec::new();
	Bsdiff::new(original, fixed)
		.compare(io::Cursor::new(&mut patch_bytes))
		.unwrap();
	let patch_hash = blake3::hash(&patch_bytes).to_hex().to_string();

	let rel = "bin/sample.bin";
	let target_path = gmod_dir.0.join(rel);
	fs::create_dir_all(target_path.parent().unwrap()).unwrap();
	fs::write(&target_path, original).unwrap();

	let cache_patch = cache_dir.0.join("patches/macos/x86-64/bin/sample.bin.bsdiff");
	fs::create_dir_all(cache_patch.parent().unwrap()).unwrap();
	fs::write(&cache_patch, &patch_bytes).unwrap();

	let hashes = IndexMap::from([
		("original".to_string(), orig_hash.clone()),
		("fixed".to_string(), fixed_hash.clone()),
		("patch".to_string(), patch_hash.clone()),
		("executable".to_string(), "true".to_string()),
	]);

	assert_eq!(
		determine_file_integrity_status(&gmod_dir.0, rel, &hashes).unwrap(),
		IntegrityStatus::NeedFix
	);
	assert_eq!(
		patch_file(
			&reporter,
			&labels,
			&gmod_dir.0,
			"macos",
			"x86-64",
			&cache_dir.0,
			rel,
			IntegrityStatus::NeedFix,
			&hashes
		),
		IntegrityStatus::Fixed
	);
	assert_eq!(fs::read(&target_path).unwrap(), fixed);
	#[cfg(unix)]
	assert!(fs::metadata(&target_path).unwrap().permissions().mode() & 0o100 != 0);

	// Checksum mismatch must NOT overwrite existing file
	fs::write(&target_path, original).unwrap();
	let mut bad_hashes = hashes.clone();
	bad_hashes.insert("fixed".to_string(), "deadbeef".to_string());
	assert_ne!(
		patch_file(
			&reporter,
			&labels,
			&gmod_dir.0,
			"macos",
			"x86-64",
			&cache_dir.0,
			rel,
			IntegrityStatus::NeedFix,
			&bad_hashes
		),
		IntegrityStatus::Fixed
	);
	assert_eq!(fs::read(&target_path).unwrap(), original);

	// NeedOriginal must succeed without corrupting target first
	fs::write(&target_path, b"corrupted").unwrap();
	let cache_orig = cache_dir.0.join("originals/macos/x86-64/bin/sample.bin");
	fs::create_dir_all(cache_orig.parent().unwrap()).unwrap();
	fs::write(&cache_orig, original).unwrap();
	assert_eq!(
		determine_file_integrity_status(&gmod_dir.0, rel, &hashes).unwrap(),
		IntegrityStatus::NeedOriginal
	);
	assert_eq!(
		patch_file(
			&reporter,
			&labels,
			&gmod_dir.0,
			"macos",
			"x86-64",
			&cache_dir.0,
			rel,
			IntegrityStatus::NeedOriginal,
			&hashes
		),
		IntegrityStatus::Fixed
	);
	assert_eq!(fs::read(&target_path).unwrap(), fixed);

	// NeedWipeFix creates new file from empty original
	let wipe_rel = "bin/new.bin";
	let mut wipe_patch = Vec::new();
	Bsdiff::new(&[], fixed)
		.compare(io::Cursor::new(&mut wipe_patch))
		.unwrap();
	let cache_wipe_patch = cache_dir.0.join("patches/macos/x86-64/bin/new.bin.bsdiff");
	fs::write(&cache_wipe_patch, &wipe_patch).unwrap();
	let wipe_hashes = IndexMap::from([
		("original".to_string(), BLANK_FILE_HASH.to_string()),
		("fixed".to_string(), fixed_hash.clone()),
		(
			"patch".to_string(),
			blake3::hash(&wipe_patch).to_hex().to_string(),
		),
	]);
	assert_eq!(
		determine_file_integrity_status(&gmod_dir.0, wipe_rel, &wipe_hashes).unwrap(),
		IntegrityStatus::NeedWipeFix
	);
	assert_eq!(
		patch_file(
			&reporter,
			&labels,
			&gmod_dir.0,
			"macos",
			"x86-64",
			&cache_dir.0,
			wipe_rel,
			IntegrityStatus::NeedWipeFix,
			&wipe_hashes
		),
		IntegrityStatus::Fixed
	);
	assert_eq!(fs::read(gmod_dir.0.join(wipe_rel)).unwrap(), fixed);

	// NeedDelete removes file and treats NotFound as success
	let del_hashes = IndexMap::from([
		("original".to_string(), orig_hash),
		("fixed".to_string(), BLANK_FILE_HASH.to_string()),
	]);
	assert_eq!(
		patch_file(
			&reporter,
			&labels,
			&gmod_dir.0,
			"macos",
			"x86-64",
			&cache_dir.0,
			rel,
			IntegrityStatus::NeedDelete,
			&del_hashes
		),
		IntegrityStatus::Fixed
	);
	assert!(!target_path.exists());
	assert_eq!(
		patch_file(
			&reporter,
			&labels,
			&gmod_dir.0,
			"macos",
			"x86-64",
			&cache_dir.0,
			rel,
			IntegrityStatus::NeedDelete,
			&del_hashes
		),
		IntegrityStatus::Fixed
	);
	assert!(!target_path.exists());
}

#[test]
fn instance_lock_blocks_second_holder_and_releases_on_drop() {
	let cache = DirGuard(make_temp_dir("lock"));
	let lock1 = InstanceLock::acquire(&cache.0).unwrap();
	assert!(InstanceLock::acquire(&cache.0).is_err());
	drop(lock1);
	assert!(InstanceLock::acquire(&cache.0).is_ok());
}

#[cfg(target_os = "macos")]
#[test]
fn binary_has_x86_64_slice_detection() {
	let dir = DirGuard(make_temp_dir("macho"));
	let arm64_path = dir.0.join("arm64");
	let mut arm64 = vec![0xCF, 0xFA, 0xED, 0xFE];
	arm64.extend_from_slice(&0x0100_000Cu32.to_le_bytes()); // CPU_TYPE_ARM64
	fs::write(&arm64_path, &arm64).unwrap();
	assert!(!binary_has_x86_64_slice(&arm64_path));

	let x64_path = dir.0.join("x64");
	let mut x64 = vec![0xCF, 0xFA, 0xED, 0xFE];
	x64.extend_from_slice(&0x0100_0007u32.to_le_bytes()); // CPU_TYPE_X86_64
	fs::write(&x64_path, &x64).unwrap();
	assert!(binary_has_x86_64_slice(&x64_path));

	let fat_path = dir.0.join("universal");
	let mut fat = vec![0xCA, 0xFE, 0xBA, 0xBE];
	fat.extend_from_slice(&2u32.to_be_bytes());
	// arch 0: arm64
	fat.extend_from_slice(&0x0100_000Cu32.to_be_bytes());
	fat.extend_from_slice(&[0u8; 16]);
	// arch 1: x86_64
	fat.extend_from_slice(&0x0100_0007u32.to_be_bytes());
	fat.extend_from_slice(&[0u8; 16]);
	fs::write(&fat_path, &fat).unwrap();
	assert!(binary_has_x86_64_slice(&fat_path));
}

#[test]
fn http_retry_advances_server_id_without_resetting() {
	let hits_0 = Arc::new(AtomicUsize::new(0));
	let hits_1 = Arc::new(AtomicUsize::new(0));

	let h0 = hits_0.clone();
	let server0 = TcpListener::bind("127.0.0.1:0").unwrap();
	let addr0 = server0.local_addr().unwrap();
	std::thread::spawn(move || {
		while let Ok((mut stream, _)) = server0.accept() {
			let mut buf = [0u8; 512];
			let _ = stream.read(&mut buf);
			h0.fetch_add(1, Ordering::SeqCst);
			let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
		}
	});

	let h1 = hits_1.clone();
	let server1 = TcpListener::bind("127.0.0.1:0").unwrap();
	let addr1 = server1.local_addr().unwrap();
	std::thread::spawn(move || {
		while let Ok((mut stream, _)) = server1.accept() {
			let mut buf = [0u8; 512];
			let _ = stream.read(&mut buf);
			let n = h1.fetch_add(1, Ordering::SeqCst);
			if n == 0 {
				// Return 200 with truncated body to trigger a mid-body error on server 1
				let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort");
			} else {
				let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n20260722");
			}
		}
	});

	let root0 = format!("http://{addr0}/");
	let root1 = format!("http://{addr1}/");
	let servers = [root0.as_str(), root1.as_str()];
	let rt = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
		.unwrap();
	let client = Client::builder().no_proxy().build().unwrap();
	let reporter = Reporter::cli(false);
	let cancel = AtomicBool::new(false);

	let result = rt.block_on(get_http_response_text(
		&client,
		&reporter,
		&servers,
		"version.txt",
		&cancel,
	));
	assert_eq!(result.as_deref(), Some("20260722"));
	// Server 0 must be hit only ONCE (never revisited after switching to server 1)
	assert_eq!(hits_0.load(Ordering::SeqCst), 1);
	assert_eq!(hits_1.load(Ordering::SeqCst), 2);
}

#[test]
fn cli_args_parse_all_documented_flags() {
	let parsed = Args::try_parse_from([
		"gmodpatchtool",
		"--launch-gmod",
		"--skip-exit-prompt",
		"--no-sourcescheme",
		"--skip-clear-chromiumcache",
		"--disable-cache",
		"--no-system-proxy",
		"--ignore-gmod-running",
		#[cfg(target_os = "macos")]
		"--skip-rosetta-prewarm",
	]);
	assert!(parsed.is_ok());
}
