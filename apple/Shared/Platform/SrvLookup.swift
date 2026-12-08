import Foundation
import dnssd
import XeniaCore

/// DNS SRV lookups through the system's resolver (dnssd), for finding XMPP servers: on iPhone
/// the core can't read the system's DNS settings itself. Each lookup runs on its own serial
/// queue, never on the main thread or Swift's cooperative pool, and gives up after a few
/// seconds; the core then connects to the domain itself.
nonisolated final class SrvLookup: SrvResolver {
    func resolve(name: String) async -> [SrvRecord] {
        await withCheckedContinuation { continuation in
            SrvQuery.start(name: name) { records in
                continuation.resume(returning: records)
            }
        }
    }
}

/// One `DNSServiceQueryRecord` for SRV records, finished exactly once: with what arrived when
/// the answer is complete, or with nothing after an error or the timeout.
///
/// `@unchecked Sendable`: its state is only touched on `queue`, where dnssd calls back too
/// (`DNSServiceSetDispatchQueue`) and where the service is deallocated, as dnssd requires.
private nonisolated final class SrvQuery: @unchecked Sendable {
    private static let timeout: DispatchTimeInterval = .seconds(5)
    private static let maxRecords = 32

    private let queue = DispatchQueue(label: "dev.xenia.srv-lookup")
    private var service: DNSServiceRef?
    private var timer: DispatchSourceTimer?
    private var records: [SrvRecord] = []
    private var completion: (@Sendable ([SrvRecord]) -> Void)?

    private init(completion: @escaping @Sendable ([SrvRecord]) -> Void) {
        self.completion = completion
    }

    static func start(name: String, completion: @escaping @Sendable ([SrvRecord]) -> Void) {
        let query = SrvQuery(completion: completion)
        query.queue.async { query.begin(name: name) }
    }

    private func begin(name: String) {
        // Kept alive while dnssd holds the context; released in `finish`.
        let context = Unmanaged.passRetained(self).toOpaque()
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + Self.timeout)
        timer.setEventHandler { [weak self] in self?.finish() }
        self.timer = timer
        timer.resume()

        var ref: DNSServiceRef?
        let started = DNSServiceQueryRecord(
            &ref,
            0,
            0,
            name,
            UInt16(kDNSServiceType_SRV),
            UInt16(kDNSServiceClass_IN),
            { _, flags, _, error, _, _, _, length, data, _, context in
                guard let context else { return }
                let query = Unmanaged<SrvQuery>.fromOpaque(context).takeUnretainedValue()
                query.received(flags: flags, error: error, data: data, length: length)
            },
            context
        )
        guard started == DNSServiceErrorType(kDNSServiceErr_NoError), let ref else {
            finish()
            return
        }
        service = ref
        guard DNSServiceSetDispatchQueue(ref, queue) == DNSServiceErrorType(kDNSServiceErr_NoError) else {
            finish()
            return
        }
    }

    private func received(flags: DNSServiceFlags, error: DNSServiceErrorType, data: UnsafeRawPointer?, length: UInt16) {
        guard completion != nil else { return }
        // No such record, no network, a refused query: no records.
        guard error == DNSServiceErrorType(kDNSServiceErr_NoError) else {
            finish()
            return
        }
        if flags & DNSServiceFlags(kDNSServiceFlagsAdd) != 0, let data, records.count < Self.maxRecords,
           let record = Self.parse(UnsafeRawBufferPointer(start: data, count: Int(length))) {
            records.append(record)
        }
        if flags & DNSServiceFlags(kDNSServiceFlagsMoreComing) == 0 {
            finish()
        }
    }

    private func finish() {
        guard let completion else { return }
        self.completion = nil
        timer?.cancel()
        timer = nil
        if let service {
            DNSServiceRefDeallocate(service)
            self.service = nil
        }
        completion(records)
        Unmanaged.passUnretained(self).release()
    }

    /// SRV rdata (RFC 2782): priority, weight and port, then the target as uncompressed DNS
    /// labels. Anything malformed, oversized or not ASCII is dropped; the core checks the name
    /// again before using it.
    static func parse(_ rdata: UnsafeRawBufferPointer) -> SrvRecord? {
        let bytes = [UInt8](rdata)
        guard bytes.count >= 7 else { return nil }
        func word(_ at: Int) -> UInt16 { UInt16(bytes[at]) << 8 | UInt16(bytes[at + 1]) }
        var labels: [String] = []
        var index = 6
        var nameLength = 0
        while true {
            guard index < bytes.count else { return nil }
            let length = Int(bytes[index])
            index += 1
            if length == 0 { break }
            // Over 63 is a compression pointer or garbage, neither valid here.
            guard length <= 63, index + length <= bytes.count else { return nil }
            nameLength += length + 1
            guard nameLength <= 255,
                  let label = String(bytes: bytes[index ..< index + length], encoding: .ascii) else { return nil }
            labels.append(label)
            index += length
        }
        let target = labels.isEmpty ? "." : labels.joined(separator: ".")
        return SrvRecord(target: target, port: word(4), priority: word(0), weight: word(2))
    }
}
