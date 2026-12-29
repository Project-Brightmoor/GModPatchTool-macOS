import Foundation
import AppKit

enum AppLanguage {
    static var isRussian: Bool {
        Locale.preferredLanguages.first?.hasPrefix("ru") ?? false
    }

    static func tr(_ ru: String, _ en: String) -> String {
        isRussian ? ru : en
    }
}

enum PatchPhase: String, Equatable {
    case idle
    case checking
    case starting = "Starting"
    case checkingSteam = "CheckingSteam"
    case checkingFiles = "CheckingFiles"
    case downloading = "Downloading"
    case patching = "Patching"
    case permissions = "Permissions"
    case rosettaPrewarm = "RosettaPrewarm"
    case cleaningCache = "CleaningCache"
    case done = "Done"
    case failed = "Failed"
    case cancelled = "Cancelled"

    var isBusy: Bool {
        switch self {
        case .checking, .starting, .checkingSteam, .checkingFiles,
             .downloading, .patching, .permissions, .rosettaPrewarm, .cleaningCache:
            return true
        case .idle, .done, .failed, .cancelled:
            return false
        }
    }

    var displayTitle: String {
        switch self {
        case .idle: return AppLanguage.tr("Готово к проверке", "Ready to Check")
        case .checking: return AppLanguage.tr("Проверка установки…", "Checking Installation…")
        case .starting: return AppLanguage.tr("Подготовка…", "Preparing…")
        case .checkingSteam: return AppLanguage.tr("Поиск Steam и GMod…", "Locating Steam & GMod…")
        case .checkingFiles: return AppLanguage.tr("Проверка целостности…", "Verifying Files…")
        case .downloading: return AppLanguage.tr("Загрузка патчей…", "Downloading Patches…")
        case .patching: return AppLanguage.tr("Применение патчей…", "Applying Patches…")
        case .permissions: return AppLanguage.tr("Настройка прав…", "Updating Permissions…")
        case .rosettaPrewarm: return AppLanguage.tr("Прогрев Rosetta 2…", "Pre-warming Rosetta 2…")
        case .cleaningCache: return AppLanguage.tr("Очистка кэша CEF…", "Cleaning CEF Cache…")
        case .done: return AppLanguage.tr("Готово", "Up to Date")
        case .failed: return AppLanguage.tr("Ошибка", "Error")
        case .cancelled: return AppLanguage.tr("Отменено", "Cancelled")
        }
    }
}

enum LogLevel: String, Equatable, CaseIterable, Identifiable {
    case info
    case success
    case warning
    case error
    case accent

    var id: String { rawValue }
}

enum LogFilter: String, CaseIterable, Identifiable {
    case all
    case warnings
    case errors

    var id: String { rawValue }

    var title: String {
        switch self {
        case .all: return AppLanguage.tr("Все", "All")
        case .warnings: return AppLanguage.tr("Предупреждения", "Warnings")
        case .errors: return AppLanguage.tr("Ошибки", "Errors")
        }
    }
}

struct LogEntry: Identifiable, Equatable {
    let id: Int
    let level: LogLevel
    let text: String
    let timestamp: String
}

struct ProgressData: Equatable {
    var label: String = ""
    var done: Int = 0
    var total: Int = 0
    var bytesDone: UInt64 = 0
    var bytesTotal: UInt64 = 0
    var bps: Double = 0

    var fraction: Double {
        if bytesTotal > 0 {
            return min(1.0, max(0.0, Double(bytesDone) / Double(bytesTotal)))
        }
        if total > 0 {
            return min(1.0, max(0.0, Double(done) / Double(total)))
        }
        return 0
    }

    var detailText: String {
        if bytesTotal > 0 {
            let doneMiB = Double(bytesDone) / 1_048_576.0
            let totalMiB = Double(bytesTotal) / 1_048_576.0
            let speedMiB = bps / 1_048_576.0
            return String(format: "%d/%d · %.1f / %.1f MiB (%.1f MiB/s)", done, total, doneMiB, totalMiB, speedMiB)
        }
        if total > 0 {
            return "\(done)/\(total)"
        }
        return ""
    }
}

struct AppSettings: Codable, Equatable {
    var customSteamPath: String = ""
    var launchAfterPatch: Bool = false
    var applySourceScheme: Bool = true
    var clearChromiumCache: Bool = true
    var prewarmRosetta: Bool = true
    var disableCache: Bool = false
    var noSystemProxy: Bool = false
    var ignoreGmodRunning: Bool = false
    var autoCheckOnLaunch: Bool = true
    var autoCheckUpdates: Bool = true
    var hapticsEnabled: Bool = true
    var luaHotReloadEnabled: Bool = false
    var luaHotReloadPath: String = ""
}

struct EnvironmentSnapshot: Equatable {
    var steamPath: String?
    var gmodPath: String?
    var betaBranch: String?
    var pendingFiles: Int?
    var totalFiles: Int?
    var rosettaInstalled: Bool = false
    var runningGmodPIDs: [Int32] = []
    var runningGmodNames: [String] = []
    var staleLockfiles: Int = 0
    var freeDiskBytes: UInt64?
    var addonsCount: Int?
    var remoteVersion: String?
    var accessDeniedHint: Bool = false
}

enum CoreEvent {
    case log(level: LogLevel, text: String)
    case phase(PatchPhase)
    case progress(ProgressData)
    case gmodPath(String)
    case cachePath(String)
    case summary(pending: Int, total: Int, branch: String)
    case finished(ok: Bool, error: String?)
}

enum Haptics {
    static func perform(_ pattern: NSHapticFeedbackManager.FeedbackPattern, enabled: Bool) {
        guard enabled else { return }
        NSHapticFeedbackManager.defaultPerformer.perform(pattern, performanceTime: .now)
    }
}
