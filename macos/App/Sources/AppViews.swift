import SwiftUI
import AppKit

struct ContentView: View {
    @ObservedObject var model: AppModel
    @Environment(\.appearsActive) private var appearsActive

    var body: some View {
        NavigationStack {
            mainScroll
                .safeAreaBar(edge: .bottom) {
                    BottomActionBar(model: model, logState: model.logState)
                }
        }
        .opacity(appearsActive ? 1.0 : 0.85)
        .inspector(isPresented: $model.showInspector) {
            LogInspectorView(logState: model.logState)
                .inspectorColumnWidth(min: 260, ideal: 320, max: 460)
        }
        .toolbar {
            ToolbarItemGroup(placement: .automatic) {
                Button {
                    model.checkOnly()
                } label: {
                    Label(AppLanguage.tr("Проверить", "Check"), systemImage: "arrow.clockwise")
                }
                .disabled(model.phase.isBusy)
                .help(AppLanguage.tr("Проверить файлы Garry's Mod без изменений", "Verify Garry's Mod files without modifying them"))

                if model.env.gmodPath != nil {
                    Button {
                        model.openGmodFolder()
                    } label: {
                        Label(AppLanguage.tr("Папка игры", "Game Folder"), systemImage: "folder")
                    }
                    .help(AppLanguage.tr("Открыть папку Garry's Mod в Finder", "Reveal Garry's Mod folder in Finder"))
                }

                Button {
                    model.confirmFixHang = true
                } label: {
                    Label(AppLanguage.tr("Снять зависание", "Fix Hang"), systemImage: "bolt.slash")
                }
                .disabled(model.phase.isBusy)
                .help(AppLanguage.tr("Завершить зависшие процессы GMod/CEF и удалить lock-файлы", "Quit hung GMod/CEF processes and clear stale lockfiles"))
            }
            .visibilityPriority(.low)

            ToolbarSpacer(.fixed)

            ToolbarItem(placement: .primaryAction) {
                if model.phase.isBusy {
                    Button {
                        model.cancel()
                    } label: {
                        Label(AppLanguage.tr("Отмена", "Cancel"), systemImage: "xmark.circle")
                    }
                } else if model.env.pendingFiles == 0 && model.env.gmodPath != nil {
                    Button {
                        model.launchGmod()
                    } label: {
                        Label(AppLanguage.tr("Запустить", "Launch"), systemImage: "play.fill")
                    }
                } else {
                    Button {
                        model.installAndPatch()
                    } label: {
                        Label(AppLanguage.tr("Установить патч", "Patch"), systemImage: "arrow.down.circle")
                    }
                }
            }
            .visibilityPriority(.high)

            ToolbarItem(placement: .primaryAction) {
                Button {
                    model.showInspector.toggle()
                } label: {
                    Label(AppLanguage.tr("Журнал", "Log"), systemImage: "sidebar.right")
                }
                .help(AppLanguage.tr("Показать или скрыть панель журнала", "Toggle log inspector"))
            }
            .visibilityPriority(.init(higherThan: .high))
        }
        .alert(
            AppLanguage.tr("Не удалось выполнить операцию", "Operation Failed"),
            isPresented: Binding(
                get: { model.errorMessage != nil && model.phase == .failed },
                set: { if !$0 { model.errorMessage = nil } }
            )
        ) {
            Button(AppLanguage.tr("Открыть журнал", "Open Log")) {
                model.showInspector = true
            }
            Button(AppLanguage.tr("Открыть кэш", "Open Cache")) {
                model.openCacheFolder()
            }
            Button(AppLanguage.tr("Закрыть", "Close"), role: .cancel) {}
        } message: {
            Text(model.errorMessage ?? "")
        }
        .confirmationDialog(
            AppLanguage.tr("Завершить зависший GMod и очистить lock-файлы?", "Clean Exit Hung GMod & Clear Lockfiles?"),
            isPresented: $model.confirmFixHang,
            titleVisibility: .visible
        ) {
            Button(AppLanguage.tr("Выполнить", "Clean Exit"), role: .destructive) {
                model.performFixHang()
            }
            Button(AppLanguage.tr("Отмена", "Cancel"), role: .cancel) {}
        } message: {
            Text(AppLanguage.tr(
                "Будут завершены процессы gmod, hl2_osx и gmod Helper*, а также удалены SingletonLock/Cookie/Socket в ChromiumCache. Аддоны, конфиги и сохранения не затрагиваются.",
                "Terminates gmod, hl2_osx, and gmod Helper* processes and removes stale SingletonLock/Cookie/Socket files in ChromiumCache. Addons, configs, and saves are untouched."
            ))
        }
        .onAppear {
            model.bootstrap()
        }
    }

    private var mainScroll: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                headerSection

                if let newVersion = model.updateAvailableVersion {
                    noticeCard(
                        icon: "sparkles",
                        tint: .accentColor,
                        text: AppLanguage.tr(
                            "Доступна новая версия upstream: \(newVersion).",
                            "A newer upstream release is available: \(newVersion)."
                        ),
                        actionTitle: AppLanguage.tr("Открыть релизы", "Open Releases"),
                        action: { model.openReleasesPage() }
                    )
                }

                if let banner = model.noticeBanner {
                    noticeCard(
                        icon: "checkmark.circle",
                        tint: .green,
                        text: banner,
                        actionTitle: AppLanguage.tr("Скрыть", "Dismiss"),
                        action: { model.noticeBanner = nil }
                    )
                }

                if model.env.accessDeniedHint {
                    noticeCard(
                        icon: "lock.shield",
                        tint: .orange,
                        text: AppLanguage.tr(
                            "Нет доступа к папке Steam (возможны ограничения приватности macOS 27.3). Укажите папку вручную.",
                            "Cannot read Steam folder (check macOS 27.3 folder access). Choose the folder manually."
                        ),
                        actionTitle: AppLanguage.tr("Выбрать Steam…", "Choose Steam…"),
                        action: { model.chooseSteamFolder() }
                    )
                }

                if model.phase.isBusy {
                    LiveProgressView(logState: model.logState, phase: model.phase)
                }

                Form {
                    Section(AppLanguage.tr("Состояние установки", "Installation")) {
                        statusRow(
                            title: "Steam",
                            value: model.env.steamPath.map { ($0 as NSString).abbreviatingWithTildeInPath }
                                ?? AppLanguage.tr("Не найден", "Not found"),
                            ok: model.env.steamPath != nil
                        )

                        statusRow(
                            title: "Garry's Mod",
                            value: gmodStatusText,
                            ok: model.env.gmodPath != nil
                        )

                        if let branch = model.env.betaBranch {
                            let isSupported = branch == "x86-64"
                            statusRow(
                                title: AppLanguage.tr("Ветка Steam", "Beta Branch"),
                                value: isSupported ? branch : "\(branch) (\(AppLanguage.tr("нужна x86-64", "needs x86-64")))",
                                ok: isSupported
                            )
                        }

                        statusRow(
                            title: "Rosetta 2",
                            value: model.env.rosettaInstalled
                                ? AppLanguage.tr("Доступна", "Available")
                                : AppLanguage.tr("Не установлена", "Not installed"),
                            ok: model.env.rosettaInstalled
                        )
                    }

                    Section(AppLanguage.tr("Совместимость и стабильность", "Compatibility & Stability")) {
                        if let addons = model.env.addonsCount {
                            LabeledContent(AppLanguage.tr("Аддоны", "Addons")) {
                                Text("\(addons) · " + AppLanguage.tr("не затрагиваются", "untouched"))
                                    .foregroundStyle(.secondary)
                            }
                        }

                        LabeledContent(AppLanguage.tr("Процессы / lock-файлы", "Processes / Lockfiles")) {
                            let procCount = model.env.runningGmodPIDs.count
                            let lockCount = model.env.staleLockfiles
                            if procCount == 0 && lockCount == 0 {
                                Text(AppLanguage.tr("Чисто", "Clean"))
                                    .foregroundStyle(.green)
                            } else {
                                Text(AppLanguage.tr(
                                    "Процессы: \(procCount), lock: \(lockCount)",
                                    "Processes: \(procCount), locks: \(lockCount)"
                                ))
                                .foregroundStyle(.orange)
                            }
                        }

                        if let free = model.env.freeDiskBytes {
                            LabeledContent(AppLanguage.tr("Свободно на диске", "Free Disk Space")) {
                                Text(ByteCountFormatter.string(fromByteCount: Int64(min(free, UInt64(Int64.max))), countStyle: .file))
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }

                    Section(AppLanguage.tr("Быстрые параметры", "Quick Options")) {
                        Toggle(
                            AppLanguage.tr("Запускать Garry's Mod после установки", "Launch Garry's Mod after patching"),
                            isOn: Binding(
                                get: { model.settings.launchAfterPatch },
                                set: { model.settings.launchAfterPatch = $0; model.saveSettings() }
                            )
                        )
                        Toggle(
                            AppLanguage.tr("Применять тему SourceScheme и PT Mono", "Apply SourceScheme theme & PT Mono font"),
                            isOn: Binding(
                                get: { model.settings.applySourceScheme },
                                set: { model.settings.applySourceScheme = $0; model.saveSettings() }
                            )
                        )
                        Toggle(
                            AppLanguage.tr("Очищать ChromiumCache при установке", "Clear ChromiumCache during patching"),
                            isOn: Binding(
                                get: { model.settings.clearChromiumCache },
                                set: { model.settings.clearChromiumCache = $0; model.saveSettings() }
                            )
                        )
                    }

                    Section {
                        LabeledContent(AppLanguage.tr("Dev-мост в GMod", "Dev Bridge in GMod")) {
                            HStack(spacing: 8) {
                                Text(
                                    model.hotReloadBridgeInstalled
                                        ? AppLanguage.tr("Установлен", "Installed")
                                        : AppLanguage.tr("Не установлен", "Not installed")
                                )
                                .foregroundStyle(model.hotReloadBridgeInstalled ? .green : .secondary)

                                if model.env.gmodPath != nil {
                                    if model.hotReloadBridgeInstalled {
                                        Button(AppLanguage.tr("Удалить", "Remove")) {
                                            model.removeHotReloadBridge()
                                        }
                                    } else {
                                        Button(AppLanguage.tr("Установить", "Install")) {
                                            model.installHotReloadBridge()
                                        }
                                    }
                                }
                            }
                        }

                        Toggle(
                            AppLanguage.tr("Отслеживать изменения .lua (FSEvents)", "Watch .lua changes (FSEvents)"),
                            isOn: Binding(
                                get: { model.settings.luaHotReloadEnabled },
                                set: {
                                    model.settings.luaHotReloadEnabled = $0
                                    model.saveSettings()
                                    model.syncLuaWatcher()
                                }
                            )
                        )
                        .disabled(!model.hotReloadBridgeInstalled)

                        if let last = model.lastHotReloadStatus {
                            LabeledContent(AppLanguage.tr("Последняя перезагрузка", "Last Reload")) {
                                Text(last)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                        }
                    } header: {
                        Text(AppLanguage.tr("Lua Hot-Reload (обход бага autorefresh на macOS)", "Lua Hot-Reload (macOS autorefresh fix)"))
                    } footer: {
                        Text(AppLanguage.tr(
                            "Работает через FSEvents + CompileString: при сохранении .lua свежий код сразу выполняется в одиночной игре и на локальном listen-сервере без перезапуска.",
                            "Uses FSEvents + CompileString to execute freshly saved .lua files immediately in singleplayer and local listen servers."
                        ))
                    }
                }
                .formStyle(.grouped)
                .scrollDisabled(true)
            }
            .padding(.horizontal, 20)
            .padding(.top, 18)
            .padding(.bottom, 20)
        }
        .scrollEdgeEffectStyle(.soft, for: .all)
    }

    private var headerSection: some View {
        HStack(spacing: 14) {
            Image(systemName: statusIcon)
                .font(.system(size: 28, weight: .semibold))
                .foregroundStyle(statusColor)
                .frame(width: 44, height: 44)

            VStack(alignment: .leading, spacing: 3) {
                Text(model.phase.displayTitle)
                    .font(.title2.weight(.semibold))
                Text(headerSubtitle)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }

            Spacer()

            Text("v\(SystemInspector.localVersion)")
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
        }
    }

    private var headerSubtitle: String {
        if let pending = model.env.pendingFiles, let total = model.env.totalFiles {
            if pending == 0 {
                return AppLanguage.tr(
                    "Все \(total) файлов актуальны. Аддоны сохранены.",
                    "All \(total) files are up to date. Addons preserved."
                )
            }
            return AppLanguage.tr(
                "Требуется обновление \(pending) из \(total) файлов.",
                "\(pending) of \(total) files need patching."
            )
        }
        return AppLanguage.tr(
            "CEF 137 · H.264/AAC · macOS 27.3 Apple Silicon & Intel",
            "CEF 137 · H.264/AAC · macOS 27.3 Apple Silicon & Intel"
        )
    }

    private var gmodStatusText: String {
        guard let path = model.env.gmodPath else {
            return AppLanguage.tr("Не найден", "Not found")
        }
        return (path as NSString).abbreviatingWithTildeInPath
    }

    private var statusIcon: String {
        switch model.phase {
        case .done:
            return model.env.pendingFiles == 0 ? "checkmark.seal.fill" : "wrench.and.screwdriver.fill"
        case .failed:
            return "exclamationmark.triangle.fill"
        case .cancelled:
            return "xmark.circle.fill"
        case .idle:
            return "wrench.and.screwdriver"
        default:
            return "arrow.triangle.2.circlepath.circle.fill"
        }
    }

    private var statusColor: Color {
        switch model.phase {
        case .done: return .green
        case .failed: return .red
        case .cancelled: return .orange
        default: return .accentColor
        }
    }

    private func statusRow(title: String, value: String, ok: Bool) -> some View {
        LabeledContent(title) {
            HStack(spacing: 6) {
                Image(systemName: ok ? "checkmark.circle.fill" : "exclamationmark.circle.fill")
                    .foregroundStyle(ok ? .green : .orange)
                    .font(.caption)
                Text(value)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func noticeCard(
        icon: String,
        tint: Color,
        text: String,
        actionTitle: String,
        action: @escaping () -> Void
    ) -> some View {
        HStack(spacing: 10) {
            Image(systemName: icon)
                .foregroundStyle(tint)
            Text(text)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button(actionTitle, action: action)
                .buttonStyle(.glass)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
    }
}

private struct LiveProgressView: View {
    @ObservedObject var logState: LogState
    let phase: PatchPhase

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            let p = logState.progress
            if p.bytesTotal > 0 || p.total > 0 {
                HStack {
                    Text(p.label.isEmpty ? phase.displayTitle : p.label)
                        .font(.callout.weight(.medium))
                    Spacer()
                    Text(String(format: "%.0f%%", p.fraction * 100))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                ProgressView(value: p.fraction)
                    .progressViewStyle(.linear)
                if !p.detailText.isEmpty {
                    Text(p.detailText)
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            } else {
                HStack(spacing: 10) {
                    ProgressView()
                        .controlSize(.small)
                    Text(phase.displayTitle)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }
}

private struct BottomActionBar: View {
    @ObservedObject var model: AppModel
    @ObservedObject var logState: LogState

    var body: some View {
        GlassEffectContainer(spacing: 10) {
            HStack(spacing: 10) {
                Button {
                    logState.copyAll()
                } label: {
                    Label(
                        logState.copiedToast
                            ? AppLanguage.tr("Скопировано", "Copied")
                            : AppLanguage.tr("Копировать лог", "Copy Log"),
                        systemImage: logState.copiedToast ? "checkmark" : "doc.on.doc"
                    )
                }
                .buttonStyle(.glass)
                .buttonBorderShape(.capsule)
                .controlSize(.large)
                .disabled(logState.entries.isEmpty)

                if !model.env.runningGmodPIDs.isEmpty || model.env.staleLockfiles > 0 {
                    Button {
                        model.confirmFixHang = true
                    } label: {
                        Label(AppLanguage.tr("Снять зависание", "Fix Hang"), systemImage: "bolt.slash")
                    }
                    .buttonStyle(.glass)
                    .buttonBorderShape(.capsule)
                    .controlSize(.large)
                }

                Spacer()

                if model.phase.isBusy {
                    Button(AppLanguage.tr("Отмена", "Cancel")) {
                        model.cancel()
                    }
                    .buttonStyle(.glass)
                    .buttonBorderShape(.capsule)
                    .controlSize(.large)
                } else if model.env.pendingFiles == 0 && model.env.gmodPath != nil {
                    Button(AppLanguage.tr("Перепроверить", "Re-check")) {
                        model.checkOnly()
                    }
                    .buttonStyle(.glass)
                    .buttonBorderShape(.capsule)
                    .controlSize(.large)

                    Button {
                        model.launchGmod()
                    } label: {
                        Label(AppLanguage.tr("Запустить Garry's Mod", "Launch Garry's Mod"), systemImage: "play.fill")
                    }
                    .buttonStyle(.glassProminent)
                    .buttonBorderShape(.capsule)
                    .controlSize(.large)
                } else {
                    Button(AppLanguage.tr("Проверить", "Check")) {
                        model.checkOnly()
                    }
                    .buttonStyle(.glass)
                    .buttonBorderShape(.capsule)
                    .controlSize(.large)

                    Button {
                        model.installAndPatch()
                    } label: {
                        Label(AppLanguage.tr("Установить и пропатчить", "Install & Patch"), systemImage: "arrow.down.circle.fill")
                    }
                    .buttonStyle(.glassProminent)
                    .buttonBorderShape(.capsule)
                    .controlSize(.large)
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
    }
}

private struct LogInspectorView: View {
    @ObservedObject var logState: LogState

    private var filteredEntries: [LogEntry] {
        let query = logState.searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return logState.entries.filter { entry in
            switch logState.filter {
            case .all: break
            case .warnings:
                if entry.level != .warning && entry.level != .error { return false }
            case .errors:
                if entry.level != .error { return false }
            }
            if !query.isEmpty && !entry.text.lowercased().contains(query) {
                return false
            }
            return true
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            Picker("", selection: $logState.filter) {
                ForEach(LogFilter.allCases) { f in
                    Text(f.title).tag(f)
                }
            }
            .pickerStyle(.segmented)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)

            let rows = filteredEntries
            if rows.isEmpty {
                if !logState.searchText.isEmpty {
                    ContentUnavailableView.search(text: logState.searchText)
                } else {
                    ContentUnavailableView(
                        AppLanguage.tr("Журнал пуст", "No Log Entries"),
                        systemImage: "text.alignleft",
                        description: Text(AppLanguage.tr(
                            "Нажмите «Проверить» или «Установить и пропатчить».",
                            "Click Check or Install & Patch to start."
                        ))
                    )
                }
            } else {
                List(rows, selection: $logState.selectedEntryID) { entry in
                    LogRowView(entry: entry).equatable()
                }
                .listStyle(.inset)
            }
        }
        .searchable(
            text: $logState.searchText,
            placement: .sidebar,
            prompt: AppLanguage.tr("Поиск в журнале", "Filter log")
        )
    }
}

private struct LogRowView: View, Equatable {
    let entry: LogEntry

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(entry.timestamp)
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.tertiary)
            Text(entry.text)
                .font(.caption.monospaced())
                .foregroundStyle(color)
                .textSelection(.enabled)
        }
        .padding(.vertical, 1)
    }

    private var color: Color {
        switch entry.level {
        case .info: return .primary
        case .success: return .green
        case .warning: return .orange
        case .error: return .red
        case .accent: return .accentColor
        }
    }
}
