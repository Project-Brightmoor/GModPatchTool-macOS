import SwiftUI

struct SettingsView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        TabView {
            Tab(AppLanguage.tr("Основные", "General"), systemImage: "gearshape") {
                Form {
                    Section(AppLanguage.tr("Steam", "Steam")) {
                        LabeledContent(AppLanguage.tr("Папка Steam", "Steam Folder")) {
                            Text(
                                model.settings.customSteamPath.isEmpty
                                    ? AppLanguage.tr("Автоопределение", "Automatic")
                                    : (model.settings.customSteamPath as NSString).abbreviatingWithTildeInPath
                            )
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .foregroundStyle(.secondary)
                        }
                        HStack {
                            Button(AppLanguage.tr("Выбрать вручную…", "Choose Folder…")) {
                                model.chooseSteamFolder()
                            }
                            if !model.settings.customSteamPath.isEmpty {
                                Button(AppLanguage.tr("Сбросить", "Reset")) {
                                    model.settings.customSteamPath = ""
                                    model.saveSettings()
                                    model.refreshEnvironment()
                                }
                            }
                        }
                    }

                    Section(AppLanguage.tr("Поведение", "Behavior")) {
                        Toggle(
                            AppLanguage.tr("Проверять файлы при запуске", "Check files on launch"),
                            isOn: binding(\.autoCheckOnLaunch)
                        )
                        Toggle(
                            AppLanguage.tr("Проверять обновления upstream", "Check for upstream updates"),
                            isOn: binding(\.autoCheckUpdates)
                        )
                        Toggle(
                            AppLanguage.tr("Запускать Garry's Mod после патча", "Launch Garry's Mod after patching"),
                            isOn: binding(\.launchAfterPatch)
                        )
                        Toggle(
                            AppLanguage.tr("Тактильный отклик трекпада", "Trackpad haptic feedback"),
                            isOn: binding(\.hapticsEnabled)
                        )
                    }
                }
                .formStyle(.grouped)
            }
            .help(Text(AppLanguage.tr("Основные настройки", "General settings")))

            Tab(AppLanguage.tr("Патчинг", "Patching"), systemImage: "wrench.and.screwdriver") {
                Form {
                    Section {
                        Toggle(
                            AppLanguage.tr("Применять SourceScheme и шрифт PT Mono", "Apply SourceScheme & PT Mono font"),
                            isOn: binding(\.applySourceScheme)
                        )
                        Toggle(
                            AppLanguage.tr("Очищать ChromiumCache и chromium.log", "Clear ChromiumCache & chromium.log"),
                            isOn: binding(\.clearChromiumCache)
                        )
                        Toggle(
                            AppLanguage.tr("Прогревать Rosetta 2 для пропатченных библиотек", "Pre-warm Rosetta 2 for patched libraries"),
                            isOn: binding(\.prewarmRosetta)
                        )
                    } header: {
                        Text(AppLanguage.tr("Компоненты", "Components"))
                    } footer: {
                        Text(AppLanguage.tr(
                            "Даже при выключенной очистке кэша удаляются зависшие lock-файлы Singleton*.",
                            "Stale Singleton* lockfiles are still removed even when cache clearing is disabled."
                        ))
                    }

                    Section(AppLanguage.tr("Lua Hot-Reload", "Lua Hot-Reload")) {
                        LabeledContent(AppLanguage.tr("Отслеживаемая папка", "Watched Folder")) {
                            Text(
                                model.settings.luaHotReloadPath.isEmpty
                                    ? AppLanguage.tr("garrysmod/addons (по умолчанию)", "garrysmod/addons (default)")
                                    : (model.settings.luaHotReloadPath as NSString).abbreviatingWithTildeInPath
                            )
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .foregroundStyle(.secondary)
                        }
                        HStack {
                            Button(AppLanguage.tr("Выбрать папку…", "Choose Folder…")) {
                                model.chooseHotReloadFolder()
                            }
                            if !model.settings.luaHotReloadPath.isEmpty {
                                Button(AppLanguage.tr("Сбросить", "Reset")) {
                                    model.settings.luaHotReloadPath = ""
                                    model.saveSettings()
                                    model.syncLuaWatcher()
                                }
                            }
                        }
                    }
                }
                .formStyle(.grouped)
            }
            .help(Text(AppLanguage.tr("Параметры патчинга", "Patching options")))

            Tab(AppLanguage.tr("Дополнительно", "Advanced"), systemImage: "slider.horizontal.3") {
                Form {
                    Section(AppLanguage.tr("Сеть и кэш", "Network & Cache")) {
                        Toggle(
                            AppLanguage.tr("Отключить системный прокси", "Disable system proxy"),
                            isOn: binding(\.noSystemProxy)
                        )
                        Toggle(
                            AppLanguage.tr("Перекачивать файлы без кэша", "Redownload without cache"),
                            isOn: binding(\.disableCache)
                        )
                        Toggle(
                            AppLanguage.tr("Игнорировать запущенный Garry's Mod", "Ignore running Garry's Mod"),
                            isOn: binding(\.ignoreGmodRunning)
                        )
                        Button(AppLanguage.tr("Открыть папку кэша", "Open Cache Folder")) {
                            model.openCacheFolder()
                        }
                    }

                    Section(AppLanguage.tr("Совместимость с аддонами", "Addon Compatibility")) {
                        Text(AppLanguage.tr(
                            "В CEF 137 включена изоляция сайтов (Site Isolation): Lua-аддоны должны вызывать DHTML:AddFunction и RunJavascript в OnBeginLoadingDocument или позже. Папки addons, cfg, data и workshop не изменяются.",
                            "CEF 137 enables Site Isolation: Lua addons must call DHTML:AddFunction and RunJavascript in OnBeginLoadingDocument or later. Your addons, cfg, data, and workshop folders are untouched."
                        ))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    }
                }
                .formStyle(.grouped)
            }
            .help(Text(AppLanguage.tr("Дополнительные параметры", "Advanced options")))
        }
        .frame(width: 520)
        .frame(minHeight: 280)
    }

    private func binding(_ keyPath: WritableKeyPath<AppSettings, Bool>) -> Binding<Bool> {
        Binding(
            get: { model.settings[keyPath: keyPath] },
            set: {
                model.settings[keyPath: keyPath] = $0
                model.saveSettings()
            }
        )
    }
}
