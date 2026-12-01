import Foundation
import os
import Synchronization
import XeniaCore

/// The Rust core's log records, in the unified log under `dev.xenia.core`, one category per
/// module ("xenia_xmpp::omemo"). Where a record was logged is public; what it says may name
/// people, rooms or servers, so it stays private (readable with private data turned on).
nonisolated final class CoreLog: LogSink {
    private let loggers = Mutex<[String: Logger]>([:])

    func log(level: LogLevel, target: String, location: String, message: String) {
        let category = target.split(separator: "::").prefix(2).joined(separator: "::")
        let logger = loggers.withLock { loggers in
            if let logger = loggers[category] { return logger }
            let logger = Logger(subsystem: "dev.xenia.core", category: category)
            loggers[category] = logger
            return logger
        }
        let type: OSLogType = switch level {
        case .debug: .debug
        case .info: .info
        case .warning: .default
        case .error: .error
        }
        logger.log(level: type, "\(location, privacy: .public) \(message, privacy: .private)")
    }
}
