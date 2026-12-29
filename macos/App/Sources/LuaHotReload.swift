import Foundation
import CoreServices

enum LuaRealm: String {
    case server = "sv"
    case client = "cl"
    case shared = "sh"

    static func infer(from relativePath: String) -> LuaRealm {
        let lower = relativePath.lowercased()
        let base = (lower as NSString).lastPathComponent
        if lower.contains("/autorun/server/") || lower.contains("/server/") || base.hasPrefix("sv_") {
            return .server
        }
        if lower.contains("/autorun/client/") || lower.contains("/client/") || base.hasPrefix("cl_") {
            return .client
        }
        return .shared
    }
}

enum LuaHotReloadBridge {
    static let addonFolderName = "gmodpatchtool_hotreload"
    static let dataFileName = "gmodpatchtool_hotreload.json"

    static let bridgeLuaSource = """
    -- GModPatchTool macOS Lua Hot-Reload dev bridge (optional, opt-in)
    -- Only reloads files written by the local GModPatchTool FSEvents watcher.
    local DATA_FILE = "gmodpatchtool_hotreload.json"
    local NET_MSG = "GMPT_HotReload"
    local lastSeq = 0

    local function runPayload(payload)
        if not istable(payload) or not isstring(payload.lua_path) then return end
        local code = isstring(payload.code) and payload.code or nil
        if (not code or code == "") and isstring(payload.game_path) then
            code = file.Read(payload.game_path, "GAME")
        end
        if not code then
            if isstring(payload.lua_path) then
                include(payload.lua_path)
            end
            return
        end

        local compiled = CompileString(code, payload.lua_path, false)
        if isstring(compiled) then
            ErrorNoHalt("[GModPatchTool HotReload] Compile error in " .. payload.lua_path .. ": " .. compiled .. "\\n")
            return
        end
        if not isfunction(compiled) then return end

        local ok, err = xpcall(compiled, debug.traceback)
        if not ok then
            ErrorNoHalt("[GModPatchTool HotReload] Runtime error in " .. payload.lua_path .. ":\\n" .. tostring(err) .. "\\n")
            return
        end

        local realm = SERVER and "SV" or "CL"
        MsgC(Color(35, 135, 237), "[HotReload:" .. realm .. "] ", Color(220, 225, 235), payload.lua_path .. "\\n")
    end

    local function readPayload()
        local raw = file.Read(DATA_FILE, "DATA")
        if not raw or raw == "" then return nil end
        local parsed = util.JSONToTable(raw)
        if not istable(parsed) or not isnumber(parsed.seq) then return nil end
        if parsed.seq <= lastSeq then return nil end
        return parsed
    end

    if SERVER then
        util.AddNetworkString(NET_MSG)

        timer.Create("GMPT_HotReload_SV", 0.25, 0, function()
            if not game.SinglePlayer() and #player.GetHumans() > 1 then return end
            local payload = readPayload()
            if not payload then return end
            lastSeq = payload.seq

            if payload.realm == "sv" or payload.realm == "sh" then
                runPayload(payload)
            end
            if payload.realm == "cl" or payload.realm == "sh" then
                local encoded = util.TableToJSON(payload)
                if encoded and #encoded < 60000 then
                    net.Start(NET_MSG)
                    net.WriteString(encoded)
                    net.Broadcast()
                else
                    net.Start(NET_MSG)
                    net.WriteString("")
                    net.Broadcast()
                end
            end
        end)
    end

    if CLIENT then
        net.Receive(NET_MSG, function()
            local raw = net.ReadString()
            local payload = (raw ~= "") and util.JSONToTable(raw) or readPayload()
            if not istable(payload) or not isnumber(payload.seq) then return end
            if payload.seq <= lastSeq then return end
            lastSeq = payload.seq
            runPayload(payload)
        end)

        -- Direct fallback for singleplayer/local client files
        timer.Create("GMPT_HotReload_CL", 0.25, 0, function()
            local payload = readPayload()
            if not payload then return end
            if payload.realm == "cl" or payload.realm == "sh" then
                lastSeq = payload.seq
                runPayload(payload)
            end
        end)
    end
    """

    static func bridgeFileURL(gmodPath: String) -> URL {
        URL(fileURLWithPath: gmodPath)
            .appendingPathComponent("garrysmod/addons", isDirectory: true)
            .appendingPathComponent(addonFolderName, isDirectory: true)
            .appendingPathComponent("lua/autorun", isDirectory: true)
            .appendingPathComponent("gmodpatchtool_hotreload.lua")
    }

    static func addonRootURL(gmodPath: String) -> URL {
        URL(fileURLWithPath: gmodPath)
            .appendingPathComponent("garrysmod/addons", isDirectory: true)
            .appendingPathComponent(addonFolderName, isDirectory: true)
    }

    static func isInstalled(gmodPath: String?) -> Bool {
        guard let gmodPath else { return false }
        return FileManager.default.fileExists(atPath: bridgeFileURL(gmodPath: gmodPath).path)
    }

    static func install(gmodPath: String) throws {
        let target = bridgeFileURL(gmodPath: gmodPath)
        try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
        try bridgeLuaSource.data(using: .utf8)?.write(to: target, options: .atomic)
    }

    static func remove(gmodPath: String) throws {
        let root = addonRootURL(gmodPath: gmodPath)
        if FileManager.default.fileExists(atPath: root.path) {
            try FileManager.default.removeItem(at: root)
        }
        let dataFile = URL(fileURLWithPath: gmodPath)
            .appendingPathComponent("garrysmod/data", isDirectory: true)
            .appendingPathComponent(dataFileName)
        if FileManager.default.fileExists(atPath: dataFile.path) {
            try FileManager.default.removeItem(at: dataFile)
        }
    }
}

final class LuaFSEventsWatcher: @unchecked Sendable {
    private var stream: FSEventStreamRef?
    private let queue = DispatchQueue(label: "com.solsticegamestudios.gmodpatchtool.lua-watcher", qos: .utility)
    private var pendingWork: [String: DispatchWorkItem] = [:]
    private var seq: Int64 = Int64(Date().timeIntervalSince1970 * 1000)
    private let gmodPath: String
    private let onReload: @Sendable (String, LuaRealm) -> Void
    private let maxInlineBytes = 512 * 1024

    init(
        gmodPath: String,
        watchPath: String,
        onReload: @escaping @Sendable (String, LuaRealm) -> Void
    ) {
        self.gmodPath = gmodPath
        self.onReload = onReload

        var context = FSEventStreamContext(
            version: 0,
            info: Unmanaged.passUnretained(self).toOpaque(),
            retain: nil,
            release: nil,
            copyDescription: nil
        )

        let flags = FSEventStreamCreateFlags(
            kFSEventStreamCreateFlagFileEvents |
            kFSEventStreamCreateFlagNoDefer |
            kFSEventStreamCreateFlagUseCFTypes
        )

        let callback: FSEventStreamCallback = { _, info, _, eventPaths, eventFlags, _ in
            guard let info else { return }
            let watcher = Unmanaged<LuaFSEventsWatcher>.fromOpaque(info).takeUnretainedValue()
            let paths = Unmanaged<CFArray>.fromOpaque(eventPaths).takeUnretainedValue() as? [String] ?? []
            for (idx, path) in paths.enumerated() {
                let flag = eventFlags[idx]
                let isFile = (flag & UInt32(kFSEventStreamEventFlagItemIsFile)) != 0
                let isRelevant = (flag & UInt32(
                    kFSEventStreamEventFlagItemModified |
                    kFSEventStreamEventFlagItemCreated |
                    kFSEventStreamEventFlagItemRenamed
                )) != 0
                guard isFile, isRelevant else { continue }
                watcher.schedule(path: path)
            }
        }

        if let s = FSEventStreamCreate(
            kCFAllocatorDefault,
            callback,
            &context,
            [watchPath] as CFArray,
            FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
            0.12,
            flags
        ) {
            self.stream = s
            FSEventStreamSetDispatchQueue(s, queue)
            FSEventStreamStart(s)
        }
    }

    private func schedule(path: String) {
        guard path.lowercased().hasSuffix(".lua") else { return }
        if path.contains("/\(LuaHotReloadBridge.addonFolderName)/") { return }

        pendingWork[path]?.cancel()
        let work = DispatchWorkItem { [weak self] in
            self?.emitReload(for: path)
        }
        pendingWork[path] = work
        queue.asyncAfter(deadline: .now() + 0.15, execute: work)
    }

    private func emitReload(for fullPath: String) {
        pendingWork.removeValue(forKey: fullPath)
        let fm = FileManager.default
        guard fm.isReadableFile(atPath: fullPath),
              let data = try? Data(contentsOf: URL(fileURLWithPath: fullPath)),
              !data.isEmpty,
              let code = String(data: data, encoding: .utf8) else {
            return
        }

        let normalizedGmod = URL(fileURLWithPath: gmodPath).standardizedFileURL.path
        let normalizedFile = URL(fileURLWithPath: fullPath).standardizedFileURL.path
        guard normalizedFile.hasPrefix(normalizedGmod) else { return }

        let relFromRoot = String(normalizedFile.dropFirst(normalizedGmod.count)).trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let gamePath: String
        if let range = relFromRoot.range(of: "garrysmod/") {
            gamePath = String(relFromRoot[range.upperBound...])
        } else {
            gamePath = relFromRoot
        }

        let luaPath: String
        if let range = gamePath.range(of: "/lua/") {
            luaPath = String(gamePath[range.upperBound...])
        } else if gamePath.hasPrefix("lua/") {
            luaPath = String(gamePath.dropFirst(4))
        } else {
            return
        }

        let realm = LuaRealm.infer(from: "/" + gamePath)
        seq += 1

        var payload: [String: Any] = [
            "seq": seq,
            "realm": realm.rawValue,
            "lua_path": luaPath,
            "game_path": gamePath,
        ]
        if data.count <= maxInlineBytes {
            payload["code"] = code
        }

        let dataDir = URL(fileURLWithPath: gmodPath).appendingPathComponent("garrysmod/data", isDirectory: true)
        let dest = dataDir.appendingPathComponent(LuaHotReloadBridge.dataFileName)
        do {
            try fm.createDirectory(at: dataDir, withIntermediateDirectories: true)
            let jsonData = try JSONSerialization.data(withJSONObject: payload, options: [])
            let tmp = dataDir.appendingPathComponent(".gmpt_reload.\(seq).tmp")
            try jsonData.write(to: tmp, options: .atomic)
            if fm.fileExists(atPath: dest.path) {
                _ = try fm.replaceItemAt(dest, withItemAt: tmp)
            } else {
                try fm.moveItem(at: tmp, to: dest)
            }
            onReload(luaPath, realm)
        } catch {
            // Non-fatal watcher write error
        }
    }

    func stop() {
        for item in pendingWork.values { item.cancel() }
        pendingWork.removeAll()
        if let stream {
            FSEventStreamStop(stream)
            FSEventStreamInvalidate(stream)
            FSEventStreamRelease(stream)
            self.stream = nil
        }
    }

    deinit {
        stop()
    }
}
