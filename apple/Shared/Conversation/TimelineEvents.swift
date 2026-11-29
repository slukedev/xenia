import Foundation
import Synchronization
import XeniaCore

/// Receives a timeline's updates on the core's threads and applies them on the main thread, in
/// order. Which rows changed in place is worked out here, off the main thread, so the timeline
/// only measures and redraws those, without comparing every row while scrolling waits.
final class TimelineEvents: TimelineListener, @unchecked Sendable {
    nonisolated(unsafe) weak var conversation: ConversationModel?

    /// The rows as last sent, by ID.
    private nonisolated let previous = Mutex<[String: TimelineRow]>([:])

    nonisolated init() {}

    nonisolated func onUpdate(update: TimelineUpdate) {
        let (changed, links) = previous.withLock { previous in
            let current = Dictionary(update.rows.map { (Self.rowID($0), $0) }, uniquingKeysWith: { first, _ in first })
            let changed = Self.changedRows(from: previous, to: current)
            let fresh = update.rows.filter { previous[Self.rowID($0)] == nil || changed.contains(Self.rowID($0)) }
            previous = current
            return (changed, LinkPreviews.findLinks(in: fresh))
        }
        DispatchQueue.main.async {
            MainActor.assumeIsolated { self.conversation?.apply(update, changed: changed, links: links) }
        }
    }

    nonisolated func onTyping(people: [Reader]) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated { self.conversation?.apply(typing: people) }
        }
    }

    /// A row's ID, as `TimelineRow.id` gives it on the main actor.
    nonisolated static func rowID(_ row: TimelineRow) -> String {
        switch row {
        case .message(let message): message.id
        case .header(let id, _), .noteGroup(let id, _), .readMarker(let id), .start(let id): id
        case .note(let line): line.id
        }
    }

    /// Rows that were there before and are different now. New and gone rows aren't changes: the
    /// timeline inserts and removes those.
    nonisolated static func changedRows(from old: [String: TimelineRow], to new: [String: TimelineRow]) -> Set<String> {
        var changed: Set<String> = []
        for (id, row) in new {
            if let before = old[id], before != row { changed.insert(id) }
        }
        return changed
    }
}
