// Version and Manifest files
const TEXT_SERVER_ROOTS: [&str; 2] = [
	"https://raw.githubusercontent.com/solsticegamestudios/GModPatchTool/refs/heads/files/",
	"https://solsticegamestudios.com/gmodpatchtool/",
];

// Patch files
const BINARY_SERVER_ROOTS: [&str; 2] = [
	"https://media.githubusercontent.com/media/solsticegamestudios/GModPatchTool/refs/heads/files/",
	"https://solsticegamestudios.com/gmodpatchtool/",
];

const BLANK_FILE_HASH: &str = "null";
const MAX_DOWNLOAD_SIZE: u64 = 1024 * 1024 * 1024; // 1 GiB compressed
const MAX_PATCHED_FILE_SIZE: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB uncompressed
const LARGE_FILE_THRESHOLD: u64 = 32 * 1024 * 1024; // 32 MiB
const MAX_CONCURRENT_DOWNLOADS: usize = 8;
const MAX_RETRIES_PER_SERVER: u8 = 3;
const HTTP_CONNECT_TIMEOUT: time::Duration = time::Duration::from_secs(10);
const HTTP_READ_TIMEOUT: time::Duration = time::Duration::from_secs(15);
const DOWNLOAD_FILE_TIMEOUT: time::Duration = time::Duration::from_secs(600);
const ROSETTA_LIB_TIMEOUT: time::Duration = time::Duration::from_secs(90);

// Steam EAppState bitmask flags
const APP_STATE_FULLY_INSTALLED: u32 = 0x0004;
const APP_STATE_BLOCKING_MASK: u32 = 0x0001 // Uninstalled
	| 0x0002 // UpdateRequired
	| 0x0010 // Locked
	| 0x0020 // FilesMissing
	| 0x0080 // FilesCorrupt
	| 0x0100 // UpdateRunning
	| 0x0200 // UpdatePaused
	| 0x0400 // UpdateStarted
	| 0x0800 // Uninstalling
	| 0x1000 // BackupRunning
	| 0x10000 // Reconfiguring
	| 0x20000 // Validating
	| 0x40000 // AddingFiles
	| 0x80000 // Preallocating
	| 0x100000 // Downloading
	| 0x200000 // Staging
	| 0x400000 // Committing
	| 0x800000; // UpdateStopping

// Spinner: a 2x4 Braille well that fills bottom-up with uniform 1-row block drops
const SPINNER_FRAMES: &[&str] = &[
	"⠄", "⡀", "⡠", "⣀", "⣂", "⣄", "⣔",
	"⣤", "⣥", "⣦", "⣮", "⣶", "⣶", "\u{2800}", "⣶",
];
const SPINNER_TICK: time::Duration = time::Duration::from_millis(100);

// GMod Blue, the most used blue in GMod's menu (garrysmod/html/css/menu)
const GMOD_BLUE: (u8, u8, u8) = (0x23, 0x87, 0xED);
const SKY_BLUE: (u8, u8, u8) = (0x00, 0xB4, 0xFF);
const BAR_GRADIENT: [(u8, u8, u8); 4] = [GMOD_BLUE, SKY_BLUE, (0xBF, 0xF0, 0xFF), SKY_BLUE];

use crate::*;

use clap::Parser;
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};
use qbsdiff::Bspatch;
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time;
use sysinfo::{ProcessRefreshKind, RefreshKind, System, UpdateKind};
use thiserror::Error;
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::error;
use tracing_subscriber::filter::EnvFilter;

use super::vdf;

#[cfg(windows)]
use is_elevated::is_elevated;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

// Live progress UI for CLI mode; bars register here so output suspends them cleanly
static UI: OnceLock<MultiProgress> = OnceLock::new();

static TRUECOLOR: LazyLock<bool> = LazyLock::new(|| {
	cfg!(windows)
		|| std::env::var("COLORTERM")
			.is_ok_and(|value| value == "truecolor" || value == "24bit")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
	Info,
	Success,
	Warning,
	Error,
	Accent,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
	pub level: LogLevel,
	pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
	Starting,
	CheckingSteam,
	CheckingFiles,
	Downloading,
	Patching,
	Permissions,
	RosettaPrewarm,
	CleaningCache,
	Done,
	Failed,
	Cancelled,
}

impl Phase {
	pub fn label(self) -> &'static str {
		match self {
			Self::Starting => "Запуск...",
			Self::CheckingSteam => "Проверка Steam",
			Self::CheckingFiles => "Проверка файлов",
			Self::Downloading => "Скачивание",
			Self::Patching => "Патчинг",
			Self::Permissions => "Права доступа",
			Self::RosettaPrewarm => "Прогрев Rosetta 2",
			Self::CleaningCache => "Очистка кэша",
			Self::Done => "Готово",
			Self::Failed => "Ошибка",
			Self::Cancelled => "Отменено",
		}
	}
}

#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
	pub label: String,
	pub done_items: usize,
	pub total_items: usize,
	pub bytes_done: u64,
	pub bytes_total: u64,
	pub bytes_per_sec: f64,
}

impl ProgressSnapshot {
	pub fn fraction(&self) -> f32 {
		if self.bytes_total > 0 {
			(self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0) as f32
		} else if self.total_items > 0 {
			(self.done_items as f64 / self.total_items as f64).clamp(0.0, 1.0) as f32
		} else {
			0.0
		}
	}

	pub fn detail_line(&self) -> String {
		if self.bytes_total > 0 {
			let done_mib = self.bytes_done as f64 / (1024.0 * 1024.0);
			let total_mib = self.bytes_total as f64 / (1024.0 * 1024.0);
			let speed_mib = self.bytes_per_sec / (1024.0 * 1024.0);
			format!(
				"{}/{} файлов · {done_mib:.1} / {total_mib:.1} МиБ ({speed_mib:.1} МиБ/с)",
				self.done_items, self.total_items
			)
		} else {
			format!("{}/{} файлов", self.done_items, self.total_items)
		}
	}
}

#[derive(Debug, Clone)]
pub enum GuiEvent {
	Log(LogEntry),
	Phase(Phase),
	Progress(ProgressSnapshot),
	GmodPath(PathBuf),
	CachePath(PathBuf),
	Finished(Result<(), String>),
}

#[derive(Clone)]
struct Reporter {
	gui_tx: Option<mpsc::UnboundedSender<GuiEvent>>,
	interactive_cli: bool,
	json_events: bool,
}

impl Reporter {
	fn cli(interactive_cli: bool) -> Self {
		Self {
			gui_tx: None,
			interactive_cli,
			json_events: false,
		}
	}

	fn json() -> Self {
		Self {
			gui_tx: None,
			interactive_cli: false,
			json_events: true,
		}
	}

	fn gui(tx: mpsc::UnboundedSender<GuiEvent>) -> Self {
		Self {
			gui_tx: Some(tx),
			interactive_cli: false,
			json_events: false,
		}
	}

	fn emit_json(&self, value: serde_json::Value) {
		let mut stdout = io::stdout().lock();
		if let Ok(line) = serde_json::to_string(&value) {
			let _ = stdout.write_all(line.as_bytes());
			let _ = stdout.write_all(b"\n");
			let _ = stdout.flush();
		}
	}

	fn is_interactive_cli(&self) -> bool {
		self.gui_tx.is_none() && !self.json_events && self.interactive_cli
	}

	fn log(&self, level: LogLevel, text: impl Into<String>) {
		let text = text.into();
		if let Some(tx) = &self.gui_tx {
			let _ = tx.send(GuiEvent::Log(LogEntry { level, text }));
			return;
		}
		if self.json_events {
			let lvl = match level {
				LogLevel::Info => "info",
				LogLevel::Success => "success",
				LogLevel::Warning => "warning",
				LogLevel::Error => "error",
				LogLevel::Accent => "accent",
			};
			self.emit_json(serde_json::json!({
				"type": "log",
				"level": lvl,
				"text": text,
			}));
			return;
		}

		let color = if self.interactive_cli {
			match level {
				LogLevel::Info => None,
				LogLevel::Success => Some("green"),
				LogLevel::Warning => Some("yellow"),
				LogLevel::Error => Some("red"),
				LogLevel::Accent => Some(if *TRUECOLOR { "blue" } else { "cyan" }),
			}
		} else {
			None
		};

		write_cli_line(&text, true, color);
	}

	fn phase(&self, phase: Phase) {
		if let Some(tx) = &self.gui_tx {
			let _ = tx.send(GuiEvent::Phase(phase));
		} else if self.json_events {
			self.emit_json(serde_json::json!({
				"type": "phase",
				"phase": format!("{phase:?}"),
				"label": phase.label(),
			}));
		}
	}

	fn progress(&self, snapshot: ProgressSnapshot) {
		if let Some(tx) = &self.gui_tx {
			let _ = tx.send(GuiEvent::Progress(snapshot));
		} else if self.json_events {
			self.emit_json(serde_json::json!({
				"type": "progress",
				"label": snapshot.label,
				"done": snapshot.done_items,
				"total": snapshot.total_items,
				"bytes_done": snapshot.bytes_done,
				"bytes_total": snapshot.bytes_total,
				"bps": snapshot.bytes_per_sec,
			}));
		}
	}

	fn set_gmod_path(&self, path: &Path) {
		if let Some(tx) = &self.gui_tx {
			let _ = tx.send(GuiEvent::GmodPath(path.to_path_buf()));
		} else if self.json_events {
			self.emit_json(serde_json::json!({
				"type": "gmod_path",
				"path": path.to_string_lossy(),
			}));
		}
	}

	fn set_cache_path(&self, path: &Path) {
		if let Some(tx) = &self.gui_tx {
			let _ = tx.send(GuiEvent::CachePath(path.to_path_buf()));
		} else if self.json_events {
			self.emit_json(serde_json::json!({
				"type": "cache_path",
				"path": path.to_string_lossy(),
			}));
		}
	}

	fn emit_summary(&self, pending: usize, total: usize, branch: &str) {
		if self.json_events {
			self.emit_json(serde_json::json!({
				"type": "summary",
				"pending": pending,
				"total": total,
				"branch": branch,
			}));
		}
	}

	fn color_label(&self, label: &str, color: &str) -> String {
		if self.is_interactive_cli()
			&& let Some(code) = ansi_color(color)
		{
			format!("{code}{label}\x1B[0m")
		} else {
			label.to_owned()
		}
	}
}

fn ansi_color(color: &str) -> Option<&'static str> {
	match color {
		"red" => Some("\x1B[1;31m"),
		"green" => Some("\x1B[1;32m"),
		"yellow" => Some("\x1B[1;33m"),
		"magenta" => Some("\x1B[1;35m"),
		"cyan" => Some("\x1B[1;36m"),
		"blue" => Some(if *TRUECOLOR {
			"\x1B[1;38;2;35;135;237m"
		} else {
			"\x1B[1;36m"
		}),
		_ => None,
	}
}

fn write_cli_line(output: &str, newline: bool, color: Option<&str>) {
	let write_now = || {
		let mut stdout = io::stdout().lock();
		let applied_color = color.and_then(ansi_color);
		if let Some(code) = applied_color {
			let _ = stdout.write_all(code.as_bytes());
		}
		let _ = stdout.write_all(output.as_bytes());
		if newline {
			let _ = stdout.write_all(b"\n");
		}
		if applied_color.is_some() {
			let _ = stdout.write_all(b"\x1B[0m");
		}
		let _ = stdout.flush();
	};

	if let Some(ui) = UI.get() {
		ui.suspend(write_now);
	} else {
		write_now();
	}
}

/// Tracing writer that routes through `UI.suspend` and silently ignores `BrokenPipe`.
struct SuspendedStdout;

impl Write for SuspendedStdout {
	fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
		let res = if let Some(ui) = UI.get() {
			ui.suspend(|| io::stdout().write(buf))
		} else {
			io::stdout().write(buf)
		};
		match res {
			Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(buf.len()),
			other => other,
		}
	}

	fn flush(&mut self) -> io::Result<()> {
		match io::stdout().flush() {
			Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
			other => other,
		}
	}
}

fn write_color(w: &mut dyn fmt::Write, (r, g, b): (u8, u8, u8)) -> fmt::Result {
	if *TRUECOLOR {
		write!(w, "\x1B[38;2;{r};{g};{b}m")
	} else {
		let level = |c: u8| (c as u16 * 5 + 127) / 255;
		write!(w, "\x1B[38;5;{}m", 16 + 36 * level(r) + 6 * level(g) + level(b))
	}
}

fn gradient_bar(state: &ProgressState, w: &mut dyn fmt::Write) {
	const WIDTH: usize = 25;
	let filled = (state.fraction() * WIDTH as f32) as usize;
	let offset = state.elapsed().as_secs_f32() * 0.6;

	for i in 0..WIDTH {
		if i < filled {
			let pos = (i as f32 / WIDTH as f32 - offset).rem_euclid(1.0) * BAR_GRADIENT.len() as f32;
			let from = BAR_GRADIENT[pos as usize % BAR_GRADIENT.len()];
			let to = BAR_GRADIENT[(pos as usize + 1) % BAR_GRADIENT.len()];
			let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * pos.fract()) as u8;
			let _ = write_color(w, (mix(from.0, to.0), mix(from.1, to.1), mix(from.2, to.2)));
			let _ = w.write_char(if i + 1 == filled && filled < WIDTH { '>' } else { '#' });
		} else {
			let _ = write_color(w, (0x5A, 0x5A, 0x5A));
			let _ = w.write_char('-');
		}
	}

	let _ = w.write_str("\x1B[0m");
}

fn spinner_style(text: &str) -> ProgressStyle {
	let mut template = String::from("\n");
	let _ = write_color(&mut template, SKY_BLUE);
	template.push_str("{spinner}\x1B[0m ");
	template.push_str(text);

	ProgressStyle::with_template(&template)
		.unwrap_or_else(|_| ProgressStyle::default_bar())
		.tick_strings(SPINNER_FRAMES)
		.with_key("gradient", gradient_bar)
}

#[derive(Parser, Debug, Clone, Default)]
#[command(version)]
pub struct Args {
	/// Launch Garry's Mod after successfully patching
	#[arg(short, long)]
	pub launch_gmod: bool,

	/// Skip "Press Enter to exit..." on tool exit
	#[arg(short, long)]
	pub skip_exit_prompt: bool,

	/// Force a specific Steam install path (NOT a Steam library path)
	#[arg(long)]
	pub steam_path: Option<PathBuf>,

	/// Don't apply SourceScheme (VGUI Theme) changes
	#[arg(long)]
	pub no_sourcescheme: bool,

	/// Skip deleting ChromiumCache/ChromiumCacheMultirun/chromium.log from the GarrysMod directory
	#[arg(long)]
	pub skip_clear_chromiumcache: bool,

	/// Skip pre-warming Rosetta translations of patched libraries on Apple Silicon
	#[cfg(target_os = "macos")]
	#[arg(long)]
	pub skip_rosetta_prewarm: bool,

	/// Force redownload all patch files from scratch and clear the GModPatchTool cache directory on exit
	#[arg(long)]
	pub disable_cache: bool,

	/// Don't use the OS proxy configuration for HTTP requests
	#[arg(long)]
	pub no_system_proxy: bool,

	/// Apply patches even if Garry's Mod is currently running (may cause issues!)
	#[arg(long)]
	pub ignore_gmod_running: bool,

	/// Allow running the tool as root/admin (NOT RECOMMENDED!!!)
	#[arg(long)]
	pub run_as_root_with_security_risk: bool,

	/// Only check installation and manifest status without downloading or modifying files
	#[arg(long)]
	pub check_only: bool,

	/// Emit newline-delimited JSON progress events on stdout (used by native macOS UI)
	#[arg(long, hide = true)]
	pub json_events: bool,
}

#[derive(Debug, Error)]
pub enum AlmightyError {
	#[error("HTTP Error: {0}")]
	Http(#[from] reqwest::Error),
	#[error("Remote Version parsing error: {0}")]
	Parse(#[from] std::num::ParseIntError),
	#[error("Cancelled by user.")]
	Cancelled,
	#[error("{0}")]
	Generic(String),
}

// Lightweight SteamID64 parsing (replaces git-pinned `steamid` crate)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedSteamId {
	steamid64: u64,
	account_id: u32,
	universe: u8,
	account_type: u8,
}

impl ParsedSteamId {
	fn parse(raw: &str) -> Option<Self> {
		let steamid64 = raw.trim().parse::<u64>().ok()?;
		let account_id = (steamid64 & 0xFFFF_FFFF) as u32;
		let account_type = ((steamid64 >> 52) & 0xF) as u8;
		let universe = ((steamid64 >> 56) & 0xFF) as u8;
		if account_id == 0 || universe == 0 || account_type != 1 {
			return None;
		}
		Some(Self {
			steamid64,
			account_id,
			universe,
			account_type,
		})
	}

	fn steam3id(self) -> String {
		format!("[U:{}:{}]", self.universe, self.account_id)
	}
}

// VDF structs
#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamUser {
	#[serde(alias = "accountname")]
	account_name: String,
	#[serde(alias = "personaname", default)]
	persona_name: String,
	#[serde(alias = "mostrecent", default)]
	most_recent: bool,
	#[serde(alias = "timestamp", default)]
	timestamp: u64,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamLibraryFolder {
	#[serde(alias = "path")]
	path: String,
	#[serde(alias = "apps")]
	apps: Option<SteamLibraryFolderApps>,
}

#[derive(Deserialize, Debug)]
#[serde(untagged)]
enum SteamLibraryFolderEntry {
	Folder(SteamLibraryFolder),
	Other(serde::de::IgnoredAny),
}

#[derive(Deserialize, Debug)]
struct SteamLibraryFolderApps {
	#[serde(rename = "4000")]
	gmod: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamAppManifest {
	#[serde(alias = "stateflags")]
	state_flags: u32,
	#[serde(alias = "installdir")]
	install_dir: String,
	#[serde(alias = "bytestodownload", default)]
	bytes_to_download: u64,
	#[serde(alias = "bytesdownloaded", default)]
	bytes_downloaded: u64,
	#[serde(alias = "bytestostage", default)]
	bytes_to_stage: u64,
	#[serde(alias = "bytesstaged", default)]
	bytes_staged: u64,
	#[serde(alias = "scheduledautoupdate", default)]
	scheduled_auto_update: u64,
	#[serde(alias = "fullvalidatebeforenextupdate", default)]
	full_validate_before_next_update: Option<bool>,
	#[serde(alias = "userconfig", default)]
	user_config: Option<SteamAppConfig>,
	#[serde(alias = "mountedconfig", default)]
	mounted_config: Option<SteamAppConfig>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "PascalCase")]
struct SteamAppConfig {
	#[serde(alias = "betakey")]
	beta_key: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamConfig {
	#[serde(alias = "software")]
	software: SteamConfigSoftware,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamConfigSoftware {
	#[serde(alias = "valve")]
	valve: SteamConfigValve,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamConfigValve {
	#[serde(alias = "steam")]
	steam: SteamConfigSteam,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamConfigSteam {
	#[serde(alias = "compattoolmapping")]
	compat_tool_mapping: Option<SteamConfigCompatToolMappingApps>,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Debug)]
struct SteamConfigCompatToolMappingApps {
	#[serde(rename = "4000")]
	gmod: Option<SteamCompatToolMapping>,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamCompatToolMapping {
	#[serde(alias = "name")]
	name: String,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamUserLocalConfig {
	#[serde(alias = "software")]
	software: SteamUserLocalConfigSoftware,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamUserLocalConfigSoftware {
	#[serde(alias = "valve")]
	valve: SteamUserLocalConfigValve,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamUserLocalConfigValve {
	#[serde(alias = "steam")]
	steam: SteamUserLocalConfigSteam,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamUserLocalConfigSteam {
	#[serde(alias = "apps")]
	apps: SteamUserLocalConfigApps,
}

#[derive(Deserialize, Debug)]
struct SteamUserLocalConfigApps {
	#[serde(rename = "4000")]
	gmod: Option<SteamUserLocalConfigApp>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct SteamUserLocalConfigApp {
	#[serde(alias = "launchoptions")]
	launch_options: Option<String>,
}

// OS advisory file lock (automatically released by the kernel even on SIGKILL)
struct InstanceLock {
	file: File,
	#[allow(dead_code)]
	path: PathBuf,
}

impl InstanceLock {
	fn acquire(cache_root: &Path) -> Result<Self, AlmightyError> {
		let lock_dir = cache_root.join("GModPatchTool");
		fs::create_dir_all(&lock_dir)
			.map_err(|e| AlmightyError::Generic(format!("Failed to create lock directory: {e}")))?;
		let lock_path = lock_dir.join("gmodpatchtool.lock");
		let mut file = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(&lock_path)
			.map_err(|e| AlmightyError::Generic(format!("Failed to open lockfile: {e}")))?;

		match file.try_lock() {
			Ok(()) => {
				let _ = file.set_len(0);
				let _ = write!(file, "{}", std::process::id());
				let _ = file.flush();
				Ok(Self {
					file,
					path: lock_path,
				})
			},
			Err(fs::TryLockError::WouldBlock) => {
				let mut existing = String::new();
				let _ = file.read_to_string(&mut existing);
				let pid_hint = existing.trim();
				if pid_hint.is_empty() {
					Err(AlmightyError::Generic(
						"Another instance of GModPatchTool is already running.".to_string(),
					))
				} else {
					Err(AlmightyError::Generic(format!(
						"Another instance of GModPatchTool is already running (PID {pid_hint})."
					)))
				}
			},
			Err(fs::TryLockError::Error(error)) => Err(AlmightyError::Generic(format!(
				"Failed to lock gmodpatchtool.lock: {error}"
			))),
		}
	}
}

impl Drop for InstanceLock {
	fn drop(&mut self) {
		let _ = self.file.unlock();
	}
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), AlmightyError> {
	if cancel.load(Ordering::Relaxed) {
		Err(AlmightyError::Cancelled)
	} else {
		Ok(())
	}
}

fn error_chain(error: &dyn std::error::Error) -> String {
	let mut message = error.to_string();
	let mut source = error.source();

	while let Some(cause) = source {
		message.push_str(&format!(": {cause}"));
		source = cause.source();
	}

	message
}

fn build_http_client(no_system_proxy: bool) -> Result<Client, AlmightyError> {
	let mut builder = Client::builder()
		.https_only(true)
		.connect_timeout(HTTP_CONNECT_TIMEOUT)
		.read_timeout(HTTP_READ_TIMEOUT)
		.pool_max_idle_per_host(MAX_CONCURRENT_DOWNLOADS)
		.user_agent(format!(
			"GModPatchTool/{} ({}; {})",
			env!("CARGO_PKG_VERSION_MAJOR"),
			std::env::consts::OS,
			std::env::consts::ARCH
		));

	if no_system_proxy {
		builder = builder.no_proxy();
	}

	builder.build().map_err(AlmightyError::Http)
}

/// Encodes each path segment per RFC 3986 while preserving `/` separators.
/// Important on macOS where paths contain spaces and parentheses (e.g. `gmod Helper (GPU)`).
fn encode_url_path(path: &str) -> String {
	let mut out = String::with_capacity(path.len() + 16);
	for (idx, segment) in path.split('/').enumerate() {
		if idx > 0 {
			out.push('/');
		}
		for byte in segment.bytes() {
			if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
				out.push(byte as char);
			} else {
				use fmt::Write as _;
				let _ = write!(out, "%{byte:02X}");
			}
		}
	}
	out
}

fn is_retryable_status(status: StatusCode) -> bool {
	matches!(
		status,
		StatusCode::REQUEST_TIMEOUT
			| StatusCode::TOO_MANY_REQUESTS
			| StatusCode::INTERNAL_SERVER_ERROR
			| StatusCode::BAD_GATEWAY
			| StatusCode::SERVICE_UNAVAILABLE
			| StatusCode::GATEWAY_TIMEOUT
	)
}

fn retry_delay(try_count: u8, retry_after_header: Option<&reqwest::header::HeaderValue>) -> time::Duration {
	if let Some(secs) = retry_after_header
		.and_then(|v| v.to_str().ok())
		.and_then(|s| s.trim().parse::<u64>().ok())
	{
		return time::Duration::from_secs(secs.min(10));
	}
	// 250ms, 500ms, 1000ms + small deterministic spread
	let base_ms = 250_u64 << try_count.min(3);
	let jitter_ms = (std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.subsec_millis() as u64)
		.unwrap_or(0))
		% 150;
	time::Duration::from_millis(base_ms + jitter_ms)
}

fn retry_label(reporter: &Reporter, servers: &[&str], server_id: usize) -> String {
	if server_id < servers.len() {
		reporter.color_label("Retrying", "yellow")
	} else {
		reporter.color_label("Failed to Download", "red")
	}
}

async fn cancellable_sleep(duration: time::Duration, cancel: &AtomicBool) {
	let deadline = Instant::now() + duration;
	while !cancel.load(Ordering::Relaxed) {
		let now = Instant::now();
		if now >= deadline {
			break;
		}
		let step = (deadline - now).min(time::Duration::from_millis(50));
		tokio::time::sleep(step).await;
	}
}

/// Fetches a 200 OK response while advancing `server_id` and `try_count` by mutable reference
/// so callers never reset back to a failed server after a mid-body stream error.
async fn fetch_response_with_retry(
	client: &Client,
	reporter: &Reporter,
	servers: &[&str],
	filename: &str,
	server_id: &mut usize,
	try_count: &mut u8,
	cancel: &AtomicBool,
) -> Option<Response> {
	let encoded = encode_url_path(filename);

	while *server_id < servers.len() {
		if cancel.load(Ordering::Relaxed) {
			return None;
		}

		let url = format!("{}{encoded}", servers[*server_id]);
		match client.get(&url).send().await {
			Ok(response) => {
				let status = response.status();
				if status == StatusCode::OK {
					return Some(response);
				}

				if is_retryable_status(status) && *try_count + 1 < MAX_RETRIES_PER_SERVER {
					let delay = retry_delay(*try_count, response.headers().get(reqwest::header::RETRY_AFTER));
					*try_count += 1;
					reporter.log(
						LogLevel::Warning,
						format!(
							"\t{}: {filename} | HTTP {} (retry in {}ms)",
							retry_label(reporter, servers, *server_id),
							status.as_u16(),
							delay.as_millis()
						),
					);
					cancellable_sleep(delay, cancel).await;
				} else {
					*server_id += 1;
					*try_count = 0;
					reporter.log(
						if *server_id < servers.len() {
							LogLevel::Warning
						} else {
							LogLevel::Error
						},
						format!(
							"\t{}: {filename} | Bad HTTP Status Code: {}",
							retry_label(reporter, servers, *server_id),
							status.as_u16()
						),
					);
				}
			},
			Err(error) => {
				let error = error.without_url();
				*try_count += 1;
				let should_backoff = *try_count < MAX_RETRIES_PER_SERVER;
				if !should_backoff {
					*server_id += 1;
					*try_count = 0;
				}
				reporter.log(
					if *server_id < servers.len() {
						LogLevel::Warning
					} else {
						LogLevel::Error
					},
					format!(
						"\t{}: {filename} | HTTP Error: {}",
						retry_label(reporter, servers, *server_id),
						error_chain(&error)
					),
				);
				if should_backoff && !cancel.load(Ordering::Relaxed) {
					cancellable_sleep(retry_delay(*try_count, None), cancel).await;
				}
			},
		}
	}

	None
}

async fn get_http_response_text(
	client: &Client,
	reporter: &Reporter,
	servers: &[&str],
	filename: &str,
	cancel: &AtomicBool,
) -> Option<String> {
	let mut server_id = 0_usize;
	let mut try_count = 0_u8;

	while server_id < servers.len() {
		let response =
			fetch_response_with_retry(client, reporter, servers, filename, &mut server_id, &mut try_count, cancel)
				.await?;
		match response.text().await {
			Ok(text) if !text.trim().is_empty() => return Some(text),
			Ok(_) => {
				try_count += 1;
				let should_backoff = try_count < MAX_RETRIES_PER_SERVER;
				if !should_backoff {
					server_id += 1;
					try_count = 0;
				}
				reporter.log(
					if server_id < servers.len() {
						LogLevel::Warning
					} else {
						LogLevel::Error
					},
					format!(
						"\t{}: {filename} | Empty HTTP response body",
						retry_label(reporter, servers, server_id)
					),
				);
				if should_backoff && !cancel.load(Ordering::Relaxed) {
					cancellable_sleep(retry_delay(try_count, None), cancel).await;
				}
			},
			Err(error) => {
				try_count += 1;
				let should_backoff = try_count < MAX_RETRIES_PER_SERVER;
				if !should_backoff {
					server_id += 1;
					try_count = 0;
				}
				reporter.log(
					if server_id < servers.len() {
						LogLevel::Warning
					} else {
						LogLevel::Error
					},
					format!(
						"\t{}: {filename} | HTTP Text Error: {}",
						retry_label(reporter, servers, server_id),
						error_chain(&error)
					),
				);
				if should_backoff && !cancel.load(Ordering::Relaxed) {
					cancellable_sleep(retry_delay(try_count, None), cancel).await;
				}
			},
		}
	}

	None
}

async fn get_http_response_json<T>(
	client: &Client,
	reporter: &Reporter,
	servers: &[&str],
	filename: &str,
	cancel: &AtomicBool,
) -> Option<T>
where
	T: serde::de::DeserializeOwned,
{
	let mut server_id = 0_usize;
	let mut try_count = 0_u8;

	while server_id < servers.len() {
		let response =
			fetch_response_with_retry(client, reporter, servers, filename, &mut server_id, &mut try_count, cancel)
				.await?;
		match response.json::<T>().await {
			Ok(parsed) => return Some(parsed),
			Err(error) => {
				try_count += 1;
				let should_backoff = try_count < MAX_RETRIES_PER_SERVER;
				if !should_backoff {
					server_id += 1;
					try_count = 0;
				}
				reporter.log(
					if server_id < servers.len() {
						LogLevel::Warning
					} else {
						LogLevel::Error
					},
					format!(
						"\t{}: {filename} | HTTP JSON Error: {}",
						retry_label(reporter, servers, server_id),
						error_chain(&error)
					),
				);
				if should_backoff && !cancel.load(Ordering::Relaxed) {
					cancellable_sleep(retry_delay(try_count, None), cancel).await;
				}
			},
		}
	}

	None
}

struct DownloadTracker {
	bar: ProgressBar,
	bytes_done: AtomicU64,
	bytes_total: AtomicU64,
	items_done: AtomicU64,
	items_total: usize,
	started: Instant,
	reporter: Reporter,
	last_emit_ms: AtomicU64,
}

impl DownloadTracker {
	fn new(bar: ProgressBar, items_total: usize, reporter: Reporter) -> Self {
		Self {
			bar,
			bytes_done: AtomicU64::new(0),
			bytes_total: AtomicU64::new(0),
			items_done: AtomicU64::new(0),
			items_total,
			started: Instant::now(),
			reporter,
			last_emit_ms: AtomicU64::new(0),
		}
	}

	fn add_total(&self, bytes: u64) {
		let total = self.bytes_total.fetch_add(bytes, Ordering::Relaxed) + bytes;
		self.bar.set_length(total);
		self.emit(false);
	}

	fn add_progress(&self, bytes: u64) {
		let done = self.bytes_done.fetch_add(bytes, Ordering::Relaxed) + bytes;
		self.bar.set_position(done);
		self.emit(false);
	}

	fn rollback(&self, bytes: u64) {
		if bytes == 0 {
			return;
		}
		let mut current = self.bytes_done.load(Ordering::Relaxed);
		loop {
			let next = current.saturating_sub(bytes);
			match self
				.bytes_done
				.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
			{
				Ok(_) => {
					self.bar.set_position(next);
					break;
				},
				Err(actual) => current = actual,
			}
		}
		self.emit(true);
	}

	fn mark_item_done(&self) {
		let done = self.items_done.fetch_add(1, Ordering::Relaxed) + 1;
		self.bar.set_message(format!("{done}/{}", self.items_total));
		self.emit(true);
	}

	fn emit(&self, force: bool) {
		let elapsed_ms = self.started.elapsed().as_millis() as u64;
		if !force {
			let last = self.last_emit_ms.load(Ordering::Relaxed);
			if elapsed_ms.saturating_sub(last) < 60 {
				return;
			}
			let _ = self
				.last_emit_ms
				.compare_exchange(last, elapsed_ms, Ordering::Relaxed, Ordering::Relaxed);
		} else {
			self.last_emit_ms.store(elapsed_ms, Ordering::Relaxed);
		}

		let done = self.bytes_done.load(Ordering::Relaxed);
		let total = self.bytes_total.load(Ordering::Relaxed);
		let secs = self.started.elapsed().as_secs_f64().max(0.001);
		self.reporter.progress(ProgressSnapshot {
			label: "Скачивание патчей".to_string(),
			done_items: self.items_done.load(Ordering::Relaxed) as usize,
			total_items: self.items_total,
			bytes_done: done,
			bytes_total: total,
			bytes_per_sec: done as f64 / secs,
		});
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum IntegrityStatus {
	NeedDelete = 0,
	NeedOriginal = 1,
	NeedWipeFix = 2,
	NeedFix = 3,
	Fixed = 4,
}

fn validate_manifest_entry<'a>(
	filename: &str,
	hashes: &'a IndexMap<String, String>,
) -> Result<(&'a str, &'a str, Option<&'a str>), String> {
	let original = hashes
		.get("original")
		.map(String::as_str)
		.ok_or_else(|| format!("Manifest entry '{filename}' is missing 'original' hash"))?;
	let fixed = hashes
		.get("fixed")
		.map(String::as_str)
		.ok_or_else(|| format!("Manifest entry '{filename}' is missing 'fixed' hash"))?;
	let patch = if fixed != BLANK_FILE_HASH {
		Some(
			hashes
				.get("patch")
				.map(String::as_str)
				.ok_or_else(|| format!("Manifest entry '{filename}' is missing 'patch' hash"))?,
		)
	} else {
		None
	};
	Ok((original, fixed, patch))
}

fn determine_file_integrity_status(
	gmod_path: &Path,
	filename: &str,
	hashes: &IndexMap<String, String>,
) -> Result<IntegrityStatus, String> {
	let (original_hash, fixed_hash, _) = validate_manifest_entry(filename, hashes)?;
	let file_parts: Vec<&str> = filename.split('/').collect();
	let candidate = extend_pathbuf_and_return(gmod_path.to_path_buf(), &file_parts);

	let file_hash = match target_within_root(gmod_path, &candidate) {
		Ok(safe_path) if safe_path.exists() => get_file_hash(&safe_path)?,
		Ok(_) => BLANK_FILE_HASH.to_string(),
		Err(error) => return Err(error.to_string()),
	};

	if file_hash == fixed_hash {
		Ok(IntegrityStatus::Fixed)
	} else if fixed_hash == BLANK_FILE_HASH {
		Ok(IntegrityStatus::NeedDelete)
	} else if original_hash == BLANK_FILE_HASH {
		Ok(IntegrityStatus::NeedWipeFix)
	} else if file_hash == original_hash {
		Ok(IntegrityStatus::NeedFix)
	} else {
		Ok(IntegrityStatus::NeedOriginal)
	}
}

/// Streams a downloaded file directly to a temporary file, optionally decompresses `.zst`
/// off the async runtime with a size cap, verifies BLAKE3, and atomically renames into cache.
#[allow(clippy::too_many_arguments)]
async fn download_file_to_cache(
	client: Client,
	reporter: Reporter,
	slots: Arc<Semaphore>,
	tracker: Arc<DownloadTracker>,
	servers: Vec<&'static str>,
	cache_dir: PathBuf,
	filename: String,
	target_hash: String,
	cancel: Arc<AtomicBool>,
) -> Result<(), ()> {
	check_cancelled(&cancel).map_err(|_| ())?;

	let is_zst = filename.ends_with(".zst");
	let filename_no_zst = filename.strip_suffix(".zst").unwrap_or(&filename);
	let file_parts: Vec<&str> = filename_no_zst.split('/').collect();
	let cache_candidate = extend_pathbuf_and_return(cache_dir.clone(), &file_parts);
	let cache_file_path = match target_within_root(&cache_dir, &cache_candidate) {
		Ok(safe) => safe,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | Unsafe cache path: {error}",
					reporter.color_label("Failed to Download", "red")
				),
			);
			return Err(());
		},
	};

	// Fast path: check existing cache off the Tokio worker pool
	if cache_file_path.exists() {
		let check_path = cache_file_path.clone();
		let expected = target_hash.clone();
		let cache_hit = tokio::task::spawn_blocking(move || {
			get_file_hash(&check_path).is_ok_and(|hash| hash == expected)
		})
		.await
		.unwrap_or(false);

		if cache_hit {
			reporter.log(
				LogLevel::Success,
				format!(
					"\t{} (из кэша): {filename}",
					reporter.color_label("Downloaded", "green")
				),
			);
			tracker.mark_item_done();
			return Ok(());
		}
	}

	// Hold the concurrency permit for the ENTIRE download + decompress + verify cycle
	let _permit = slots.acquire().await.map_err(|_| ())?;
	check_cancelled(&cancel).map_err(|_| ())?;

	let cache_parent = match cache_file_path.parent() {
		Some(dir) => dir.to_path_buf(),
		None => {
			reporter.log(LogLevel::Error, format!("\tInvalid cache path: {filename}"));
			return Err(());
		},
	};

	let mut server_id = 0_usize;
	let mut try_count = 0_u8;
	let mut length_counted = false;

	reporter.log(LogLevel::Info, format!("\tDownloading: {filename} ..."));

	while server_id < servers.len() {
		if cancel.load(Ordering::Relaxed) {
			return Err(());
		}

		let response = match fetch_response_with_retry(
			&client,
			&reporter,
			&servers,
			&filename,
			&mut server_id,
			&mut try_count,
			&cancel,
		)
		.await
		{
			Some(resp) => resp,
			None => break,
		};

		if !length_counted {
			if let Some(len) = response.content_length()
				&& len <= MAX_DOWNLOAD_SIZE
			{
				tracker.add_total(len);
			}
			length_counted = true;
		}

		let parent_for_tmp = cache_parent.clone();
		let mut temp_download = match tokio::task::spawn_blocking(move || {
			TempFile::new_in(&parent_for_tmp, if is_zst { "zst" } else { "dl" })
		})
		.await
		{
			Ok(Ok(tmp)) => tmp,
			Ok(Err(error)) => {
				reporter.log(
					LogLevel::Error,
					format!(
						"\t{}: {filename} | Temp file error: {error}",
						reporter.color_label("Failed to Download", "red")
					),
				);
				return Err(());
			},
			Err(_) => return Err(()),
		};

		let mut attempt_bytes = 0_u64;
		let mut direct_hasher = (!is_zst).then(blake3::Hasher::new);

		let stream_result = tokio::time::timeout(DOWNLOAD_FILE_TIMEOUT, async {
			let mut response = response;
			let mut writer = BufWriter::with_capacity(HASH_BUF_SIZE, temp_download.file_mut());

			loop {
				if cancel.load(Ordering::Relaxed) {
					return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
				}
				match response.chunk().await {
					Ok(Some(chunk)) => {
						let chunk_len = chunk.len() as u64;
						if attempt_bytes.saturating_add(chunk_len) > MAX_DOWNLOAD_SIZE {
							return Err(io::Error::new(
								io::ErrorKind::InvalidData,
								"Download exceeds size limit",
							));
						}
						writer.write_all(&chunk)?;
						if let Some(hasher) = &mut direct_hasher {
							hasher.update(&chunk);
						}
						attempt_bytes += chunk_len;
						tracker.add_progress(chunk_len);
					},
					Ok(None) => break,
					Err(error) => {
						return Err(io::Error::other(error_chain(&error)));
					},
				}
			}

			writer.flush()?;
			Ok::<(), io::Error>(())
		})
		.await;

		let download_err = match stream_result {
			Ok(Ok(())) if attempt_bytes == 0 => {
				Some("Server returned an empty file".to_string())
			},
			Ok(Ok(())) => None,
			Ok(Err(err)) => Some(err.to_string()),
			Err(_) => Some("Download timed out".to_string()),
		};

		if let Some(err_msg) = download_err {
			tracker.rollback(attempt_bytes);
			drop(temp_download);
			if cancel.load(Ordering::Relaxed) {
				return Err(());
			}
			try_count += 1;
			let should_backoff = try_count < MAX_RETRIES_PER_SERVER;
			if !should_backoff {
				server_id += 1;
				try_count = 0;
			}
			reporter.log(
				if server_id < servers.len() {
					LogLevel::Warning
				} else {
					LogLevel::Error
				},
				format!(
					"\t{}: {filename} | HTTP Bytes Error: {err_msg}",
					retry_label(&reporter, &servers, server_id)
				),
			);
			if should_backoff {
				cancellable_sleep(retry_delay(try_count, None), &cancel).await;
			}
			continue;
		}

		let expected_hash = target_hash.clone();
		let final_path = cache_file_path.clone();
		let parent_for_out = cache_parent.clone();

		let persist_result = tokio::task::spawn_blocking(move || -> Result<(), String> {
			if is_zst {
				// Flush downloaded compressed file and reopen for streaming decode with size cap
				let src_path = temp_download.path.clone();
				temp_download
					.file_mut()
					.sync_all()
					.map_err(|e| format!("Sync error: {e}"))?;
				let src_file = File::open(&src_path).map_err(|e| format!("Reopen error: {e}"))?;
				let mut decoder = zstd::stream::Decoder::new(src_file)
					.map_err(|e| format!("Zstd init error: {e}"))?
					.take(MAX_PATCHED_FILE_SIZE + 1);

				let mut temp_out =
					TempFile::new_in(&parent_for_out, "dec").map_err(|e| format!("Temp error: {e}"))?;
				let (hash, decoded_len) = {
					let buffered = BufWriter::with_capacity(HASH_BUF_SIZE, temp_out.file_mut());
					let mut hashing = HashingWriter::new(buffered);
					let copied = io::copy(&mut decoder, &mut hashing)
						.map_err(|e| format!("Decompress error: {e}"))?;
					if copied > MAX_PATCHED_FILE_SIZE {
						return Err("Decompressed file exceeds size limit".to_string());
					}
					let (mut buffered, hash, len) = hashing.into_parts();
					buffered.flush().map_err(|e| format!("Flush error: {e}"))?;
					(hash, len)
				};

				if decoded_len == 0 || hash != expected_hash {
					return Err("Checksum mismatch".to_string());
				}

				temp_out
					.sync_and_persist(&final_path)
					.map_err(|e| format!("Persist error: {e}"))?;
				Ok(())
			} else {
				let actual_hash = direct_hasher
					.map(|h| h.finalize().to_hex().to_string())
					.unwrap_or_default();
				if actual_hash != expected_hash {
					return Err("Checksum mismatch".to_string());
				}
				temp_download
					.sync_and_persist(&final_path)
					.map_err(|e| format!("Persist error: {e}"))?;
				Ok(())
			}
		})
		.await;

		match persist_result {
			Ok(Ok(())) => {
				let size_mib = attempt_bytes as f64 / (1024.0 * 1024.0);
				reporter.log(
					LogLevel::Success,
					format!(
						"\t{} [{size_mib:.2} MiB]: {filename}",
						reporter.color_label("Downloaded", "green")
					),
				);
				tracker.mark_item_done();
				return Ok(());
			},
			Ok(Err(error)) => {
				tracker.rollback(attempt_bytes);
				try_count += 1;
				let should_backoff = try_count < MAX_RETRIES_PER_SERVER;
				if !should_backoff {
					server_id += 1;
					try_count = 0;
				}
				reporter.log(
					if server_id < servers.len() {
						LogLevel::Warning
					} else {
						LogLevel::Error
					},
					format!(
						"\t{}: {filename} | {error}",
						retry_label(&reporter, &servers, server_id)
					),
				);
				if should_backoff && !cancel.load(Ordering::Relaxed) {
					cancellable_sleep(retry_delay(try_count, None), &cancel).await;
				}
			},
			Err(_) => return Err(()),
		}
	}

	Err(())
}

#[cfg(target_os = "macos")]
fn clear_quarantine_xattr(path: &Path) {
	use std::ffi::CString;
	use std::os::unix::ffi::OsStrExt;

	unsafe extern "C" {
		fn removexattr(
			path: *const std::ffi::c_char,
			name: *const std::ffi::c_char,
			options: std::ffi::c_int,
		) -> std::ffi::c_int;
	}

	if let (Ok(c_path), Ok(c_attr)) = (
		CString::new(path.as_os_str().as_bytes()),
		CString::new("com.apple.quarantine"),
	) {
		unsafe {
			let _ = removexattr(c_path.as_ptr(), c_attr.as_ptr(), 0);
		}
	}
}

#[cfg(target_os = "macos")]
fn is_mach_o_file(path: &Path) -> bool {
	let Ok(mut file) = File::open(path) else {
		return false;
	};
	let mut header = [0u8; 8];
	if file.read_exact(&mut header).is_err() {
		return false;
	}
	let magic = [header[0], header[1], header[2], header[3]];
	if matches!(
		magic,
		[0xCF, 0xFA, 0xED, 0xFE]
			| [0xCE, 0xFA, 0xED, 0xFE]
			| [0xFE, 0xED, 0xFA, 0xCF]
			| [0xFE, 0xED, 0xFA, 0xCE]
	) {
		return true;
	}
	// Reject Java .class files which share 0xCAFEBABE (major version >= 45)
	if matches!(magic, [0xCA, 0xFE, 0xBA, 0xBE] | [0xCA, 0xFE, 0xBA, 0xBF]) {
		let nfat = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
		return (1..=20).contains(&nfat);
	}
	if matches!(magic, [0xBE, 0xBA, 0xFE, 0xCA] | [0xBF, 0xBA, 0xFE, 0xCA]) {
		let nfat = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
		return (1..=20).contains(&nfat);
	}
	false
}

#[cfg(target_os = "macos")]
fn ensure_valid_macos_signature(reporter: &Reporter, filename: &str, path: &Path) {
	if !is_mach_o_file(path) {
		return;
	}

	let verify = std::process::Command::new("/usr/bin/codesign")
		.args(["--verify", "--quiet"])
		.arg(path)
		.status();

	if verify.is_ok_and(|s| s.success()) {
		return;
	}

	// Preserve existing entitlements (e.g. JIT / unsigned-executable-memory for CEF Helper processes)
	let resign = std::process::Command::new("/usr/bin/codesign")
		.args([
			"--force",
			"--sign",
			"-",
			"--preserve-metadata=entitlements",
		])
		.arg(path)
		.output();

	match resign {
		Ok(out) if out.status.success() => {
			reporter.log(
				LogLevel::Info,
				format!("\tRe-signed Mach-O (ad-hoc): {filename}"),
			);
		},
		Ok(out) => {
			reporter.log(
				LogLevel::Warning,
				format!(
					"\tcodesign warning for {filename}: {}",
					String::from_utf8_lossy(&out.stderr).trim()
				),
			);
		},
		Err(err) => {
			reporter.log(
				LogLevel::Warning,
				format!("\tcodesign failed to start for {filename}: {err}"),
			);
		},
	}
}

/// Applies a single patch atomically: never modifies `gmod_file_path` until the full output
/// is generated into a temp file in the same directory and its BLAKE3 matches `hashes["fixed"]`.
#[allow(clippy::too_many_arguments)]
fn patch_file(
	reporter: &Reporter,
	integrity_status_strings: &HashMap<IntegrityStatus, &str>,
	gmod_path: &Path,
	platform_masked: &str,
	gmod_branch: &str,
	cache_dir: &Path,
	filename: &str,
	integrity_status: IntegrityStatus,
	hashes: &IndexMap<String, String>,
) -> IntegrityStatus {
	let Ok((original_hash, fixed_hash, _)) = validate_manifest_entry(filename, hashes) else {
		reporter.log(
			LogLevel::Error,
			format!(
				"\t{}: {filename} | Invalid manifest entry",
				reporter.color_label("Failed to Patch", "red")
			),
		);
		return integrity_status;
	};

	let mark_executable = hashes.get("executable").is_some_and(|v| v == "true");
	let status_label = integrity_status_strings
		.get(&integrity_status)
		.copied()
		.unwrap_or("Unknown");
	let gmod_file_parts: Vec<&str> = filename.split('/').collect();
	let gmod_candidate = extend_pathbuf_and_return(gmod_path.to_path_buf(), &gmod_file_parts);

	let gmod_file_path = match target_within_root(gmod_path, &gmod_candidate) {
		Ok(path) => path,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | {status_label}: {error}",
					reporter.color_label("Failed to Patch", "red")
				),
			);
			return integrity_status;
		},
	};

	reporter.log(LogLevel::Info, format!("\tPatching: {filename} ..."));

	if integrity_status == IntegrityStatus::NeedDelete {
		match fs::remove_file(&gmod_file_path) {
			Ok(()) => {},
			Err(err) if err.kind() == io::ErrorKind::NotFound => {},
			Err(delete_error) => {
				if delete_error.kind() == io::ErrorKind::PermissionDenied {
					if let Err(truncate_error) = File::create(&gmod_file_path) {
						reporter.log(
							LogLevel::Error,
							format!(
								"\t{}: {filename} | {status_label}:\n\tDelete: {delete_error}\n\tTruncate: {truncate_error}",
								reporter.color_label("Failed to Patch", "red")
							),
						);
						return integrity_status;
					}
					reporter.log(
						LogLevel::Warning,
						format!("\tTruncated (could not delete): {filename}"),
					);
				} else {
					reporter.log(
						LogLevel::Error,
						format!(
							"\t{}: {filename} | {status_label}: {delete_error}",
							reporter.color_label("Failed to Patch", "red")
						),
					);
					return integrity_status;
				}
			},
		}

		reporter.log(
			LogLevel::Success,
			format!("\t{}: {filename}", reporter.color_label("Patched", "green")),
		);
		return IntegrityStatus::Fixed;
	}

	// Load source bytes WITHOUT touching gmod_file_path yet
	let original_bytes: Vec<u8> = match integrity_status {
		IntegrityStatus::NeedWipeFix => Vec::new(),
		IntegrityStatus::NeedOriginal => {
			let original_rel = format!("originals/{platform_masked}/{gmod_branch}/{filename}");
			let parts: Vec<&str> = original_rel.split('/').collect();
			let cache_orig = match resolved_within_root(
				cache_dir,
				&extend_pathbuf_and_return(cache_dir.to_path_buf(), &parts),
			) {
				Ok(p) => p,
				Err(error) => {
					reporter.log(
						LogLevel::Error,
						format!(
							"\t{}: {filename} | {status_label} / Step 1: {error}",
							reporter.color_label("Failed to Patch", "red")
						),
					);
					return integrity_status;
				},
			};
			let data = match fs::read(&cache_orig) {
				Ok(d) => d,
				Err(error) => {
					reporter.log(
						LogLevel::Error,
						format!(
							"\t{}: {filename} | {status_label} / Step 2: {error}",
							reporter.color_label("Failed to Patch", "red")
						),
					);
					return integrity_status;
				},
			};
			if blake3::hash(&data).to_hex().as_str() != original_hash {
				reporter.log(
					LogLevel::Error,
					format!(
						"\t{}: {filename} | {status_label} / Step 3: Cached original checksum mismatch",
						reporter.color_label("Failed to Patch", "red")
					),
				);
				return integrity_status;
			}
			data
		},
		IntegrityStatus::NeedFix => match fs::read(&gmod_file_path) {
			Ok(d) => d,
			Err(error) => {
				reporter.log(
					LogLevel::Error,
					format!(
						"\t{}: {filename} | {status_label} / Step 1: {error}",
						reporter.color_label("Failed to Patch", "red")
					),
				);
				return integrity_status;
			},
		},
		IntegrityStatus::Fixed => return IntegrityStatus::Fixed,
		IntegrityStatus::NeedDelete => unreachable!(),
	};

	let patch_rel = format!("patches/{platform_masked}/{gmod_branch}/{filename}.bsdiff");
	let patch_parts: Vec<&str> = patch_rel.split('/').collect();
	let patch_path = match resolved_within_root(
		cache_dir,
		&extend_pathbuf_and_return(cache_dir.to_path_buf(), &patch_parts),
	) {
		Ok(p) => p,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | {status_label} / Step 4: {error}",
					reporter.color_label("Failed to Patch", "red")
				),
			);
			return integrity_status;
		},
	};

	let patch_bytes = match fs::read(&patch_path) {
		Ok(d) => d,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | {status_label} / Step 5: {error}",
					reporter.color_label("Failed to Patch", "red")
				),
			);
			return integrity_status;
		},
	};

	let patcher = match Bspatch::new(&patch_bytes) {
		Ok(p) => p,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | {status_label} / Step 6: {error}",
					reporter.color_label("Failed to Patch", "red")
				),
			);
			return integrity_status;
		},
	};

	if patcher.hint_target_size() > MAX_PATCHED_FILE_SIZE {
		reporter.log(
			LogLevel::Error,
			format!(
				"\t{}: {filename} | {status_label} / Step 6b: Patch target size exceeds safety limit",
				reporter.color_label("Failed to Patch", "red")
			),
		);
		return integrity_status;
	}

	let Some(parent_dir) = gmod_file_path.parent() else {
		reporter.log(
			LogLevel::Error,
			format!(
				"\t{}: {filename} | Target has no parent directory",
				reporter.color_label("Failed to Patch", "red")
			),
		);
		return integrity_status;
	};

	#[cfg(unix)]
	let existing_mode = fs::metadata(&gmod_file_path)
		.ok()
		.map(|m| m.permissions().mode());

	let mut temp_out = match TempFile::new_in(parent_dir, "patch") {
		Ok(t) => t,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | {status_label} / Step 7: {error}",
					reporter.color_label("Failed to Patch", "red")
				),
			);
			return integrity_status;
		},
	};

	// Stream bspatch output directly into TempFile while computing BLAKE3 (avoids holding output in RAM)
	let apply_result = {
		let buffered = BufWriter::with_capacity(HASH_BUF_SIZE, temp_out.file_mut());
		let mut hashing = HashingWriter::new(buffered);
		match patcher.apply(&original_bytes, &mut hashing) {
			Ok(_) => {
				let (mut buffered, hash, _) = hashing.into_parts();
				buffered.flush().map(|()| hash)
			},
			Err(e) => Err(e),
		}
	};

	drop(patch_bytes);
	drop(original_bytes);

	let actual_hash = match apply_result {
		Ok(h) => h,
		Err(error) => {
			reporter.log(
				LogLevel::Error,
				format!(
					"\t{}: {filename} | {status_label} / Step 8: {error}",
					reporter.color_label("Failed to Patch", "red")
				),
			);
			return integrity_status;
		},
	};

	if actual_hash != fixed_hash {
		reporter.log(
			LogLevel::Error,
			format!(
				"\t{}: {filename} | {status_label} / Step 9: Checksum mismatch",
				reporter.color_label("Failed to Patch", "red")
			),
		);
		return integrity_status;
	}

	#[cfg(unix)]
	{
		let base_mode = existing_mode.unwrap_or(0o644);
		let target_mode = if mark_executable {
			with_executable_bits(base_mode)
		} else {
			base_mode
		};
		if let Err(err) = temp_out.set_mode(target_mode) {
			reporter.log(
				LogLevel::Warning,
				format!("\tCould not preserve mode {target_mode:o} for {filename}: {err}"),
			);
		}
	}

	if let Err(error) = temp_out.sync_and_persist(&gmod_file_path) {
		reporter.log(
			LogLevel::Error,
			format!(
				"\t{}: {filename} | {status_label} / Step 10: {error}",
				reporter.color_label("Failed to Patch", "red")
			),
		);
		return integrity_status;
	}

	#[cfg(target_os = "macos")]
	{
		clear_quarantine_xattr(&gmod_file_path);
		if mark_executable {
			ensure_valid_macos_signature(reporter, filename, &gmod_file_path);
		}
	}

	reporter.log(
		LogLevel::Success,
		format!("\t{}: {filename}", reporter.color_label("Patched", "green")),
	);
	IntegrityStatus::Fixed
}

#[cfg(unix)]
#[link(name = "c")]
unsafe extern "C" {
	safe fn geteuid() -> u32;
}

/// Removes top-level/nested `"WebStorage" { ... }` sections from `localconfig.vdf`
/// to avoid stack overflows in recursive VDF parsing (`vdf-rs#54`).
/// Uses a single-pass tokenizer respecting quoted strings, escapes inside quotes only, and `//` comments.
fn strip_localconfig_webstorage(localconfig: String) -> String {
	let bytes = localconfig.as_bytes();
	let mut i = 0_usize;
	let mut remove_ranges: Vec<(usize, usize)> = Vec::new();

	while i < bytes.len() {
		// Skip whitespace
		while i < bytes.len() && bytes[i].is_ascii_whitespace() {
			i += 1;
		}
		if i >= bytes.len() {
			break;
		}

		// Skip // line comments
		if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
			while i < bytes.len() && bytes[i] != b'\n' {
				i += 1;
			}
			continue;
		}

		// Match quoted key token
		if bytes[i] == b'"' {
			let key_start = i + 1;
			i += 1;
			let mut escaped = false;
			while i < bytes.len() {
				if escaped {
					escaped = false;
				} else if bytes[i] == b'\\' {
					escaped = true;
				} else if bytes[i] == b'"' {
					break;
				}
				i += 1;
			}
			let key_end = i;
			if i < bytes.len() {
				i += 1; // closing quote
			}

			let key = &localconfig[key_start..key_end];
			if key.eq_ignore_ascii_case("WebStorage") {
				// Look ahead across whitespace and comments for '{'
				let mut j = i;
				loop {
					while j < bytes.len() && bytes[j].is_ascii_whitespace() {
						j += 1;
					}
					if j + 1 < bytes.len() && bytes[j] == b'/' && bytes[j + 1] == b'/' {
						while j < bytes.len() && bytes[j] != b'\n' {
							j += 1;
						}
					} else {
						break;
					}
				}

				if j < bytes.len() && bytes[j] == b'{' {
					let body_start = j + 1;
					let mut k = body_start;
					let mut depth = 1_usize;
					let mut in_str = false;
					let mut esc = false;

					while k < bytes.len() && depth > 0 {
						if in_str {
							if esc {
								esc = false;
							} else if bytes[k] == b'\\' {
								esc = true;
							} else if bytes[k] == b'"' {
								in_str = false;
							}
							k += 1;
						} else if bytes[k] == b'/' && k + 1 < bytes.len() && bytes[k + 1] == b'/' {
							while k < bytes.len() && bytes[k] != b'\n' {
								k += 1;
							}
						} else if bytes[k] == b'"' {
							in_str = true;
							k += 1;
						} else if bytes[k] == b'{' {
							depth += 1;
							k += 1;
						} else if bytes[k] == b'}' {
							depth -= 1;
							if depth == 0 {
								remove_ranges.push((body_start, k));
								i = k + 1;
								break;
							}
							k += 1;
						} else {
							k += 1;
						}
					}
					if depth == 0 {
						continue;
					}
				}
			}
			continue;
		}

		i += 1;
	}

	if remove_ranges.is_empty() {
		return localconfig;
	}

	let mut out = String::with_capacity(localconfig.len());
	let mut cursor = 0_usize;
	for (start, end) in remove_ranges {
		out.push_str(&localconfig[cursor..start]);
		cursor = end;
	}
	out.push_str(&localconfig[cursor..]);
	out
}

fn is_gmod_process_name(name: &str) -> bool {
	let lower = name.to_ascii_lowercase();
	matches!(lower.as_str(), "gmod" | "gmod.exe" | "hl2_osx")
		|| lower.starts_with("gmod helper")
}

fn find_running_gmod_process(sys: &mut System, gmod_path: Option<&Path>) -> Option<String> {
	sys.refresh_processes_specifics(
		sysinfo::ProcessesToUpdate::All,
		true,
		ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
	);

	for process in sys.processes().values() {
		let name = process.name().to_string_lossy();
		if is_gmod_process_name(&name) {
			return Some(name.into_owned());
		}
		if let Some(root) = gmod_path
			&& let Some(exe) = process.exe()
			&& exe.starts_with(root)
		{
			return Some(exe.to_string_lossy().into_owned());
		}
	}

	None
}

fn is_gmod_state_ready(
	state_flags: u32,
	scheduled_auto_update: u64,
	full_validate_before_next_update: bool,
	bytes_downloaded: u64,
	bytes_to_download: u64,
	bytes_staged: u64,
	bytes_to_stage: u64,
) -> bool {
	let state_ok = (state_flags & APP_STATE_FULLY_INSTALLED) != 0
		&& (state_flags & APP_STATE_BLOCKING_MASK) == 0;
	state_ok
		&& scheduled_auto_update == 0
		&& !full_validate_before_next_update
		&& bytes_downloaded == bytes_to_download
		&& bytes_staged == bytes_to_stage
}

fn pick_steam_user(loginusers: &HashMap<&str, SteamUser>) -> Option<(String, SteamUser)> {
	let mut best: Option<(String, bool, u64, String, String)> = None;

	for (steam_id_64, user) in loginusers {
		let take = match &best {
			None => true,
			Some((_, best_recent, best_ts, _, _)) => {
				if user.most_recent != *best_recent {
					user.most_recent
				} else {
					user.timestamp > *best_ts
				}
			},
		};
		if take {
			best = Some((
				(*steam_id_64).to_string(),
				user.most_recent,
				user.timestamp,
				user.account_name.clone(),
				user.persona_name.clone(),
			));
		}
	}

	best.map(|(id, most_recent, timestamp, account_name, persona_name)| {
		(
			id,
			SteamUser {
				account_name,
				persona_name,
				most_recent,
				timestamp,
			},
		)
	})
}

async fn read_vdf_lossy(path: &Path) -> io::Result<String> {
	let bytes = tokio::fs::read(path).await?;
	Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(target_os = "macos")]
fn binary_has_x86_64_slice(path: &Path) -> bool {
	const CPU_TYPE_X86_64: u32 = 0x0100_0007;

	let Ok(mut file) = File::open(path) else {
		return false;
	};
	let mut header = [0u8; 8];
	if file.read_exact(&mut header).is_err() {
		return false;
	}
	let magic = [header[0], header[1], header[2], header[3]];
	match magic {
		// MH_MAGIC_64 (little-endian)
		[0xCF, 0xFA, 0xED, 0xFE] => {
			u32::from_le_bytes([header[4], header[5], header[6], header[7]]) == CPU_TYPE_X86_64
		},
		// MH_CIGAM_64 (big-endian)
		[0xFE, 0xED, 0xFA, 0xCF] => {
			u32::from_be_bytes([header[4], header[5], header[6], header[7]]) == CPU_TYPE_X86_64
		},
		// Fat Mach-O 32-bit / 64-bit (big-endian)
		[0xCA, 0xFE, 0xBA, 0xBE] | [0xCA, 0xFE, 0xBA, 0xBF] => {
			let nfat = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
			if nfat == 0 || nfat > 20 {
				return false;
			}
			let entry_size = if magic[3] == 0xBF { 32_usize } else { 20_usize };
			let mut entry = vec![0u8; entry_size];
			for _ in 0..nfat {
				if file.read_exact(&mut entry).is_err() {
					return false;
				}
				if u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]) == CPU_TYPE_X86_64 {
					return true;
				}
			}
			false
		},
		// Fat Mach-O 32-bit / 64-bit (little-endian)
		[0xBE, 0xBA, 0xFE, 0xCA] | [0xBF, 0xBA, 0xFE, 0xCA] => {
			let nfat = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
			if nfat == 0 || nfat > 20 {
				return false;
			}
			let entry_size = if magic[0] == 0xBF { 32_usize } else { 20_usize };
			let mut entry = vec![0u8; entry_size];
			for _ in 0..nfat {
				if file.read_exact(&mut entry).is_err() {
					return false;
				}
				if u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]) == CPU_TYPE_X86_64 {
					return true;
				}
			}
			false
		},
		_ => false,
	}
}

#[cfg(target_os = "macos")]
async fn is_rosetta_available() -> bool {
	let mut cmd = tokio::process::Command::new("/usr/bin/arch");
	cmd.args(["-x86_64", "/usr/bin/true"])
		.stdout(std::process::Stdio::null())
		.stderr(std::process::Stdio::null())
		.kill_on_drop(true);
	tokio::time::timeout(time::Duration::from_secs(5), cmd.status())
		.await
		.is_ok_and(|res| res.is_ok_and(|s| s.success()))
}

async fn main_script_internal(
	reporter: Reporter,
	args: Args,
	cancel: Arc<AtomicBool>,
) -> Result<(), AlmightyError> {
	let now = Instant::now();
	let mut sys = System::new_with_specifics(
		RefreshKind::nothing().with_processes(
			ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
		),
	);

	reporter.phase(Phase::Starting);

	// Resolve OS cache directory
	let os_cache_dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
	let _ = fs::create_dir_all(&os_cache_dir);

	// Acquire kernel-backed advisory lock (automatically released even on SIGKILL)
	let _instance_lock = InstanceLock::acquire(&os_cache_dir)?;

	// Build a single shared HTTP client (reuses HTTP/2 connections, TLS sessions, and macOS proxy lookup)
	let http_client = build_http_client(args.no_system_proxy)?;

	// Local & remote version check
	let local_version: u32 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0);

	reporter.log(LogLevel::Info, "Getting remote version...");
	let remote_version = get_http_response_text(
		&http_client,
		&reporter,
		&TEXT_SERVER_ROOTS,
		"version.txt",
		&cancel,
	)
	.await;
	check_cancelled(&cancel)?;

	let Some(remote_version_raw) = remote_version else {
		return Err(AlmightyError::Generic(
			"Couldn't get remote version. Please check your internet connection!".to_string(),
		));
	};
	let remote_version: u32 = remote_version_raw.trim().parse()?;

	if local_version >= remote_version {
		reporter.log(
			LogLevel::Success,
			format!(
				"You are running the latest version of GModPatchTool [Local: {local_version} / Remote: {remote_version}]!\n"
			),
		);
	} else {
		reporter.log(
			LogLevel::Warning,
			format!(
				"Note: Upstream reports a newer version [Local: {local_version} / Remote: {remote_version}]:\n\thttps://github.com/solsticegamestudios/GModPatchTool/releases\n"
			),
		);
	}

	// Refuse running as root/admin unless explicitly overridden
	#[cfg(windows)]
	let root = is_elevated();
	#[cfg(unix)]
	let root = geteuid() == 0;

	if root {
		if args.run_as_root_with_security_risk {
			reporter.log(
				LogLevel::Warning,
				"WARNING: Running GModPatchTool as root/admin privileges is not recommended.",
			);
		} else {
			let elevated_msg = format!(
				"You are running GModPatchTool as root/with admin privileges{}. This may cause issues and is not typically necessary.\n\nIF YOU KNOW WHAT YOU'RE DOING, you can allow this with --run-as-root-with-security-risk. Aborting...",
				if cfg!(windows) {
					" (is User Account Control turned off?)"
				} else {
					""
				}
			);
			return Err(AlmightyError::Generic(elevated_msg));
		}
	}

	// Early check: abort if GMod (or hl2_osx / gmod Helper) is currently running
	if !args.ignore_gmod_running
		&& let Some(proc_name) = find_running_gmod_process(&mut sys, None)
	{
		return Err(AlmightyError::Generic(format!(
			"Garry's Mod appears to be running ({proc_name}). Please close it before running this tool."
		)));
	}

	// Concise macOS runtime note (no blocking 10-second sleep)
	#[cfg(target_os = "macos")]
	{
		let arch = std::env::consts::ARCH;
		let note = if arch == "aarch64" {
			"macOS (Apple Silicon): Garry's Mod x86-64 runs under Rosetta 2.\n"
		} else {
			"macOS (Intel): targeting x86-64 branch.\n"
		};
		reporter.log(LogLevel::Info, note);
	}

	// Find Steam installation
	reporter.phase(Phase::CheckingSteam);
	let mut steam_path = None;
	if let Some(steam_path_arg) = args.steam_path {
		match path_to_canonical_pathbuf(&steam_path_arg, true) {
			Ok(path) => steam_path = Some(path),
			Err(error) => {
				return Err(AlmightyError::Generic(format!(
					"Please check the --steam-path argument is pointing to a valid path:\n\t{error}"
				)));
			},
		}
	} else {
		#[cfg(windows)]
		{
			if let Ok(steam_reg_key) = windows_registry::CURRENT_USER.open("Software\\Valve\\Steam")
				&& let Ok(steam_reg_path) = steam_reg_key.get_string("SteamPath")
			{
				steam_path = path_to_canonical_pathbuf(steam_reg_path, true).ok();
			}
		}

		#[cfg(target_os = "macos")]
		{
			if let Some(mut steam_data_path) = dirs::data_dir() {
				steam_data_path.push("Steam");
				steam_path = path_to_canonical_pathbuf(steam_data_path, true).ok();
			}
		}

		#[cfg(not(any(windows, target_os = "macos")))]
		{
			if let Some(home_dir) = dirs::home_dir() {
				let possible_steam_paths = vec![
					extend_pathbuf_and_return(home_dir.clone(), &["snap", "steam", "common", ".local", "share", "Steam"]),
					extend_pathbuf_and_return(home_dir.clone(), &["snap", "steam", "common", ".steam", "steam"]),
					extend_pathbuf_and_return(home_dir.clone(), &[".var", "app", "com.valvesoftware.Steam", ".local", "share", "Steam"]),
					extend_pathbuf_and_return(home_dir.clone(), &[".var", "app", "com.valvesoftware.Steam", ".steam", "steam"]),
					extend_pathbuf_and_return(home_dir, &[".steam", "steam"]),
				];
				let mut valid_steam_paths = Vec::new();
				for pathbuf in possible_steam_paths {
					if let Ok(pathbuf) = path_to_canonical_pathbuf(pathbuf, true)
						&& !valid_steam_paths.contains(&pathbuf)
					{
						valid_steam_paths.push(pathbuf);
					}
				}
				if let Some(steam_xdg_path) = dirs::data_dir()
					&& let Ok(pathbuf) =
						path_to_canonical_pathbuf(extend_pathbuf_and_return(steam_xdg_path, &["Steam"]), true)
					&& !valid_steam_paths.contains(&pathbuf)
				{
					valid_steam_paths.push(pathbuf);
				}
				if valid_steam_paths.len() > 1 {
					let list = valid_steam_paths
						.iter()
						.map(|p| format!("\n\t- {}", p.display()))
						.collect::<String>();
					reporter.log(
						LogLevel::Warning,
						format!("Warning: Multiple Steam installations detected:{list}"),
					);
				}
				steam_path = valid_steam_paths.into_iter().next();
			}
		}
	}

	let Some(steam_path) = steam_path else {
		return Err(AlmightyError::Generic(
			"Couldn't find Steam. If it's installed, try using the --steam-path argument to force a specific path."
				.to_string(),
		));
	};
	reporter.log(
		LogLevel::Info,
		format!("Steam Path: {}\n", steam_path.display()),
	);

	// Parse loginusers.vdf
	let steam_loginusers_path = extend_pathbuf_and_return(steam_path.clone(), &["config", "loginusers.vdf"]);
	let steam_loginusers_str = read_vdf_lossy(&steam_loginusers_path).await.map_err(|_| {
		AlmightyError::Generic(
			"Couldn't find Steam loginusers.vdf. Have you ever launched/signed in to Steam?"
				.to_string(),
		)
	})?;
	let loginusers: HashMap<&str, SteamUser> = vdf::from_str(&steam_loginusers_str).map_err(|error| {
		AlmightyError::Generic(format!(
			"Couldn't parse Steam loginusers.vdf. Is the file corrupt?\n\t{error}"
		))
	})?;

	let Some((steam_id_64_str, selected_user)) = pick_steam_user(&loginusers) else {
		return Err(AlmightyError::Generic(
			"Couldn't find Steam User. Have you ever launched/signed in to Steam?".to_string(),
		));
	};
	let Some(steam_id) = ParsedSteamId::parse(&steam_id_64_str) else {
		return Err(AlmightyError::Generic(
			"Couldn't parse SteamID64 in loginusers.vdf. Is the file corrupt?".to_string(),
		));
	};
	let display_name = if selected_user.persona_name.is_empty() {
		&selected_user.account_name
	} else {
		&selected_user.persona_name
	};
	reporter.log(
		LogLevel::Info,
		format!(
			"Steam User: {display_name} ({} / {})\n",
			steam_id.steamid64,
			steam_id.steam3id()
		),
	);

	// Find libraryfolders.vdf (case-insensitive fallbacks, lossy UTF-8 decoding)
	let mut libraryfolders_str = None;
	for segments in [
		&["config", "libraryfolders.vdf"][..],
		&["steamapps", "libraryfolders.vdf"][..],
		&["SteamApps", "libraryfolders.vdf"][..],
	] {
		let candidate = extend_pathbuf_and_return(steam_path.clone(), segments);
		if let Ok(content) = read_vdf_lossy(&candidate).await {
			libraryfolders_str = Some(content);
			break;
		}
	}
	let Some(libraryfolders_str) = libraryfolders_str else {
		return Err(AlmightyError::Generic(
			"Couldn't find Steam libraryfolders.vdf. Have you ever launched/signed in to Steam?"
				.to_string(),
		));
	};
	let libraryfolders: IndexMap<&str, SteamLibraryFolderEntry> =
		vdf::from_str(&libraryfolders_str).map_err(|error| {
			AlmightyError::Generic(format!(
				"Couldn't parse Steam libraryfolders.vdf. Is the file corrupt?\n\t{error}"
			))
		})?;

	let mut steam_libraries: Vec<SteamLibraryFolder> = libraryfolders
		.into_values()
		.filter_map(|entry| match entry {
			SteamLibraryFolderEntry::Folder(folder) => Some(folder),
			SteamLibraryFolderEntry::Other(_) => None,
		})
		.collect();

	// Libraries Steam explicitly lists GMod in go first
	steam_libraries.sort_by_key(|lib| lib.apps.as_ref().is_none_or(|apps| apps.gmod.is_none()));

	let mut gmod_steam_library_path = None;
	let mut gmod_manifest = None;
	let mut gmod_manifest_errors = Vec::new();

	for steam_library in steam_libraries {
		let Ok(lib_path) = path_to_canonical_pathbuf(steam_library.path, true) else {
			continue;
		};
		for steamapps_name in ["steamapps", "SteamApps"] {
			let manifest_path =
				extend_pathbuf_and_return(lib_path.clone(), &[steamapps_name, "appmanifest_4000.acf"]);
			if let Ok(content) = read_vdf_lossy(&manifest_path).await {
				match vdf::from_str::<SteamAppManifest>(&content) {
					Ok(manifest) => {
						gmod_steam_library_path = Some(lib_path);
						gmod_manifest = Some(manifest);
						break;
					},
					Err(error) => {
						gmod_manifest_errors.push((manifest_path, error));
					},
				}
			}
		}
		if gmod_manifest.is_some() {
			break;
		}
	}

	let (Some(gmod_steam_library_path), Some(gmod_manifest)) =
		(gmod_steam_library_path, gmod_manifest)
	else {
		if gmod_manifest_errors.is_empty() {
			return Err(AlmightyError::Generic(
				"Couldn't find GMod's appmanifest_4000.acf. Is Garry's Mod installed?".to_string(),
			));
		}
		let details = gmod_manifest_errors
			.iter()
			.map(|(path, err)| format!("{}\n\t{err}", path.display()))
			.collect::<Vec<_>>()
			.join("\n\t");
		return Err(AlmightyError::Generic(format!(
			"Couldn't parse GMod's appmanifest_4000.acf. Is the file corrupt?\n\t{details}"
		)));
	};

	for (path, _) in gmod_manifest_errors {
		reporter.log(
			LogLevel::Warning,
			format!(
				"WARNING: Skipped a corrupt appmanifest_4000.acf (old install leftover?):\n\t{}\n",
				path.display()
			),
		);
	}

	reporter.log(
		LogLevel::Info,
		format!("GMod Steam Library: {}\n", gmod_steam_library_path.display()),
	);

	let full_validate = gmod_manifest.full_validate_before_next_update.unwrap_or(false);
	reporter.log(
		LogLevel::Info,
		format!(
			"GMod App State: {} | {} | {full_validate} | {}/{} | {}/{}\n",
			gmod_manifest.state_flags,
			gmod_manifest.scheduled_auto_update,
			gmod_manifest.bytes_downloaded,
			gmod_manifest.bytes_to_download,
			gmod_manifest.bytes_staged,
			gmod_manifest.bytes_to_stage,
		),
	);

	if !is_gmod_state_ready(
		gmod_manifest.state_flags,
		gmod_manifest.scheduled_auto_update,
		full_validate,
		gmod_manifest.bytes_downloaded,
		gmod_manifest.bytes_to_download,
		gmod_manifest.bytes_staged,
		gmod_manifest.bytes_to_stage,
	) {
		return Err(AlmightyError::Generic(
			"Garry's Mod is Not Ready. Check Steam > Downloads and make sure it is fully installed and up to date. If that doesn't work, try launching the game, closing it, then running the tool again."
				.to_string(),
		));
	}

	// Prefer MountedConfig.BetaKey, fallback to UserConfig.BetaKey, default to public
	let gmod_branch = gmod_manifest
		.mounted_config
		.and_then(|c| c.beta_key)
		.or_else(|| gmod_manifest.user_config.and_then(|c| c.beta_key))
		.filter(|s| !s.is_empty())
		.unwrap_or_else(|| "public".to_string());

	if !is_safe_segment(&gmod_branch) {
		return Err(AlmightyError::Generic(format!(
			"Invalid beta branch name in appmanifest_4000.acf: {gmod_branch:?}"
		)));
	}

	reporter.log(LogLevel::Info, format!("GMod Beta Branch: {gmod_branch}\n"));

	let gmod_path_config = gmod_manifest.install_dir;
	let mut gmod_path = path_to_canonical_pathbuf(
		extend_pathbuf_and_return(
			gmod_steam_library_path.clone(),
			&["steamapps", "common", &gmod_path_config],
		),
		true,
	);
	if gmod_path.is_err() {
		gmod_path = path_to_canonical_pathbuf(
			extend_pathbuf_and_return(
				gmod_steam_library_path,
				&["SteamApps", "common", &gmod_path_config],
			),
			true,
		);
	}
	let Ok(gmod_path) = gmod_path else {
		return Err(AlmightyError::Generic(
			"Couldn't find Garry's Mod directory. Is Garry's Mod installed?".to_string(),
		));
	};
	reporter.set_gmod_path(&gmod_path);
	reporter.log(
		LogLevel::Info,
		format!("GMod Path: {}\n", gmod_path.display()),
	);

	// Re-check running processes now that we know the exact GMod installation directory
	if !args.ignore_gmod_running
		&& let Some(proc_name) = find_running_gmod_process(&mut sys, Some(&gmod_path))
	{
		return Err(AlmightyError::Generic(format!(
			"Garry's Mod appears to be running ({proc_name}). Please close it before running this tool."
		)));
	}

	// Abort if running as root and GMod dir isn't owned by root (or metadata cannot be read)
	#[cfg(unix)]
	if root {
		match tokio::fs::metadata(&gmod_path).await {
			Ok(meta) if meta.uid() != 0 => {
				return Err(AlmightyError::Generic(
					"You are running GModPatchTool as root, but the Garry's Mod directory isn't owned by root. Either fix your permissions or don't run as root! Aborting..."
						.to_string(),
				));
			},
			Err(err) => {
				return Err(AlmightyError::Generic(format!(
					"Failed to inspect ownership of Garry's Mod directory while running as root: {err}"
				)));
			},
			_ => {},
		}
	}

	let platform = if cfg!(windows) {
		"windows"
	} else if cfg!(target_os = "macos") {
		"macos"
	} else {
		"linux"
	};

	#[cfg_attr(not(target_os = "linux"), expect(unused_mut, reason = "used on linux"))]
	let mut platform_masked = platform;
	#[cfg_attr(not(target_os = "linux"), expect(unused_mut, reason = "used on linux"))]
	let mut gmod_compattool = "none".to_string();

	#[cfg(target_os = "linux")]
	{
		let steam_config_path = extend_pathbuf_and_return(steam_path.clone(), &["config", "config.vdf"]);
		let steam_config_str = read_vdf_lossy(&steam_config_path).await.map_err(|_| {
			AlmightyError::Generic(
				"Couldn't find Steam config.vdf. Have you ever launched/signed in to Steam?"
					.to_string(),
			)
		})?;
		let steam_config: SteamConfig = vdf::from_str(&steam_config_str).map_err(|_| {
			AlmightyError::Generic(
				"Couldn't parse Steam config.vdf. Is the file corrupt?".to_string(),
			)
		})?;
		if let Some(mapping) = steam_config
			.software
			.valve
			.steam
			.compat_tool_mapping
			.and_then(|apps| apps.gmod)
		{
			let compattool = mapping.name.to_lowercase();
			if compattool.contains("proton") {
				platform_masked = "windows";
			}
			gmod_compattool = compattool;
		}
	}

	reporter.log(
		LogLevel::Info,
		format!("Target Platform: {platform_masked} ({gmod_compattool})\n"),
	);

	// Check localconfig.vdf ONLY to warn about -nochromium (never abort fresh installs where it's absent)
	let localconfig_path = extend_pathbuf_and_return(
		steam_path.clone(),
		&[
			"userdata",
			&steam_id.account_id.to_string(),
			"config",
			"localconfig.vdf",
		],
	);
	match read_vdf_lossy(&localconfig_path).await {
		Ok(raw) => {
			let stripped = strip_localconfig_webstorage(raw);
			match vdf::from_str::<SteamUserLocalConfig>(&stripped) {
				Ok(localconfig) => {
					if let Some(launch_opts) = localconfig
						.software
						.valve
						.steam
						.apps
						.gmod
						.and_then(|g| g.launch_options)
						&& launch_opts.contains("-nochromium")
					{
						reporter.log(
							LogLevel::Warning,
							"WARNING: -nochromium is in GMod's Launch Options! CEF will not work with this.\n\tPlease go to Steam > Garry's Mod > Properties > General and remove it.",
						);
					}
				},
				Err(error) => {
					reporter.log(
						LogLevel::Warning,
						format!("Note: Couldn't parse localconfig.vdf (skipping -nochromium check): {error}"),
					);
				},
			}
		},
		Err(_) => {
			reporter.log(
				LogLevel::Info,
				"Note: localconfig.vdf not found (skipping -nochromium check; normal for fresh installs).",
			);
		},
	}

	// Fetch remote manifest
	check_cancelled(&cancel)?;
	reporter.log(LogLevel::Info, "Getting remote manifest...");
	let remote_manifest = get_http_response_json::<Manifest>(
		&http_client,
		&reporter,
		&TEXT_SERVER_ROOTS,
		"manifest.json",
		&cancel,
	)
	.await;
	check_cancelled(&cancel)?;

	let Some(remote_manifest) = remote_manifest else {
		return Err(AlmightyError::Generic(
			"Couldn't get remote manifest. Please check your internet connection!".to_string(),
		));
	};
	reporter.log(LogLevel::Info, "GModPatchTool Manifest Loaded!\n");

	let Some(platform_branches) = remote_manifest.get(platform_masked) else {
		return Err(AlmightyError::Generic(format!(
			"This operating system ({platform_masked}) is not supported!"
		)));
	};
	let Some(platform_branch_files) = platform_branches.get(&gmod_branch) else {
		return Err(AlmightyError::Generic(format!(
			"This Beta Branch of Garry's Mod ({gmod_branch}) is not supported! Please go to Steam > Garry's Mod > Properties > Betas, select the x86-64 beta, then try again."
		)));
	};

	// Validate all manifest paths and required hash keys before touching disk
	for (filename, hashes) in platform_branch_files {
		if !is_safe_relative_path(filename) {
			return Err(AlmightyError::Generic(format!(
				"Manifest contains an unsafe file path: {filename:?}"
			)));
		}
		if let Err(err) = validate_manifest_entry(filename, hashes) {
			return Err(AlmightyError::Generic(err));
		}
	}

	// Check file integrity (off the Tokio async worker pool)
	reporter.phase(Phase::CheckingFiles);
	reporter.log(LogLevel::Info, "Determining file integrity status...");

	let integrity_status_strings = HashMap::from([
		(IntegrityStatus::NeedDelete, "Needs Delete"),
		(IntegrityStatus::NeedOriginal, "Needs Original + Fix"),
		(IntegrityStatus::NeedWipeFix, "Needs Wipe + Fix"),
		(IntegrityStatus::NeedFix, "Needs Fix"),
		(IntegrityStatus::Fixed, "Already Fixed"),
	]);

	let files_for_check: Vec<(String, IndexMap<String, String>)> = platform_branch_files
		.iter()
		.map(|(k, v)| (k.clone(), v.clone()))
		.collect();
	let gmod_path_for_check = gmod_path.clone();
	let reporter_for_check = reporter.clone();
	let status_labels_for_check = integrity_status_strings.clone();
	let no_sourcescheme = args.no_sourcescheme;
	let cancel_for_check = cancel.clone();

	let integrity_results = tokio::task::spawn_blocking(move || {
		files_for_check
			.par_iter()
			.map(|(filename, hashes)| {
				if cancel_for_check.load(Ordering::Relaxed) {
					return (filename.clone(), Err("Cancelled".to_string()), hashes.clone());
				}
				if no_sourcescheme && filename.ends_with(".res") {
					reporter_for_check.log(
						LogLevel::Warning,
						format!(
							"\t{filename}: {}",
							reporter_for_check.color_label("Skipping due to --no-sourcescheme", "yellow")
						),
					);
					return (filename.clone(), Ok(IntegrityStatus::Fixed), hashes.clone());
				}
				let result = determine_file_integrity_status(&gmod_path_for_check, filename, hashes);
				match &result {
					Ok(status) => {
						let label = status_labels_for_check[status];
						let color = if *status == IntegrityStatus::Fixed {
							"green"
						} else {
							"yellow"
						};
						let level = if *status == IntegrityStatus::Fixed {
							LogLevel::Success
						} else {
							LogLevel::Warning
						};
						reporter_for_check.log(
							level,
							format!("\t{filename}: {}", reporter_for_check.color_label(label, color)),
						);
					},
					Err(error) => {
						reporter_for_check.log(
							LogLevel::Error,
							format!("\t{filename}: {}", reporter_for_check.color_label(error, "red")),
						);
					},
				}
				(filename.clone(), result, hashes.clone())
			})
			.collect::<Vec<_>>()
	})
	.await
	.map_err(|_| AlmightyError::Generic("Integrity check worker panicked".to_string()))?;

	check_cancelled(&cancel)?;

	let mut pending_files: Vec<(String, IntegrityStatus, IndexMap<String, String>)> = Vec::new();
	for (filename, result, hashes) in integrity_results {
		match result {
			Ok(IntegrityStatus::Fixed) => {},
			Ok(status) => pending_files.push((filename, status, hashes)),
			Err(_) => {
				return Err(AlmightyError::Generic(
					"Failed to get integrity status of one or more files!".to_string(),
				));
			},
		}
	}

	reporter.emit_summary(pending_files.len(), platform_branch_files.len(), &gmod_branch);

	if args.check_only {
		reporter.phase(Phase::Done);
		if pending_files.is_empty() {
			reporter.log(LogLevel::Success, "All patched files are up to date.");
		} else {
			reporter.log(
				LogLevel::Info,
				format!(
					"{} of {} file(s) need patching (branch: {gmod_branch}).",
					pending_files.len(),
					platform_branch_files.len()
				),
			);
		}
		return Ok(());
	}

	let mut patched_library_paths: HashSet<String> = HashSet::new();

	if !pending_files.is_empty() {
		// Remove legacy GModCEFCodecFix cache directory
		#[cfg(windows)]
		let old_cache_dir = extend_pathbuf_and_return(os_cache_dir.clone(), &["Temp", "GModCEFCodecFix"]);
		#[cfg(not(windows))]
		let old_cache_dir = extend_pathbuf_and_return(os_cache_dir.clone(), &["GModCEFCodecFix"]);

		if old_cache_dir.exists() {
			match tokio::fs::remove_dir_all(&old_cache_dir).await {
				Ok(()) => reporter.log(
					LogLevel::Info,
					"Successfully removed old GModCEFCodecFix cache directory.",
				),
				Err(error) => reporter.log(
					LogLevel::Warning,
					format!("Failed to remove old GModCEFCodecFix cache directory: {error}"),
				),
			}
		}

		// Prepare cache directory
		let cache_path = extend_pathbuf_and_return(os_cache_dir, &["GModPatchTool"]);
		if args.disable_cache && cache_path.exists() {
			// Clear only subdirectories so we don't remove our active lockfile
			if let Ok(mut entries) = tokio::fs::read_dir(&cache_path).await {
				while let Ok(Some(entry)) = entries.next_entry().await {
					let entry_path = entry.path();
					if entry_path.file_name().is_some_and(|n| n == "gmodpatchtool.lock") {
						continue;
					}
					let _ = if entry_path.is_dir() {
						tokio::fs::remove_dir_all(&entry_path).await
					} else {
						tokio::fs::remove_file(&entry_path).await
					};
				}
			}
			reporter.log(
				LogLevel::Info,
				"\n[disable-cache:Pre] Cleared GModPatchTool cache directory.",
			);
		}

		tokio::fs::create_dir_all(&cache_path).await.map_err(|error| {
			AlmightyError::Generic(format!(
				"Failed to create cache directory ({error}):\n\t{}",
				cache_path.display()
			))
		})?;
		let cache_dir = path_to_canonical_pathbuf(&cache_path, false).map_err(|error| {
			AlmightyError::Generic(format!(
				"Failed to resolve cache directory ({error}):\n\t{}",
				cache_path.display()
			))
		})?;
		reporter.set_cache_path(&cache_dir);
		reporter.log(
			LogLevel::Info,
			format!("\nGModPatchTool Cache Directory: {}\n", cache_dir.display()),
		);

		// Download required files with bounded concurrency and streaming writes
		reporter.phase(Phase::Downloading);
		reporter.log(LogLevel::Info, "Downloading patch files...");

		let download_bar = if let Some(ui) = UI.get() {
			let bar = ui.add(ProgressBar::new(0));
			bar.set_style(spinner_style(
				"Downloading {msg} file(s) [{gradient}] {percent}% \u{B7} {bytes}/{total_bytes} ({binary_bytes_per_sec})",
			));
			bar.enable_steady_tick(SPINNER_TICK);
			bar
		} else {
			ProgressBar::hidden()
		};

		let mut download_jobs: Vec<(String, String)> = Vec::new();
		for (filename, integrity_status, hashes) in &pending_files {
			let (original_hash, _, patch_hash) = validate_manifest_entry(filename, hashes)
				.map_err(AlmightyError::Generic)?;
			if *integrity_status == IntegrityStatus::NeedOriginal {
				download_jobs.push((
					format!("originals/{platform_masked}/{gmod_branch}/{filename}.zst"),
					original_hash.to_string(),
				));
			}
			if let Some(patch_hash) = patch_hash
				&& *integrity_status != IntegrityStatus::NeedDelete
			{
				download_jobs.push((
					format!("patches/{platform_masked}/{gmod_branch}/{filename}.bsdiff"),
					patch_hash.to_string(),
				));
			}
		}

		let total_downloads = download_jobs.len();
		download_bar.set_message(format!("0/{total_downloads}"));

		let tracker = Arc::new(DownloadTracker::new(
			download_bar.clone(),
			total_downloads,
			reporter.clone(),
		));
		let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));
		let servers = BINARY_SERVER_ROOTS.to_vec();
		let mut download_futures = JoinSet::new();

		for (remote_file, target_hash) in download_jobs {
			download_futures.spawn(download_file_to_cache(
				http_client.clone(),
				reporter.clone(),
				slots.clone(),
				tracker.clone(),
				servers.clone(),
				cache_dir.clone(),
				remote_file,
				target_hash,
				cancel.clone(),
			));
		}

		while let Some(download_result) = download_futures.join_next().await {
			if cancel.load(Ordering::Relaxed) {
				download_futures.abort_all();
				download_bar.finish_and_clear();
				return Err(AlmightyError::Cancelled);
			}
			if !matches!(download_result, Ok(Ok(()))) {
				download_futures.abort_all();
				download_bar.finish_and_clear();
				return Err(AlmightyError::Generic(
					"Failed to download one or more patch files!".to_string(),
				));
			}
		}

		download_bar.finish_and_clear();

		// Re-check that GMod wasn't launched during the download phase
		if !args.ignore_gmod_running
			&& let Some(proc_name) = find_running_gmod_process(&mut sys, Some(&gmod_path))
		{
			return Err(AlmightyError::Generic(format!(
				"Garry's Mod appears to be running ({proc_name}). Please close it before running this tool."
			)));
		}

		// Patch files with bounded memory: large binaries (> 32 MiB) patch sequentially
		reporter.phase(Phase::Patching);
		let pending_len = pending_files.len();
		reporter.log(LogLevel::Info, format!("\nPatching {pending_len} file(s)..."));

		let patch_bar = if let Some(ui) = UI.get() {
			let bar = ui.add(ProgressBar::new(pending_len as u64));
			bar.set_style(spinner_style("Patching {pos}/{len} file(s) [{gradient}] {percent}%"));
			bar.enable_steady_tick(SPINNER_TICK);
			bar
		} else {
			ProgressBar::hidden()
		};

		let mut large_files = Vec::new();
		let mut small_files = Vec::new();
		for item in pending_files {
			let (filename, _, _) = &item;
			let parts: Vec<&str> = filename.split('/').collect();
			let current_size = fs::metadata(extend_pathbuf_and_return(gmod_path.clone(), &parts))
				.map(|m| m.len())
				.unwrap_or(0);
			let patch_rel = format!("patches/{platform_masked}/{gmod_branch}/{filename}.bsdiff");
			let patch_parts: Vec<&str> = patch_rel.split('/').collect();
			let patch_size = fs::metadata(extend_pathbuf_and_return(cache_dir.clone(), &patch_parts))
				.map(|m| m.len())
				.unwrap_or(0);

			if current_size.max(patch_size) >= LARGE_FILE_THRESHOLD {
				large_files.push((current_size.max(patch_size), item));
			} else {
				small_files.push(item);
			}
		}
		large_files.sort_by_key(|a| std::cmp::Reverse(a.0));

		let gmod_path_for_patch = gmod_path.clone();
		let cache_dir_for_patch = cache_dir.clone();
		let platform_owned = platform_masked.to_string();
		let branch_owned = gmod_branch.clone();
		let reporter_for_patch = reporter.clone();
		let labels_for_patch = integrity_status_strings.clone();
		let bar_for_patch = patch_bar.clone();
		let cancel_for_patch = cancel.clone();
		let done_counter = Arc::new(AtomicU64::new(0));
		let done_for_patch = done_counter.clone();

		let patch_results = tokio::task::spawn_blocking(move || {
			let mut results: Vec<(String, IntegrityStatus)> = Vec::with_capacity(pending_len);

			// Patch large binaries one at a time to avoid RAM pressure/swapping on 8 GB Apple Silicon Macs
			for (_, (filename, status, hashes)) in large_files {
				if cancel_for_patch.load(Ordering::Relaxed) {
					results.push((filename, status));
					continue;
				}
				let new_status = patch_file(
					&reporter_for_patch,
					&labels_for_patch,
					&gmod_path_for_patch,
					&platform_owned,
					&branch_owned,
					&cache_dir_for_patch,
					&filename,
					status,
					&hashes,
				);
				let done = done_for_patch.fetch_add(1, Ordering::Relaxed) + 1;
				bar_for_patch.set_position(done);
				reporter_for_patch.progress(ProgressSnapshot {
					label: "Патчинг файлов".to_string(),
					done_items: done as usize,
					total_items: pending_len,
					bytes_done: 0,
					bytes_total: 0,
					bytes_per_sec: 0.0,
				});
				results.push((filename, new_status));
			}

			// Patch smaller files in parallel
			let small_results: Vec<(String, IntegrityStatus)> = small_files
				.par_iter()
				.map(|(filename, status, hashes)| {
					if cancel_for_patch.load(Ordering::Relaxed) {
						return (filename.clone(), *status);
					}
					let new_status = patch_file(
						&reporter_for_patch,
						&labels_for_patch,
						&gmod_path_for_patch,
						&platform_owned,
						&branch_owned,
						&cache_dir_for_patch,
						filename,
						*status,
						hashes,
					);
					let done = done_for_patch.fetch_add(1, Ordering::Relaxed) + 1;
					bar_for_patch.set_position(done);
					reporter_for_patch.progress(ProgressSnapshot {
						label: "Патчинг файлов".to_string(),
						done_items: done as usize,
						total_items: pending_len,
						bytes_done: 0,
						bytes_total: 0,
						bytes_per_sec: 0.0,
					});
					(filename.clone(), new_status)
				})
				.collect();

			results.extend(small_results);
			results
		})
		.await
		.map_err(|_| AlmightyError::Generic("Patching worker panicked".to_string()))?;

		patch_bar.finish_and_clear();
		check_cancelled(&cancel)?;

		for (filename, status) in patch_results {
			if status != IntegrityStatus::Fixed {
				return Err(AlmightyError::Generic(
					"Failed to patch one or more files!".to_string(),
				));
			}
			patched_library_paths.insert(filename);
		}

		if args.disable_cache {
			if let Ok(mut entries) = tokio::fs::read_dir(&cache_dir).await {
				while let Ok(Some(entry)) = entries.next_entry().await {
					let entry_path = entry.path();
					if entry_path.file_name().is_some_and(|n| n == "gmodpatchtool.lock") {
						continue;
					}
					let _ = if entry_path.is_dir() {
						tokio::fs::remove_dir_all(&entry_path).await
					} else {
						tokio::fs::remove_file(&entry_path).await
					};
				}
			}
			reporter.log(
				LogLevel::Info,
				"\n[disable-cache:Post] Cleared GModPatchTool cache directory.",
			);
		}
	} else {
		reporter.log(LogLevel::Success, "No files need patching!");
	}

	// Ensure executable permissions on Unix (verifies ALL manifest executables)
	#[cfg(unix)]
	{
		reporter.phase(Phase::Permissions);
		reporter.log(LogLevel::Info, "\nApplying file permissions...");

		let mut exec_bit_failed = false;

		for (filename, fileinfo) in platform_branch_files {
			if !fileinfo.get("executable").is_some_and(|v| v == "true") {
				continue;
			}
			let parts: Vec<&str> = filename.split('/').collect();
			let candidate = extend_pathbuf_and_return(gmod_path.clone(), &parts);
			let safe_path = match resolved_within_root(&gmod_path, &candidate) {
				Ok(p) => p,
				Err(error) => {
					reporter.log(
						LogLevel::Warning,
						format!("\tSkipped missing/unsafe executable {filename}: {error}"),
					);
					continue;
				},
			};

			match tokio::fs::metadata(&safe_path).await {
				Ok(metadata) => {
					let mut perms = metadata.permissions();
					let current_mode = perms.mode();
					let target_mode = with_executable_bits(current_mode);
					if current_mode == target_mode {
						reporter.log(LogLevel::Info, format!("\t{filename}"));
						continue;
					}
					let user_exec = current_mode & 0o100 != 0;
					perms.set_mode(target_mode);
					match tokio::fs::set_permissions(&safe_path, perms).await {
						Ok(()) => reporter.log(LogLevel::Info, format!("\t{filename}")),
						Err(error) => {
							reporter.log(
								LogLevel::Error,
								format!(
									"\t{}: {filename} | {error}",
									reporter.color_label("Failed to Apply Permissions", "red")
								),
							);
							if !user_exec {
								exec_bit_failed = true;
							}
						},
					}
				},
				Err(error) => {
					reporter.log(
						LogLevel::Error,
						format!(
							"\t{}: {filename} | {error}",
							reporter.color_label("Failed to Apply Permissions", "red")
						),
					);
					exec_bit_failed = true;
				},
			}
		}

		if exec_bit_failed {
			return Err(AlmightyError::Generic(
				"Failed to make one or more files executable!".to_string(),
			));
		}
	}

	// Pre-warm Rosetta 2 translations ONLY for libraries actually patched in this run
	#[cfg(target_os = "macos")]
	if !args.skip_rosetta_prewarm && !patched_library_paths.is_empty() && !root {
		let mut prewarm_paths = Vec::new();
		for (filename, fileinfo) in platform_branch_files {
			if !patched_library_paths.contains(filename) {
				continue;
			}
			let is_exec = fileinfo.get("executable").is_some_and(|v| v == "true");
			if is_exec
				&& (filename.ends_with(".dylib")
					|| filename.ends_with("Chromium Embedded Framework"))
			{
				let parts: Vec<&str> = filename.split('/').collect();
				let candidate = extend_pathbuf_and_return(gmod_path.clone(), &parts);
				if let Ok(safe_path) = resolved_within_root(&gmod_path, &candidate) {
					prewarm_paths.push((filename.clone(), safe_path));
				}
			}
		}

		prewarm_paths.sort_by_key(|(name, _)| !name.ends_with("Chromium Embedded Framework"));

		if !prewarm_paths.is_empty() {
			if is_rosetta_available().await {
				match std::env::current_exe() {
					Ok(current_exe) if binary_has_x86_64_slice(&current_exe) => {
						reporter.phase(Phase::RosettaPrewarm);
						reporter.log(
							LogLevel::Info,
							format!(
								"\nPre-warming Rosetta 2 translations for {} patched library(ies)...",
								prewarm_paths.len()
							),
						);

						let macos_cwd = gmod_path.join("GarrysMod_Signed.app/Contents/MacOS");
						let mut failed_count = 0_usize;

						for (idx, (display_name, lib_path)) in prewarm_paths.iter().enumerate() {
							check_cancelled(&cancel)?;
							reporter.progress(ProgressSnapshot {
								label: format!("Прогрев Rosetta 2: {display_name}"),
								done_items: idx,
								total_items: prewarm_paths.len(),
								bytes_done: 0,
								bytes_total: 0,
								bytes_per_sec: 0.0,
							});

							// Isolate each library in its own short-lived x86_64 subprocess
							let mut cmd = tokio::process::Command::new("/usr/bin/arch");
							cmd.arg("-x86_64")
								.arg(&current_exe)
								.arg("--rosetta-prewarm")
								.arg(lib_path)
								.kill_on_drop(true);
							if macos_cwd.is_dir() {
								cmd.current_dir(&macos_cwd);
							}

							match tokio::time::timeout(ROSETTA_LIB_TIMEOUT, cmd.output()).await {
								Ok(Ok(out)) if out.status.success() => {
									reporter.log(
										LogLevel::Success,
										format!("\tTranslated: {display_name}"),
									);
								},
								Ok(Ok(out)) => {
									failed_count += 1;
									let detail = String::from_utf8_lossy(&out.stdout);
									reporter.log(
										LogLevel::Warning,
										format!(
											"\tSkipped prewarm ({display_name}): {}",
											detail.trim()
										),
									);
								},
								Ok(Err(err)) => {
									failed_count += 1;
									reporter.log(
										LogLevel::Warning,
										format!("\tFailed to prewarm ({display_name}): {err}"),
									);
								},
								Err(_) => {
									failed_count += 1;
									reporter.log(
										LogLevel::Warning,
										format!("\tTimed out prewarming {display_name}."),
									);
								},
							}
						}

						if failed_count == 0 {
							reporter.log(LogLevel::Success, "Rosetta 2 pre-warm complete!");
						} else {
							reporter.log(
								LogLevel::Warning,
								format!(
									"Pre-warm finished with {failed_count} skipped library(ies); first launch may finish translating them."
								),
							);
						}
					},
					Ok(_) => {
						reporter.log(
							LogLevel::Info,
							"\nSkipping Rosetta pre-warm (current binary is arm64-only; use universal2 build to enable).",
						);
					},
					Err(error) => {
						reporter.log(
							LogLevel::Warning,
							format!("\nFailed to inspect current executable for Rosetta pre-warm: {error}"),
						);
					},
				}
			} else if std::env::consts::ARCH == "aarch64" {
				reporter.log(
					LogLevel::Warning,
					"\nRosetta 2 is not installed! Garry's Mod needs it to run on Apple Silicon:\n\tsoftwareupdate --install-rosetta --agree-to-license",
				);
			}
		}
	}

	// Clear ChromiumCache / ChromiumCacheMultirun / chromium.log
	// Even when cache clearing is skipped, remove stale CEF Singleton* lockfiles that cause macOS launch/exit hangs
	if args.skip_clear_chromiumcache {
		for cache_name in ["ChromiumCache", "ChromiumCacheMultirun"] {
			let cache_dir = gmod_path.join(cache_name);
			if let Ok(safe_dir) = resolved_within_root(&gmod_path, &cache_dir) {
				for lock_name in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
					let lock_path = safe_dir.join(lock_name);
					if fs::symlink_metadata(&lock_path).is_ok() {
						let _ = tokio::fs::remove_file(&lock_path).await;
					}
				}
			}
		}
	} else {
		reporter.phase(Phase::CleaningCache);
		for (name, is_dir) in [
			("ChromiumCache", true),
			("ChromiumCacheMultirun", true),
			("chromium.log", false),
		] {
			let candidate = gmod_path.join(name);
			if let Ok(safe_path) = resolved_within_root(&gmod_path, &candidate) {
				reporter.log(LogLevel::Info, format!("\nRemoving {name}..."));
				let res = if is_dir {
					tokio::fs::remove_dir_all(&safe_path).await
				} else {
					tokio::fs::remove_file(&safe_path).await
				};
				match res {
					Ok(()) => reporter.log(LogLevel::Success, "Done!"),
					Err(error) => reporter.log(
						LogLevel::Warning,
						format!("\tFailed: {error}\n\tYou may want to delete {name} from the GarrysMod directory manually."),
					),
				}
			}
		}
	}

	let elapsed = now.elapsed().as_secs_f64();
	reporter.phase(Phase::Done);
	reporter.log(
		LogLevel::Success,
		format!("\nGModPatchTool applied successfully! Took {elapsed:.2} second(s)."),
	);

	if args.launch_gmod {
		reporter.log(LogLevel::Success, "Launching Garry's Mod...");
		if let Err(error) = open::that_detached("steam://rungameid/4000") {
			reporter.log(LogLevel::Warning, format!("\tFailed: {error}"));
		}
	} else {
		reporter.log(
			LogLevel::Success,
			"You can now launch Garry's Mod in Steam.",
		);
	}

	reporter.log(
		LogLevel::Accent,
		"\nDid you find this tool useful? Upstream project donations:\n\thttps://solsticegamestudios.com/donate/",
	);

	Ok(())
}

// Prewarm child mode: dlopen one library in an isolated x86-64 subprocess so Rosetta caches its translation.
// Must run before argument parsing and GUI initialization.
#[cfg(target_os = "macos")]
fn rosetta_prewarm_child() {
	let mut args = std::env::args_os();
	if args.nth(1).as_deref() != Some(std::ffi::OsStr::new("--rosetta-prewarm")) {
		return;
	}

	unsafe extern "C" {
		fn dlopen(
			filename: *const std::ffi::c_char,
			flags: std::ffi::c_int,
		) -> *mut std::ffi::c_void;
		fn dlclose(handle: *mut std::ffi::c_void) -> std::ffi::c_int;
		fn dlerror() -> *const std::ffi::c_char;
	}
	const RTLD_NOW: std::ffi::c_int = 0x2;
	const RTLD_LOCAL: std::ffi::c_int = 0x4;

	let mut prewarm_failed = false;

	for path in args {
		match std::ffi::CString::new(path.as_encoded_bytes()) {
			Ok(path_cstring) => {
				let handle = unsafe { dlopen(path_cstring.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
				if handle.is_null() {
					let err_ptr = unsafe { dlerror() };
					let err_msg = if err_ptr.is_null() {
						std::borrow::Cow::from("Unknown Error")
					} else {
						unsafe { std::ffi::CStr::from_ptr(err_ptr) }.to_string_lossy()
					};
					println!("{err_msg}");
					prewarm_failed = true;
				} else {
					unsafe {
						let _ = dlclose(handle);
					}
					println!("ok");
				}
			},
			Err(error) => {
				println!("{error}");
				prewarm_failed = true;
			},
		}
	}

	std::process::exit(if prewarm_failed { 1 } else { 0 });
}

fn terminal_exit_handler() {
	write_cli_line("\nPress Enter to exit...", false, None);
	let mut line = String::new();
	let _ = io::stdin().read_line(&mut line);
}

fn run_script(reporter: Reporter, args: Args, cancel: Arc<AtomicBool>) -> Result<(), AlmightyError> {
	tokio::runtime::Builder::new_multi_thread()
		.enable_all()
		.build()
		.map_err(|error| AlmightyError::Generic(format!("Failed to create Tokio runtime: {error}")))?
		.block_on(main_script_internal(reporter, args, cancel))
}

pub fn run_for_gui(
	args: Args,
	tx: mpsc::UnboundedSender<GuiEvent>,
	cancel: Arc<AtomicBool>,
) -> Result<(), AlmightyError> {
	let reporter = Reporter::gui(tx);
	run_script(reporter, args, cancel)
}

fn init_logger(ansi: bool) {
	let _ = tracing_subscriber::fmt()
		.with_env_filter(EnvFilter::from_default_env())
		.with_ansi(ansi)
		.without_time()
		.with_target(false)
		.with_writer(|| SuspendedStdout)
		.try_init();
}

/// Filters macOS LaunchServices `-psn_*` argument passed when opening `.app` bundles from Finder.
fn filtered_cli_args() -> Vec<OsString> {
	std::env::args_os()
		.enumerate()
		.filter(|(idx, arg)| {
			*idx == 0 || !arg.to_string_lossy().starts_with("-psn_")
		})
		.map(|(_, arg)| arg)
		.collect()
}

pub fn main() {
	// Exits the process immediately if invoked as a Rosetta prewarm helper
	#[cfg(target_os = "macos")]
	rosetta_prewarm_child();

	#[cfg(target_os = "windows")]
	use crossterm::ansi_support::supports_ansi;
	#[cfg(not(target_os = "windows"))]
	fn supports_ansi() -> bool {
		true
	}

	let is_terminal = io::stdout().is_terminal();
	let is_ansi = is_terminal && supports_ansi();

	let raw_args = filtered_cli_args();
	let has_cli_args = raw_args.len() > 1;

	#[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
	let mut force_gui = match std::env::var("FORCE_GUI") {
		Ok(value) => Some(value.trim() == "1"),
		Err(std::env::VarError::NotPresent) => None,
		Err(error) => {
			error!("FORCE_GUI is invalid: {error}");
			std::process::exit(1);
		},
	};

	#[cfg(target_os = "windows")]
	{
		use win32console::console::WinConsole;
		match WinConsole::get_process_list() {
			Ok(list) if list.len() == 1 => {
				force_gui = Some(true);
				if let Err(error) = WinConsole::free_console() {
					tracing::warn!("GUI | {error}");
				}
			},
			Ok(_) => {},
			Err(error) => {
				tracing::warn!("GUI | {error}");
			},
		}
	}

	// Only auto-open GUI when launched with no CLI args outside a terminal (e.g. Finder/.app)
	let use_gui = force_gui.unwrap_or(!has_cli_args && (!is_terminal || !is_ansi));

	let args = match Args::try_parse_from(&raw_args) {
		Ok(args) => args,
		Err(error) => {
			let _ = error.print();
			if is_terminal && !use_gui {
				terminal_exit_handler();
			}
			std::process::exit(error.exit_code());
		},
	};

	if !args.json_events {
		init_logger(is_ansi);
	}

	if use_gui {
		if let Err(error) = gui::main(args) {
			error!("GUI | {error}");
			std::process::exit(1);
		}
		std::process::exit(0);
	}

	if is_ansi && !args.json_events {
		write_cli_line("\x1B]0;GModPatchTool\x07", false, None);
	}

	let _ = UI.set(MultiProgress::with_draw_target(
		if is_terminal && !args.json_events {
			ProgressDrawTarget::stdout()
		} else {
			ProgressDrawTarget::hidden()
		},
	));

	let reporter = if args.json_events {
		Reporter::json()
	} else {
		Reporter::cli(is_terminal)
	};
	if !args.json_events {
		reporter.log(LogLevel::Accent, ABOUT);
	}

	let skip_exit_prompt = args.skip_exit_prompt || args.json_events;
	let json_mode = args.json_events;
	let cancel = Arc::new(AtomicBool::new(false));
	let reporter_for_finish = reporter.clone();

	// Run patching on a dedicated 8 MiB stack thread for deep VDF structures
	let script_result = std::thread::Builder::new()
		.name("gmodpatchtool-main".to_string())
		.stack_size(0x800000)
		.spawn(move || run_script(reporter, args, cancel))
		.map_err(|error| AlmightyError::Generic(format!("Failed to spawn patch thread: {error}")))
		.and_then(|handle| {
			handle
				.join()
				.map_err(|_| AlmightyError::Generic("Patch thread panicked".to_string()))?
		});

	if json_mode {
		match &script_result {
			Ok(()) => reporter_for_finish.emit_json(serde_json::json!({
				"type": "finished",
				"ok": true,
				"error": null,
			})),
			Err(error) => reporter_for_finish.emit_json(serde_json::json!({
				"type": "finished",
				"ok": false,
				"error": error.to_string(),
			})),
		}
	} else if let Err(error) = &script_result {
		error!("{error}");
	}

	if is_terminal && !skip_exit_prompt {
		terminal_exit_handler();
	}

	if script_result.is_err() {
		std::process::exit(1);
	}
}

#[cfg(test)]
mod tests;
