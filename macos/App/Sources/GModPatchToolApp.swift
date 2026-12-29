import SwiftUI

@main
struct GModPatchToolApp: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        Window("GModPatchTool", id: "main") {
            ContentView(model: model)
                .frame(minWidth: 540, idealWidth: 660, minHeight: 420, idealHeight: 500)
        }
        .windowToolbarStyle(.unified)
        .windowBackgroundDragBehavior(.enabled)
        .defaultSize(width: 660, height: 500)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button(AppLanguage.tr("Проверить файлы", "Check Files")) {
                    model.checkOnly()
                }
                .keyboardShortcut("r", modifiers: [.command])
                .disabled(model.phase.isBusy)

                Button(AppLanguage.tr("Установить и пропатчить", "Install & Patch")) {
                    model.installAndPatch()
                }
                .keyboardShortcut(.return, modifiers: [.command])
                .disabled(model.phase.isBusy)

                Divider()

                Button(AppLanguage.tr("Снять зависание GMod…", "Fix Hung GMod…")) {
                    model.confirmFixHang = true
                }
                .keyboardShortcut("k", modifiers: [.command, .shift])
                .disabled(model.phase.isBusy)

                Button(AppLanguage.tr("Запустить Garry's Mod", "Launch Garry's Mod")) {
                    model.launchGmod()
                }
                .keyboardShortcut("l", modifiers: [.command])
            }

            CommandGroup(after: .pasteboard) {
                Button(AppLanguage.tr("Копировать журнал", "Copy Log")) {
                    model.logState.copyAll()
                }
                .keyboardShortcut("c", modifiers: [.command, .shift])
                .disabled(model.logState.entries.isEmpty)
            }

            CommandGroup(after: .toolbar) {
                Button(AppLanguage.tr("Показать / скрыть журнал", "Toggle Log Inspector")) {
                    model.showInspector.toggle()
                }
                .keyboardShortcut("i", modifiers: [.command, .option])
            }
        }

        Settings {
            SettingsView(model: model)
        }
    }
}
