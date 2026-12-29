import Foundation
import AppKit

enum SettingsStore {
    private static let queue = DispatchQueue(label: "com.solsticegamestudios.gmodpatchtool.settings", qos: .utility)

    static var fileURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        return base.appendingPathComponent("GModPatchTool", isDirectory: true)
            .appendingPathComponent("settings.json")
    }

    static func load() -> AppSettings {
        let url = fileURL
        guard FileManager.default.fileExists(atPath: url.path) else {
            return AppSettings()
        }
        do {
            let data = try Data(contentsOf: url)
            return try JSONDecoder().decode(AppSettings.self, from: data)
        } catch {
            // Preserve corrupt file instead of silently discarding user data
            let backup = url.deletingLastPathComponent()
                .appendingPathComponent("settings.corrupt.\(Int(Date().timeIntervalSince1970)).json")
            try? FileManager.default.copyItem(at: url, to: backup)
            return AppSettings()
        }
    }

    static func save(_ settings: AppSettings) {
        queue.async {
            do {
                let url = fileURL
                let dir = url.deletingLastPathComponent()
                try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                let encoder = JSONEncoder()
                encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
                let data = try encoder.encode(settings)

                let tmp = dir.appendingPathComponent(".settings.\(ProcessInfo.processInfo.processIdentifier).tmp")
                try data.write(to: tmp, options: .atomic)
                try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: tmp.path)
                if FileManager.default.fileExists(atPath: url.path) {
                    _ = try FileManager.default.replaceItemAt(url, withItemAt: tmp)
                } else {
                    try FileManager.default.moveItem(at: tmp, to: url)
                }
            } catch {
                // Non-fatal persistence error
            }
        }
    }
}

enum SystemInspector {
    static let localVersion: String = {
        if let short = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String {
            return short.split(separator: ".").first.map(String.init) ?? "20260722"
        }
        return "20260722"
    }()

    static func findCoreBinary() -> URL? {
        if let bundleURL = Bundle.main.executableURL {
            let sibling = bundleURL.deletingLastPathComponent().appendingPathComponent("gmodpatchtool-core")
            if FileManager.default.isExecutableFile(atPath: sibling.path) {
                return sibling
            }
        }
        let fallback = URL(fileURLWithPath: "/Users/n300l/.gemini/antigravity/scratch/GModPatchTool/dist/GModPatchTool.app/Contents/MacOS/gmodpatchtool-core")
        return FileManager.default.isExecutableFile(atPath: fallback.path) ? fallback : nil
    }

    static func checkRosettaAvailable() -> Bool {
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/bin/arch")
        task.arguments = ["-x86_64", "/usr/bin/true"]
        task.standardOutput = Pipe()
        task.standardError = Pipe()
        do {
            try task.run()
            let deadline = Date().addingTimeInterval(3.0)
            while task.isRunning && Date() < deadline {
                Thread.sleep(forTimeInterval: 0.05)
            }
            if task.isRunning {
                task.terminate()
                return false
            }
            return task.terminationStatus == 0
        } catch {
            return false
        }
    }

    static func detectRunningGmod(gmodPath: String?) -> ([Int32], [String]) {
        var pids: [Int32] = []
        var names: [String] = []
        let normalizedRoot = gmodPath.map { URL(fileURLWithPath: $0).standardizedFileURL.path }

        for app in NSWorkspace.shared.runningApplications {
            let pid = app.processIdentifier
            let name = app.localizedName ?? ""
            let lower = name.lowercased()
            let exePath = app.executableURL?.standardizedFileURL.path

            let matchesName = lower == "gmod" || lower == "hl2_osx" || lower.hasPrefix("gmod helper")
            let matchesPath = normalizedRoot.flatMap { root in exePath?.hasPrefix(root) } ?? false

            if matchesName || matchesPath {
                pids.append(pid)
                names.append(name.isEmpty ? "gmod (\(pid))" : name)
            }
        }

        // Also scan via /bin/ps for headless helper processes that NSWorkspace omits
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/bin/ps")
        task.arguments = ["-ax", "-o", "pid=,comm="]
        let pipe = Pipe()
        task.standardOutput = pipe
        task.standardError = Pipe()
        if (try? task.run()) != nil {
            let data = pipe.fileHandleForReading.readDataToEndOfFile()
            task.waitUntilExit()
            if let text = String(data: data, encoding: .utf8) {
                for rawLine in text.split(separator: "\n") {
                    let line = rawLine.trimmingCharacters(in: .whitespaces)
                    guard let space = line.firstIndex(of: " ") else { continue }
                    let pidStr = String(line[..<space])
                    let comm = line[space...].trimmingCharacters(in: .whitespaces)
                    guard let pid = Int32(pidStr), !pids.contains(pid) else { continue }
                    let base = (comm as NSString).lastPathComponent.lowercased()
                    if base == "gmod" || base == "hl2_osx" || base.hasPrefix("gmod helper") {
                        pids.append(pid)
                        names.append((comm as NSString).lastPathComponent)
                    }
                }
            }
        }

        return (pids, names)
    }

    static func countStaleLockfiles(gmodPath: String?) -> Int {
        guard let gmodPath else { return 0 }
        let fm = FileManager.default
        var count = 0
        for cacheName in ["ChromiumCache", "ChromiumCacheMultirun"] {
            let dir = URL(fileURLWithPath: gmodPath).appendingPathComponent(cacheName)
            for lock in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
                let target = dir.appendingPathComponent(lock)
                if (try? fm.attributesOfItem(atPath: target.path)) != nil {
                    count += 1
                }
            }
        }
        return count
    }

    static func countAddons(gmodPath: String?) -> Int? {
        guard let gmodPath else { return nil }
        let addonsURL = URL(fileURLWithPath: gmodPath).appendingPathComponent("garrysmod/addons")
        guard let items = try? FileManager.default.contentsOfDirectory(atPath: addonsURL.path) else {
            return nil
        }
        return items.filter { !$0.hasPrefix(".") }.count
    }

    static func freeDiskBytes(atPath path: String?) -> UInt64? {
        let url = URL(fileURLWithPath: path ?? NSHomeDirectory())
        let vals = try? url.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey, .volumeAvailableCapacityKey])
        if let important = vals?.volumeAvailableCapacityForImportantUsage, important > 0 {
            return UInt64(important)
        }
        if let basic = vals?.volumeAvailableCapacity, basic > 0 {
            return UInt64(basic)
        }
        return nil
    }

    static func detectDefaultSteamPath(custom: String) -> (path: String?, accessDenied: Bool) {
        let fm = FileManager.default
        if !custom.trimmingCharacters(in: .whitespaces).isEmpty {
            let expanded = (custom as NSString).expandingTildeInPath
            let exists = fm.fileExists(atPath: expanded)
            return (exists ? expanded : nil, !exists)
        }
        let appSupport = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
        let steam = appSupport?.appendingPathComponent("Steam").path
        guard let steam else { return (nil, false) }
        if fm.isReadableFile(atPath: steam) {
            return (steam, false)
        }
        let exists = fm.fileExists(atPath: steam)
        return (nil, exists)
    }

    static func cleanExitAndUnlock(gmodPath: String?) -> (killed: Int, removedLocks: Int) {
        let (pids, _) = detectRunningGmod(gmodPath: gmodPath)
        var killed = 0

        for pid in pids {
            if kill(pid, SIGTERM) == 0 {
                killed += 1
            }
        }
        if !pids.isEmpty {
            Thread.sleep(forTimeInterval: 1.0)
            for pid in pids {
                if kill(pid, 0) == 0 {
                    _ = kill(pid, SIGKILL)
                }
            }
        }

        var removedLocks = 0
        if let gmodPath {
            let fm = FileManager.default
            for cacheName in ["ChromiumCache", "ChromiumCacheMultirun"] {
                let dir = URL(fileURLWithPath: gmodPath).appendingPathComponent(cacheName)
                for lock in ["SingletonLock", "SingletonCookie", "SingletonSocket"] {
                    let target = dir.appendingPathComponent(lock)
                    if (try? fm.attributesOfItem(atPath: target.path)) != nil {
                        if (try? fm.removeItem(at: target)) != nil {
                            removedLocks += 1
                        }
                    }
                }
            }
        }

        return (killed, removedLocks)
    }

    static func fetchRemoteVersion() async -> String? {
        guard let url = URL(string: "https://raw.githubusercontent.com/solsticegamestudios/GModPatchTool/refs/heads/files/version.txt") else {
            return nil
        }
        var request = URLRequest(url: url)
        request.timeoutInterval = 8
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            guard let http = response as? HTTPURLResponse, http.statusCode == 200 else { return nil }
            let raw = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
            guard let raw, !raw.isEmpty, raw.allSatisfy(\.isNumber) else { return nil }
            return raw
        } catch {
            return nil
        }
    }
}

final class PatchRunner: @unchecked Sendable {
    private let lock = NSLock()
    private var process: Process?
    private var cancelled = false

    func run(
        coreURL: URL,
        settings: AppSettings,
        checkOnly: Bool,
        onEvent: @escaping @Sendable (CoreEvent) -> Void
    ) {
        var args = ["--json-events", "--skip-exit-prompt"]
        if checkOnly { args.append("--check-only") }
        let trimmedSteam = settings.customSteamPath.trimmingCharacters(in: .whitespaces)
        if !trimmedSteam.isEmpty {
            args.append(contentsOf: ["--steam-path", (trimmedSteam as NSString).expandingTildeInPath])
        }
        if !settings.applySourceScheme { args.append("--no-sourcescheme") }
        if !settings.clearChromiumCache { args.append("--skip-clear-chromiumcache") }
        if !settings.prewarmRosetta { args.append("--skip-rosetta-prewarm") }
        if settings.disableCache { args.append("--disable-cache") }
        if settings.noSystemProxy { args.append("--no-system-proxy") }
        if settings.ignoreGmodRunning { args.append("--ignore-gmod-running") }
        if !checkOnly && settings.launchAfterPatch { args.append("--launch-gmod") }

        let proc = Process()
        proc.executableURL = coreURL
        proc.arguments = args
        let stdout = Pipe()
        let stderr = Pipe()
        proc.standardOutput = stdout
        proc.standardError = stderr

        lock.lock()
        cancelled = false
        process = proc
        lock.unlock()

        let decoder = JSONSerialization.self
        var buffer = Data()

        stdout.fileHandleForReading.readabilityHandler = { handle in
            let chunk = handle.availableData
            if chunk.isEmpty { return }
            buffer.append(chunk)
            while let nl = buffer.firstIndex(of: 0x0A) {
                let lineData = buffer[..<nl]
                buffer.removeSubrange(...nl)
                guard !lineData.isEmpty,
                      let obj = try? decoder.jsonObject(with: Data(lineData)) as? [String: Any],
                      let type = obj["type"] as? String else {
                    continue
                }
                Self.dispatch(type: type, obj: obj, onEvent: onEvent)
            }
        }

        stderr.fileHandleForReading.readabilityHandler = { handle in
            let chunk = handle.availableData
            if chunk.isEmpty { return }
            if let text = String(data: chunk, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
               !text.isEmpty {
                onEvent(.log(level: .warning, text: text))
            }
        }

        var finishedSent = false
        do {
            try proc.run()
            proc.waitUntilExit()
        } catch {
            stdout.fileHandleForReading.readabilityHandler = nil
            stderr.fileHandleForReading.readabilityHandler = nil
            onEvent(.finished(ok: false, error: error.localizedDescription))
            finishedSent = true
        }

        stdout.fileHandleForReading.readabilityHandler = nil
        stderr.fileHandleForReading.readabilityHandler = nil

        // Drain any remaining stdout buffer
        let tail = stdout.fileHandleForReading.readDataToEndOfFile()
        if !tail.isEmpty {
            buffer.append(tail)
        }
        while let nl = buffer.firstIndex(of: 0x0A) {
            let lineData = buffer[..<nl]
            buffer.removeSubrange(...nl)
            if !lineData.isEmpty,
               let obj = try? decoder.jsonObject(with: Data(lineData)) as? [String: Any],
               let type = obj["type"] as? String {
                if type == "finished" { finishedSent = true }
                Self.dispatch(type: type, obj: obj, onEvent: onEvent)
            }
        }

        lock.lock()
        let wasCancelled = cancelled
        process = nil
        lock.unlock()

        if !finishedSent {
            if wasCancelled {
                onEvent(.finished(ok: false, error: AppLanguage.tr("Операция отменена.", "Operation cancelled.")))
            } else if proc.terminationStatus == 0 {
                onEvent(.finished(ok: true, error: nil))
            } else {
                onEvent(.finished(ok: false, error: AppLanguage.tr("Процесс завершился с кодом \(proc.terminationStatus).", "Core exited with status \(proc.terminationStatus).")))
            }
        }
    }

    func cancel() {
        lock.lock()
        cancelled = true
        let proc = process
        lock.unlock()
        guard let proc, proc.isRunning else { return }
        proc.terminate()
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 2.0) {
            if proc.isRunning {
                kill(proc.processIdentifier, SIGKILL)
            }
        }
    }

    private static func dispatch(
        type: String,
        obj: [String: Any],
        onEvent: @escaping @Sendable (CoreEvent) -> Void
    ) {
        switch type {
        case "log":
            let rawLevel = (obj["level"] as? String) ?? "info"
            let text = (obj["text"] as? String) ?? ""
            let level = LogLevel(rawValue: rawLevel) ?? .info
            onEvent(.log(level: level, text: text))
        case "phase":
            let raw = (obj["phase"] as? String) ?? ""
            let phase = PatchPhase(rawValue: raw) ?? .starting
            onEvent(.phase(phase))
        case "progress":
            let p = ProgressData(
                label: (obj["label"] as? String) ?? "",
                done: (obj["done"] as? Int) ?? 0,
                total: (obj["total"] as? Int) ?? 0,
                bytesDone: (obj["bytes_done"] as? NSNumber)?.uint64Value ?? 0,
                bytesTotal: (obj["bytes_total"] as? NSNumber)?.uint64Value ?? 0,
                bps: (obj["bps"] as? Double) ?? 0
            )
            onEvent(.progress(p))
        case "gmod_path":
            if let path = obj["path"] as? String {
                onEvent(.gmodPath(path))
            }
        case "cache_path":
            if let path = obj["path"] as? String {
                onEvent(.cachePath(path))
            }
        case "summary":
            let pending = (obj["pending"] as? Int) ?? 0
            let total = (obj["total"] as? Int) ?? 0
            let branch = (obj["branch"] as? String) ?? ""
            onEvent(.summary(pending: pending, total: total, branch: branch))
        case "finished":
            let ok = (obj["ok"] as? Bool) ?? false
            let err = obj["error"] as? String
            onEvent(.finished(ok: ok, error: err))
        default:
            break
        }
    }
}

@MainActor
final class LogState: ObservableObject {
    @Published var entries: [LogEntry] = []
    @Published var progress = ProgressData()
    @Published var filter: LogFilter = .all
    @Published var searchText: String = ""
    @Published var selectedEntryID: Int?
    @Published var copiedToast: Bool = false

    private var nextID = 1
    private let maxEntries = 2000
    private static let formatter: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss"
        return f
    }()

    func append(level: LogLevel, text: String) {
        let clean = text.trimmingCharacters(in: .newlines)
        guard !clean.isEmpty else { return }
        if entries.count >= maxEntries {
            entries.removeFirst(entries.count - maxEntries + 1)
        }
        let entry = LogEntry(
            id: nextID,
            level: level,
            text: clean,
            timestamp: Self.formatter.string(from: Date())
        )
        nextID += 1
        entries.append(entry)
    }

    func clear() {
        entries.removeAll()
        selectedEntryID = nil
        progress = ProgressData()
    }

    func copyAll() {
        let joined = entries.map { "[\($0.timestamp)] \($0.text)" }.joined(separator: "\n")
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(joined, forType: .string)
        copiedToast = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.8))
            copiedToast = false
        }
    }
}

@MainActor
final class AppModel: ObservableObject {
    @Published var settings: AppSettings
    @Published var phase: PatchPhase = .idle
    @Published var env = EnvironmentSnapshot()
    @Published var errorMessage: String?
    @Published var cachePath: String?
    @Published var showInspector: Bool = false
    @Published var confirmFixHang: Bool = false
    @Published var updateAvailableVersion: String?
    @Published var noticeBanner: String?
    @Published var hotReloadBridgeInstalled: Bool = false
    @Published var lastHotReloadStatus: String?

    let logState = LogState()
    private let runner = PatchRunner()
    private var luaWatcher: LuaFSEventsWatcher?
    private var didBootstrap = false

    init() {
        self.settings = SettingsStore.load()
    }

    func saveSettings() {
        SettingsStore.save(settings)
    }

    func bootstrap() {
        guard !didBootstrap else { return }
        didBootstrap = true
        refreshEnvironment()
        if settings.autoCheckOnLaunch {
            checkOnly()
        }
        if settings.autoCheckUpdates {
            Task {
                if let remote = await SystemInspector.fetchRemoteVersion(),
                   let r = Int(remote),
                   let l = Int(SystemInspector.localVersion),
                   r > l {
                    self.updateAvailableVersion = remote
                }
            }
        }
    }

    func refreshEnvironment() {
        let custom = settings.customSteamPath
        let currentGmod = env.gmodPath
        Task.detached(priority: .utility) {
            let steam = SystemInspector.detectDefaultSteamPath(custom: custom)
            let rosetta = SystemInspector.checkRosettaAvailable()
            let (pids, names) = SystemInspector.detectRunningGmod(gmodPath: currentGmod)
            let locks = SystemInspector.countStaleLockfiles(gmodPath: currentGmod)
            let free = SystemInspector.freeDiskBytes(atPath: currentGmod ?? steam.path)
            let addons = SystemInspector.countAddons(gmodPath: currentGmod)

            await MainActor.run {
                self.env.steamPath = steam.path
                self.env.accessDeniedHint = steam.accessDenied
                self.env.rosettaInstalled = rosetta
                self.env.runningGmodPIDs = pids
                self.env.runningGmodNames = names
                self.env.staleLockfiles = locks
                self.env.freeDiskBytes = free
                if let addons { self.env.addonsCount = addons }
                self.hotReloadBridgeInstalled = LuaHotReloadBridge.isInstalled(gmodPath: currentGmod)
                self.syncLuaWatcher()
            }
        }
    }

    func checkOnly() {
        startCore(checkOnly: true)
    }

    func installAndPatch() {
        startCore(checkOnly: false)
    }

    func cancel() {
        runner.cancel()
        Haptics.perform(.generic, enabled: settings.hapticsEnabled)
    }

    private func startCore(checkOnly: Bool) {
        guard !phase.isBusy else { return }
        guard let coreURL = SystemInspector.findCoreBinary() else {
            phase = .failed
            errorMessage = AppLanguage.tr(
                "Не найден встроенный движок gmodpatchtool-core внутри пакета приложения.",
                "Embedded gmodpatchtool-core engine was not found inside the app bundle."
            )
            return
        }

        errorMessage = nil
        noticeBanner = nil
        logState.clear()
        phase = checkOnly ? .checking : .starting

        let currentSettings = settings
        let runnerRef = runner
        Task.detached(priority: .userInitiated) {
            runnerRef.run(coreURL: coreURL, settings: currentSettings, checkOnly: checkOnly) { event in
                Task { @MainActor in
                    self.handle(event, wasCheckOnly: checkOnly)
                }
            }
        }
    }

    private func handle(_ event: CoreEvent, wasCheckOnly: Bool) {
        switch event {
        case .log(let level, let text):
            logState.append(level: level, text: text)
        case .phase(let newPhase):
            phase = newPhase
            if newPhase == .failed {
                showInspector = true
            }
        case .progress(let data):
            logState.progress = data
        case .gmodPath(let path):
            env.gmodPath = path
            env.addonsCount = SystemInspector.countAddons(gmodPath: path)
            env.staleLockfiles = SystemInspector.countStaleLockfiles(gmodPath: path)
            env.freeDiskBytes = SystemInspector.freeDiskBytes(atPath: path)
            hotReloadBridgeInstalled = LuaHotReloadBridge.isInstalled(gmodPath: path)
            syncLuaWatcher()
        case .cachePath(let path):
            cachePath = path
        case .summary(let pending, let total, let branch):
            env.pendingFiles = pending
            env.totalFiles = total
            env.betaBranch = branch
        case .finished(let ok, let error):
            logState.progress = ProgressData()
            if ok {
                phase = .done
                if !wasCheckOnly {
                    env.pendingFiles = 0
                }
                Haptics.perform(.levelChange, enabled: settings.hapticsEnabled)
                refreshEnvironment()
            } else {
                phase = error?.lowercased().contains("cancel") == true ? .cancelled : .failed
                errorMessage = error
                if phase == .failed {
                    showInspector = true
                }
                refreshEnvironment()
            }
        }
    }

    func performFixHang() {
        let gmodPath = env.gmodPath
        Task.detached(priority: .userInitiated) {
            let result = SystemInspector.cleanExitAndUnlock(gmodPath: gmodPath)
            await MainActor.run {
                Haptics.perform(.alignment, enabled: self.settings.hapticsEnabled)
                self.noticeBanner = AppLanguage.tr(
                    "Завершено процессов: \(result.killed), удалено зависших lock-файлов CEF: \(result.removedLocks).",
                    "Terminated processes: \(result.killed), cleared stale CEF lockfiles: \(result.removedLocks)."
                )
                self.refreshEnvironment()
            }
        }
    }

    func launchGmod() {
        guard let url = URL(string: "steam://rungameid/4000") else { return }
        NSWorkspace.shared.open(url)
        Haptics.perform(.generic, enabled: settings.hapticsEnabled)
    }

    func openGmodFolder() {
        guard let path = env.gmodPath else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: path))
    }

    func openCacheFolder() {
        if let cachePath {
            NSWorkspace.shared.open(URL(fileURLWithPath: cachePath))
            return
        }
        if let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first {
            let dir = caches.appendingPathComponent("GModPatchTool")
            NSWorkspace.shared.open(FileManager.default.fileExists(atPath: dir.path) ? dir : caches)
        }
    }

    func openReleasesPage() {
        if let url = URL(string: "https://github.com/solsticegamestudios/GModPatchTool/releases") {
            NSWorkspace.shared.open(url)
        }
    }

    func chooseSteamFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = AppLanguage.tr("Выбрать", "Choose")
        panel.message = AppLanguage.tr(
            "Выберите корневую папку установки Steam (не SteamLibrary).",
            "Choose the Steam installation directory (not a SteamLibrary folder)."
        )
        if panel.runModal() == .OK, let url = panel.url {
            settings.customSteamPath = url.path
            saveSettings()
            refreshEnvironment()
            checkOnly()
        }
    }

    func chooseHotReloadFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = AppLanguage.tr("Выбрать", "Choose")
        panel.message = AppLanguage.tr(
            "Выберите папку аддона или garrysmod/addons для отслеживания .lua.",
            "Choose an addon folder or garrysmod/addons to watch for .lua changes."
        )
        if panel.runModal() == .OK, let url = panel.url {
            settings.luaHotReloadPath = url.path
            saveSettings()
            syncLuaWatcher()
        }
    }

    func installHotReloadBridge() {
        guard let gmodPath = env.gmodPath else { return }
        do {
            try LuaHotReloadBridge.install(gmodPath: gmodPath)
            hotReloadBridgeInstalled = true
            noticeBanner = AppLanguage.tr(
                "Мост Lua Hot-Reload установлен в garrysmod/addons/gmodpatchtool_hotreload.",
                "Lua Hot-Reload bridge installed in garrysmod/addons/gmodpatchtool_hotreload."
            )
            Haptics.perform(.alignment, enabled: settings.hapticsEnabled)
            syncLuaWatcher()
        } catch {
            errorMessage = error.localizedDescription
            phase = .failed
        }
    }

    func removeHotReloadBridge() {
        guard let gmodPath = env.gmodPath else { return }
        do {
            settings.luaHotReloadEnabled = false
            saveSettings()
            syncLuaWatcher()
            try LuaHotReloadBridge.remove(gmodPath: gmodPath)
            hotReloadBridgeInstalled = false
            lastHotReloadStatus = nil
            noticeBanner = AppLanguage.tr(
                "Мост Lua Hot-Reload удалён.",
                "Lua Hot-Reload bridge removed."
            )
        } catch {
            errorMessage = error.localizedDescription
            phase = .failed
        }
    }

    func syncLuaWatcher() {
        luaWatcher?.stop()
        luaWatcher = nil

        guard settings.luaHotReloadEnabled,
              let gmodPath = env.gmodPath,
              LuaHotReloadBridge.isInstalled(gmodPath: gmodPath) else {
            return
        }

        let targetPath: String
        if !settings.luaHotReloadPath.trimmingCharacters(in: .whitespaces).isEmpty {
            targetPath = settings.luaHotReloadPath
        } else {
            targetPath = URL(fileURLWithPath: gmodPath).appendingPathComponent("garrysmod/addons").path
        }

        guard FileManager.default.fileExists(atPath: targetPath) else { return }

        luaWatcher = LuaFSEventsWatcher(gmodPath: gmodPath, watchPath: targetPath) { [weak self] luaPath, realm in
            let stamp = DateFormatter.localizedString(from: Date(), dateStyle: .none, timeStyle: .medium)
            Task { @MainActor [weak self] in
                guard let self else { return }
                let msg = "[\(stamp)] \(realm.rawValue.uppercased()): \(luaPath)"
                self.lastHotReloadStatus = msg
                self.logState.append(level: .accent, text: "HotReload \(msg)")
            }
        }
    }
}
