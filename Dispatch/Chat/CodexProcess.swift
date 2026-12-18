import Foundation
import Darwin

struct AgentProcess: Equatable, Codable, Sendable {
    let executable: String
    let pid: pid_t
    let startedSeconds: UInt64
    let startedMicroseconds: UInt64
    /// What the app reads of a process (proc_bsdinfo), by name as the helper records its process facts: a recording
    /// keeps these fields, never the OS struct (its layout, and fields nothing reads, such as the process name).
    struct Info: Codable, Equatable {
        let uid: UInt32, parent: pid_t, foreground: UInt32, tty: UInt32
        let startedSeconds: UInt64, startedMicroseconds: UInt64
    }
    static func info(_ pid: pid_t) -> Info? {
        System.process("info", pid) { () -> Info? in
            var value = proc_bsdinfo()
            guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &value, Int32(MemoryLayout.size(ofValue: value))) == MemoryLayout.size(ofValue: value) else { return nil }
            return Info(uid: value.pbi_uid, parent: pid_t(value.pbi_ppid), foreground: value.e_tpgid, tty: value.e_tdev,
                        startedSeconds: value.pbi_start_tvsec, startedMicroseconds: value.pbi_start_tvusec)
        }
    }
    static func capture(_ pid: pid_t) -> AgentProcess? {
        guard let info = info(pid), info.uid == System.uid else { return nil }
        guard let executable = System.process("path", pid, { () -> String? in
            var path = [CChar](repeating: 0, count: 4096)
            guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { return nil }
            return String(decoding: path.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)
        }) else { return nil }
        return AgentProcess(executable: executable, pid: pid, startedSeconds: info.startedSeconds, startedMicroseconds: info.startedMicroseconds)
    }
    var alive: Bool { Self.capture(pid) == self }
    /// Whether `process` still runs, read as one recorded value (`process.alive`): a replay answers what the recording
    /// saw, never this Mac's process table. nil: no process.
    static func alive(_ process: AgentProcess?) -> Bool {
        guard let process else { return false }
        return System.process("alive", process) { process.alive }
    }
    /// The process's working directory, while it is still the process captured (an SSH launcher's, for its new shells).
    var directory: String? { System.process("directory", self) { () -> String? in
        guard alive else { return nil }
        var info = proc_vnodepathinfo()
        guard proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, 0, &info, Int32(MemoryLayout.size(ofValue: info))) == MemoryLayout.size(ofValue: info),
              alive else { return nil }
        let path = withUnsafeBytes(of: info.pvi_cdir.vip_path) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        return path.hasPrefix("/") ? path : nil
    } }
    func owns(foreground: UInt64) -> Bool { alive && foreground > 1 && UInt64(max(0, System.process("group", pid) { getpgid(pid) })) == foreground }
}

extension AgentProcess {
    /// The foreground process group of a terminal device, from the processes attached to it.
    static func foregroundGroup(device: UInt32) -> UInt64? { System.process("foreground", device) { () -> UInt64? in
        var pids = [pid_t](repeating: 0, count: 256)
        let count = proc_listpids(UInt32(PROC_TTY_ONLY), device, &pids, Int32(pids.count * MemoryLayout<pid_t>.size))
        guard count > 0 else { return nil }
        return pids.prefix(Int(count) / MemoryLayout<pid_t>.size).lazy.compactMap { info($0) }
            .first { $0.foreground > 1 }.map { UInt64($0.foreground) }
    } }

    /// What closing terminal `device` would end besides its shell: every other process on it (running, stopped with ⌃Z,
    /// or in the background), by executable name, each name once ("" for one whose path this account cannot read, such
    /// as `sudo`'s). The shell is the terminal's session leader. As in the helper's close check (`darwin::jobs`), any
    /// other process counts. Nil when the device lists no processes.
    static func jobs(device: UInt32) -> [String]? { System.process("jobs", device) { () -> [String]? in
        var pids = [pid_t](repeating: 0, count: 1024)
        let count = proc_listpids(UInt32(PROC_TTY_ONLY), device, &pids, Int32(pids.count * MemoryLayout<pid_t>.size))
        guard count > 0 else { return nil }
        var names: [String] = []
        for pid in pids.prefix(Int(count) / MemoryLayout<pid_t>.size) where pid > 0 && getsid(pid) != pid {
            var path = [CChar](repeating: 0, count: 4096)
            let name = proc_pidpath(pid, &path, UInt32(path.count)) > 0
                ? URL(fileURLWithPath: String(decoding: path.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self)).lastPathComponent : ""
            if !names.contains(name) { names.append(name) }
        }
        return names
    } }

    static func members(of group: pid_t, maximum: Int = 262_144) -> [AgentProcess] { System.process("members", [group, pid_t(maximum)]) {
        let bytes = proc_listpids(UInt32(PROC_PGRP_ONLY), UInt32(group), nil, 0)
        guard bytes > 0, bytes < 1_048_576 else { return [] }
        var pids = [pid_t](repeating: 0, count: min(max(1, maximum), Int(bytes) / MemoryLayout<pid_t>.size + 32))
        let count = proc_listpids(UInt32(PROC_PGRP_ONLY), UInt32(group), &pids, Int32(pids.count * MemoryLayout<pid_t>.size))
        guard count > 0 else { return [] }
        return pids.prefix(Int(count) / MemoryLayout<pid_t>.size).compactMap(capture).filter { $0.owns(foreground: UInt64(group)) }
    } }
    var arguments: [String]? { System.process("arguments", self) { () -> [String]? in
        var mib: [Int32] = [CTL_KERN, KERN_PROCARGS2, pid]
        var size = 262_144
        var bytes = [UInt8](repeating: 0, count: size)
        guard sysctl(&mib, 3, &bytes, &size, nil, 0) == 0, size > 4 else { return nil }
        let argc = bytes.withUnsafeBytes { $0.loadUnaligned(as: Int32.self) }
        guard argc > 0, argc < 8192 else { return nil }
        var offset = 4
        while offset < size && bytes[offset] != 0 { offset += 1 } // executable path
        while offset < size && bytes[offset] == 0 { offset += 1 }
        var args: [String] = []
        for _ in 0..<argc {
            guard offset < size else { return nil }
            let start = offset
            while offset < size && bytes[offset] != 0 { offset += 1 }
            args.append(String(decoding: bytes[start..<offset], as: UTF8.self)); offset += 1
        }
        return args
    } }
}
