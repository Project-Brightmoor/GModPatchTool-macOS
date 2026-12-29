use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use iced::alignment::Vertical;
use iced::font::{Family, Weight};
use iced::futures::channel::mpsc as futures_mpsc;
use iced::futures::SinkExt;
use iced::keyboard::{self, key::Named, Key, Modifiers};
use iced::widget::{
	button, column, container, image as iced_image, operation, progress_bar, row, scrollable, text,
};
use iced::window::{self, icon, Position};
use iced::{
	clipboard, Alignment, Background, Border, Color, Element, Font, Length, Size, Subscription,
	Task, Theme,
};

use crate::patch::{self, Args, GuiEvent, LogEntry, LogLevel, Phase, ProgressSnapshot};

// JetBrains Mono for crisp monospace log output (see fonts/JetBrainsMono-OFL.txt)
const FONT_MEDIUM: &[u8] = include_bytes!("../fonts/JetBrainsMono-Medium.ttf");
const FONT_BOLD: &[u8] = include_bytes!("../fonts/JetBrainsMono-Bold.ttf");
const LOGO_PNG: &[u8] = include_bytes!("../GModPatchToolLogo.png");

const GMOD_BLUE: Color = Color::from_rgb(0.137, 0.529, 0.929); // #2387ED
const GMOD_BLUE_HOVER: Color = Color::from_rgb(0.200, 0.588, 0.961);
const SUCCESS_GREEN: Color = Color::from_rgb(0.188, 0.780, 0.349);
const WARN_AMBER: Color = Color::from_rgb(0.950, 0.678, 0.141);
const ERR_RED: Color = Color::from_rgb(0.925, 0.282, 0.243);

const LOG_SCROLL_ID: &str = "log_scroll";
const MAX_LOG_LINES: usize = 2000;

static INITIAL_ARGS: OnceLock<Args> = OnceLock::new();
static ACTIVE_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

#[derive(Debug, Clone)]
enum Message {
	WorkerEvent(GuiEvent),
	Cancel,
	Retry,
	LaunchGmod,
	OpenGmodFolder,
	OpenCacheFolder,
	CopyLog,
	ClearCopyNotice,
	CloseWindow,
	KeyPressed(Key, Modifiers),
	Noop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunState {
	Running,
	Succeeded,
	Failed,
	Cancelled,
}

struct Palette {
	bg: Color,
	surface: Color,
	surface_alt: Color,
	border: Color,
	text_primary: Color,
	text_secondary: Color,
	text_muted: Color,
	log_bg: Color,
	log_info: Color,
	log_success: Color,
	log_warning: Color,
	log_error: Color,
	log_accent: Color,
	badge_bg: Color,
}

fn palette(dark: bool) -> Palette {
	if dark {
		Palette {
			bg: Color::from_rgb(0.086, 0.090, 0.106),
			surface: Color::from_rgb(0.125, 0.133, 0.157),
			surface_alt: Color::from_rgb(0.165, 0.173, 0.204),
			border: Color::from_rgba(1.0, 1.0, 1.0, 0.09),
			text_primary: Color::from_rgb(0.941, 0.949, 0.965),
			text_secondary: Color::from_rgb(0.682, 0.710, 0.761),
			text_muted: Color::from_rgb(0.490, 0.522, 0.580),
			log_bg: Color::from_rgb(0.059, 0.063, 0.075),
			log_info: Color::from_rgb(0.831, 0.855, 0.894),
			log_success: Color::from_rgb(0.322, 0.839, 0.451),
			log_warning: Color::from_rgb(0.965, 0.745, 0.290),
			log_error: Color::from_rgb(0.957, 0.427, 0.396),
			log_accent: Color::from_rgb(0.349, 0.659, 0.980),
			badge_bg: Color::from_rgba(0.137, 0.529, 0.929, 0.16),
		}
	} else {
		Palette {
			bg: Color::from_rgb(0.953, 0.957, 0.969),
			surface: Color::from_rgb(1.0, 1.0, 1.0),
			surface_alt: Color::from_rgb(0.925, 0.933, 0.953),
			border: Color::from_rgba(0.0, 0.0, 0.0, 0.09),
			text_primary: Color::from_rgb(0.110, 0.122, 0.145),
			text_secondary: Color::from_rgb(0.341, 0.373, 0.431),
			text_muted: Color::from_rgb(0.502, 0.537, 0.596),
			log_bg: Color::from_rgb(0.976, 0.980, 0.988),
			log_info: Color::from_rgb(0.165, 0.184, 0.220),
			log_success: Color::from_rgb(0.082, 0.502, 0.239),
			log_warning: Color::from_rgb(0.631, 0.384, 0.027),
			log_error: Color::from_rgb(0.769, 0.149, 0.125),
			log_accent: Color::from_rgb(0.090, 0.420, 0.780),
			badge_bg: Color::from_rgba(0.137, 0.529, 0.929, 0.12),
		}
	}
}

fn detect_dark_mode() -> bool {
	#[cfg(target_os = "macos")]
	{
		std::process::Command::new("/usr/bin/defaults")
			.args(["read", "-g", "AppleInterfaceStyle"])
			.output()
			.is_ok_and(|out| {
				out.status.success()
					&& String::from_utf8_lossy(&out.stdout)
						.trim()
						.eq_ignore_ascii_case("dark")
			})
	}
	#[cfg(not(target_os = "macos"))]
	{
		true
	}
}

fn load_logo_handle() -> Option<iced_image::Handle> {
	let logo = image::load_from_memory_with_format(LOGO_PNG, image::ImageFormat::Png)
		.ok()?
		.into_rgba8();
	let (width, height) = logo.dimensions();
	Some(iced_image::Handle::from_rgba(width, height, logo.into_raw()))
}

fn load_window_icon() -> Option<icon::Icon> {
	let logo = image::load_from_memory_with_format(LOGO_PNG, image::ImageFormat::Png)
		.ok()?
		.into_rgba8();
	let (width, height) = logo.dimensions();
	icon::from_rgba(logo.into_raw(), width, height).ok()
}

fn mono_font(weight: Weight) -> Font {
	Font {
		family: Family::Name("JetBrains Mono"),
		weight,
		..Font::DEFAULT
	}
}

struct App {
	dark: bool,
	logo: Option<iced_image::Handle>,
	run_id: u64,
	run_state: RunState,
	phase: Phase,
	progress: Option<ProgressSnapshot>,
	logs: Vec<LogEntry>,
	error_summary: Option<String>,
	gmod_path: Option<std::path::PathBuf>,
	cache_path: Option<std::path::PathBuf>,
	cancel_flag: Arc<AtomicBool>,
	copied_notice: bool,
}

impl App {
	fn new() -> (Self, Task<Message>) {
		let cancel_flag = Arc::new(AtomicBool::new(false));
		if let Ok(mut active) = ACTIVE_CANCEL.lock() {
			*active = Some(cancel_flag.clone());
		}
		let dark = detect_dark_mode();
		let logo = load_logo_handle();

		(
			Self {
				dark,
				logo,
				run_id: 1,
				run_state: RunState::Running,
				phase: Phase::Starting,
				progress: None,
				logs: Vec::with_capacity(256),
				error_summary: None,
				gmod_path: None,
				cache_path: None,
				cancel_flag,
				copied_notice: false,
			},
			Task::none(),
		)
	}

	fn title(&self) -> String {
		match self.run_state {
			RunState::Running => format!("GModPatchTool — {}", self.phase.label()),
			RunState::Succeeded => String::from("GModPatchTool — Готово"),
			RunState::Failed => String::from("GModPatchTool — Ошибка"),
			RunState::Cancelled => String::from("GModPatchTool — Отменено"),
		}
	}

	fn theme(&self) -> Theme {
		if self.dark {
			Theme::Dark
		} else {
			Theme::Light
		}
	}

	fn subscription(&self) -> Subscription<Message> {
		let worker = Subscription::run_with(self.run_id, worker_stream).map(Message::WorkerEvent);

		let keys = keyboard::listen().map(|event| match event {
			keyboard::Event::KeyPressed { key, modifiers, .. } => Message::KeyPressed(key, modifiers),
			_ => Message::Noop,
		});

		Subscription::batch([worker, keys])
	}

	fn start_retry(&mut self) {
		self.cancel_flag.store(true, Ordering::SeqCst);
		self.run_id += 1;
		self.cancel_flag = Arc::new(AtomicBool::new(false));
		if let Ok(mut active) = ACTIVE_CANCEL.lock() {
			*active = Some(self.cancel_flag.clone());
		}
		self.run_state = RunState::Running;
		self.phase = Phase::Starting;
		self.progress = None;
		self.error_summary = None;
		self.copied_notice = false;
		self.logs.clear();
	}

	fn full_log_text(&self) -> String {
		let mut out = String::with_capacity(self.logs.len() * 64);
		for entry in &self.logs {
			out.push_str(&entry.text);
			if !entry.text.ends_with('\n') {
				out.push('\n');
			}
		}
		out
	}

	fn update(&mut self, message: Message) -> Task<Message> {
		match message {
			Message::WorkerEvent(event) => match event {
				GuiEvent::Log(entry) => {
					if self.logs.len() >= MAX_LOG_LINES {
						let drain = self.logs.len() - MAX_LOG_LINES + 1;
						self.logs.drain(0..drain);
					}
					self.logs.push(entry);
					operation::snap_to_end(LOG_SCROLL_ID)
				},
				GuiEvent::Phase(phase) => {
					self.phase = phase;
					if matches!(phase, Phase::Starting | Phase::CheckingSteam | Phase::CheckingFiles | Phase::Permissions | Phase::CleaningCache | Phase::Done | Phase::Failed | Phase::Cancelled) {
						self.progress = None;
					}
					Task::none()
				},
				GuiEvent::Progress(snapshot) => {
					self.progress = Some(snapshot);
					Task::none()
				},
				GuiEvent::GmodPath(path) => {
					self.gmod_path = Some(path);
					Task::none()
				},
				GuiEvent::CachePath(path) => {
					self.cache_path = Some(path);
					Task::none()
				},
				GuiEvent::Finished(result) => {
					self.progress = None;
					match result {
						Ok(()) => {
							self.run_state = RunState::Succeeded;
							self.phase = Phase::Done;
							self.error_summary = None;
						},
						Err(msg) if self.cancel_flag.load(Ordering::SeqCst) => {
							self.run_state = RunState::Cancelled;
							self.phase = Phase::Cancelled;
							self.error_summary = Some(msg);
						},
						Err(msg) => {
							self.run_state = RunState::Failed;
							self.phase = Phase::Failed;
							self.error_summary = Some(msg);
						},
					}
					operation::snap_to_end(LOG_SCROLL_ID)
				},
			},
			Message::Cancel => {
				if self.run_state == RunState::Running {
					self.cancel_flag.store(true, Ordering::SeqCst);
					self.logs.push(LogEntry {
						level: LogLevel::Warning,
						text: String::from("Запрошена отмена..."),
					});
				}
				Task::none()
			},
			Message::Retry => {
				self.start_retry();
				Task::none()
			},
			Message::LaunchGmod => {
				let _ = open::that_detached("steam://rungameid/4000");
				Task::none()
			},
			Message::OpenGmodFolder => {
				if let Some(path) = &self.gmod_path {
					let _ = open::that_detached(path);
				}
				Task::none()
			},
			Message::OpenCacheFolder => {
				if let Some(path) = &self.cache_path {
					let _ = open::that_detached(path);
				} else if let Some(cache) = dirs::cache_dir() {
					let dir = cache.join("GModPatchTool");
					let _ = open::that_detached(if dir.exists() { dir } else { cache });
				}
				Task::none()
			},
			Message::CopyLog => {
				self.copied_notice = true;
				let log_text = self.full_log_text();
				let copy_task = clipboard::write(log_text);
				let clear_task = Task::perform(
					async {
						tokio::time::sleep(std::time::Duration::from_secs(2)).await;
					},
					|_| Message::ClearCopyNotice,
				);
				Task::batch([copy_task, clear_task])
			},
			Message::ClearCopyNotice => {
				self.copied_notice = false;
				Task::none()
			},
			Message::CloseWindow => {
				self.cancel_flag.store(true, Ordering::SeqCst);
				window::latest().and_then(window::close)
			},
			Message::KeyPressed(key, modifiers) => {
				let cmd = if cfg!(target_os = "macos") {
					modifiers.logo()
				} else {
					modifiers.control()
				};
				if cmd {
					match key {
						Key::Character(ref c) if c.eq_ignore_ascii_case("w") || c.eq_ignore_ascii_case("q") => {
							self.cancel_flag.store(true, Ordering::SeqCst);
							return window::latest().and_then(window::close);
						},
						Key::Character(ref c) if c.eq_ignore_ascii_case("c") => {
							return self.update(Message::CopyLog);
						},
						Key::Named(Named::Enter) if self.run_state == RunState::Succeeded => {
							return self.update(Message::LaunchGmod);
						},
						_ => {},
					}
				}
				Task::none()
			},
			Message::Noop => Task::none(),
		}
	}

	fn view(&self) -> Element<'_, Message> {
		let p = palette(self.dark);

		let (status_color, status_text) = match self.run_state {
			RunState::Running => (GMOD_BLUE, self.phase.label()),
			RunState::Succeeded => (SUCCESS_GREEN, "Готово"),
			RunState::Failed => (ERR_RED, "Ошибка"),
			RunState::Cancelled => (WARN_AMBER, "Отменено"),
		};

		let version_str = format!("v{}", env!("CARGO_PKG_VERSION_MAJOR"));
		let arch_str = format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH);

		let mut header_row = row![].spacing(12).align_y(Vertical::Center);
		if let Some(logo) = &self.logo {
			header_row = header_row.push(iced_image(logo.clone()).width(40).height(40));
		}
		header_row = header_row
			.push(
				column![
					row![
						text("GModPatchTool").size(19).font(Font {
							weight: Weight::Bold,
							..Font::DEFAULT
						}).color(p.text_primary),
						container(text(version_str).size(11).color(p.text_secondary))
							.padding([2, 7])
							.style(move |_| container::Style {
								background: Some(Background::Color(p.surface_alt)),
								border: Border {
									radius: 6.0.into(),
									width: 1.0,
									color: p.border,
								},
								..Default::default()
							}),
					]
					.spacing(8)
					.align_y(Vertical::Center),
					text(arch_str).size(12).color(p.text_muted),
				]
				.spacing(2)
				.width(Length::Fill),
			)
			.push(
				container(
					row![
						container(text("")).width(8).height(8).style(move |_| container::Style {
							background: Some(Background::Color(status_color)),
							border: Border {
								radius: 4.0.into(),
								..Default::default()
							},
							..Default::default()
						}),
						text(status_text).size(12).color(p.text_primary),
					]
					.spacing(7)
					.align_y(Vertical::Center),
				)
				.padding([6, 12])
				.style(move |_| container::Style {
					background: Some(Background::Color(p.badge_bg)),
					border: Border {
						radius: 999.0.into(),
						width: 1.0,
						color: Color {
							a: 0.30,
							..status_color
						},
					},
					..Default::default()
				}),
			);

		let header = container(header_row)
		.width(Length::Fill)
		.padding([14, 18])
		.style(move |_| container::Style {
			background: Some(Background::Color(p.surface)),
			border: Border {
				width: 1.0,
				color: p.border,
				radius: 12.0.into(),
			},
			..Default::default()
		});

		let mut body = column![header].spacing(12).padding(16).width(Length::Fill).height(Length::Fill);

		if let Some(progress) = &self.progress {
			let ratio = progress.fraction().clamp(0.0, 1.0);
			let detail = progress.detail_line();
			let bar_card = container(
				column![
					row![
						text(progress.label.clone()).size(13).color(p.text_primary).width(Length::Fill),
						text(format!("{:.0}%", ratio * 100.0)).size(12).font(mono_font(Weight::Bold)).color(p.text_secondary),
					]
					.align_y(Vertical::Center),
					progress_bar(0.0..=1.0, ratio).girth(8.0).style(move |_| progress_bar::Style {
						background: Background::Color(p.surface_alt),
						bar: Background::Color(GMOD_BLUE),
						border: Border {
							radius: 4.0.into(),
							..Default::default()
						},
					}),
					text(detail).size(11).font(mono_font(Weight::Medium)).color(p.text_muted),
				]
				.spacing(6),
			)
			.width(Length::Fill)
			.padding([10, 14])
			.style(move |_| container::Style {
				background: Some(Background::Color(p.surface)),
				border: Border {
					width: 1.0,
					color: p.border,
					radius: 10.0.into(),
				},
				..Default::default()
			});
			body = body.push(bar_card);
		}

		if let Some(err) = &self.error_summary
			&& self.run_state == RunState::Failed
		{
			let err_card = container(
				text(err.clone()).size(12).color(p.log_error),
			)
			.width(Length::Fill)
			.padding([10, 14])
			.style(move |_| container::Style {
				background: Some(Background::Color(Color { a: 0.10, ..ERR_RED })),
				border: Border {
					width: 1.0,
					color: Color { a: 0.35, ..ERR_RED },
					radius: 10.0.into(),
				},
				..Default::default()
			});
			body = body.push(err_card);
		}

		let mut log_col = column![].spacing(3).width(Length::Fill);
		for entry in &self.logs {
			let line_color = match entry.level {
				LogLevel::Info => p.log_info,
				LogLevel::Success => p.log_success,
				LogLevel::Warning => p.log_warning,
				LogLevel::Error => p.log_error,
				LogLevel::Accent => p.log_accent,
			};
			log_col = log_col.push(
				text(entry.text.clone())
					.size(12)
					.font(mono_font(Weight::Medium))
					.color(line_color),
			);
		}

		let log_box = container(
			scrollable(container(log_col).padding([10, 12]).width(Length::Fill))
				.id(LOG_SCROLL_ID)
				.width(Length::Fill)
				.height(Length::Fill),
		)
		.width(Length::Fill)
		.height(Length::Fill)
		.style(move |_| container::Style {
			background: Some(Background::Color(p.log_bg)),
			border: Border {
				width: 1.0,
				color: p.border,
				radius: 10.0.into(),
			},
			..Default::default()
		});

		body = body.push(log_box);

		let copy_label = if self.copied_notice {
			"Скопировано"
		} else {
			"Копировать лог"
		};
		let copy_btn = secondary_button(copy_label, p.surface, p.surface_alt, p.border, p.text_primary)
			.on_press(Message::CopyLog);

		let mut footer_left = row![copy_btn].spacing(8).align_y(Vertical::Center);
		if self.gmod_path.is_some() {
			footer_left = footer_left.push(
				secondary_button("Папка игры", p.surface, p.surface_alt, p.border, p.text_primary)
					.on_press(Message::OpenGmodFolder),
			);
		}
		if matches!(self.run_state, RunState::Failed | RunState::Cancelled) {
			footer_left = footer_left.push(
				secondary_button("Кэш", p.surface, p.surface_alt, p.border, p.text_primary)
					.on_press(Message::OpenCacheFolder),
			);
		}

		let mut footer_right = row![].spacing(8).align_y(Vertical::Center);
		match self.run_state {
			RunState::Running => {
				footer_right = footer_right.push(
					secondary_button("Отмена", p.surface, p.surface_alt, p.border, p.text_primary)
						.on_press(Message::Cancel),
				);
			},
			RunState::Succeeded => {
				footer_right = footer_right
					.push(
						secondary_button("Закрыть", p.surface, p.surface_alt, p.border, p.text_primary)
							.on_press(Message::CloseWindow),
					)
					.push(primary_button("Запустить Garry's Mod").on_press(Message::LaunchGmod));
			},
			RunState::Failed | RunState::Cancelled => {
				footer_right = footer_right
					.push(
						secondary_button("Закрыть", p.surface, p.surface_alt, p.border, p.text_primary)
							.on_press(Message::CloseWindow),
					)
					.push(primary_button("Повторить").on_press(Message::Retry));
			},
		}

		let footer = row![
			container(footer_left).width(Length::Fill),
			footer_right,
		]
		.align_y(Alignment::Center)
		.width(Length::Fill);

		body = body.push(footer);

		container(body)
			.width(Length::Fill)
			.height(Length::Fill)
			.style(move |_| container::Style {
				background: Some(Background::Color(p.bg)),
				..Default::default()
			})
			.into()
	}
}

fn primary_button(label: &str) -> button::Button<'_, Message> {
	button(
		text(label).size(13).font(Font {
			weight: Weight::Semibold,
			..Font::DEFAULT
		}),
	)
	.padding([8, 16])
	.style(|_, status| {
		let bg = match status {
			button::Status::Hovered | button::Status::Pressed => GMOD_BLUE_HOVER,
			_ => GMOD_BLUE,
		};
		button::Style {
			background: Some(Background::Color(bg)),
			text_color: Color::WHITE,
			border: Border {
				radius: 8.0.into(),
				..Default::default()
			},
			..Default::default()
		}
	})
}

fn secondary_button<'a>(
	label: &'a str,
	bg: Color,
	bg_hover: Color,
	border_color: Color,
	text_color: Color,
) -> button::Button<'a, Message> {
	button(text(label).size(12).color(text_color))
		.padding([7, 13])
		.style(move |_, status| button::Style {
			background: Some(Background::Color(match status {
				button::Status::Hovered | button::Status::Pressed => bg_hover,
				_ => bg,
			})),
			text_color,
			border: Border {
				radius: 8.0.into(),
				width: 1.0,
				color: border_color,
			},
			..Default::default()
		})
}

fn worker_stream(_run_id: &u64) -> iced::futures::stream::BoxStream<'static, GuiEvent> {
	let args = INITIAL_ARGS.get().cloned().unwrap_or_default();
	let cancel_flag = ACTIVE_CANCEL
		.lock()
		.ok()
		.and_then(|guard| guard.clone())
		.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

	Box::pin(iced::stream::channel(
		256,
		async move |mut output: futures_mpsc::Sender<GuiEvent>| {
			let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<GuiEvent>();

			let handle = std::thread::Builder::new()
				.name("gmodpatchtool-worker".to_string())
				.stack_size(0x800000)
				.spawn(move || {
					let res = patch::run_for_gui(args, tx.clone(), cancel_flag);
					let _ = tx.send(GuiEvent::Finished(res.map_err(|e| e.to_string())));
				});

			if let Err(error) = handle {
				let _ = output
					.send(GuiEvent::Finished(Err(format!(
						"Failed to spawn patch thread: {error}"
					))))
					.await;
				return;
			}

			while let Some(event) = rx.recv().await {
				if output.send(event).await.is_err() {
					break;
				}
			}
		},
	))
}

pub fn main(args: Args) -> iced::Result {
	let _ = INITIAL_ARGS.set(args);
	iced::application(App::new, App::update, App::view)
		.font(FONT_MEDIUM)
		.font(FONT_BOLD)
		.antialiasing(true)
		.title(App::title)
		.theme(App::theme)
		.window(window::Settings {
			size: Size {
				width: 900.0,
				height: 560.0,
			},
			min_size: Some(Size {
				width: 720.0,
				height: 420.0,
			}),
			position: Position::Centered,
			resizable: true,
			icon: load_window_icon(),
			..Default::default()
		})
		.subscription(App::subscription)
		.run()
}

#[cfg(test)]
mod tests {
	#[test]
	fn icon_loads() {
		assert!(super::load_window_icon().is_some());
	}
}
