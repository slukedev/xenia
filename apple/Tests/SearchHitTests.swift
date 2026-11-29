import Foundation
import Testing
import XeniaCore
@testable import Xenia

struct SearchHitTests {
    @Test func `results rank by how well they answer, then by time`() async {
        let hits = [
            Self.hit("$scattered", score: 24, at: 30),
            Self.hit("$older-phrase", score: 1_024, at: 10),
            Self.hit("$newer-phrase", score: 1_024, at: 20),
        ]
        let ranked = await SearchModel.ranked(hits)
        #expect(ranked.map(\.eventId) == ["$newer-phrase", "$older-phrase", "$scattered"])
    }

    @Test func `only the matched words are emphasized`() {
        let marks = [
            TextMark(text: "…said ", isMatch: false),
            TextMark(text: "finer grind", isMatch: true),
            TextMark(text: " helps", isMatch: false),
        ]
        let text = HitText.marked(marks)
        #expect(String(text.characters) == "…said finer grind helps")
        let emphasized = text.runs.filter { $0.inlinePresentationIntent == .stronglyEmphasized }.map { String(text[$0.range].characters) }
        #expect(emphasized == ["finer grind"])
    }

    @Test func `a result says who sent it before its words`() {
        let hit = Self.hit("$1", score: 10, at: 0)
        #expect(String(HitText.line(hit, sender: "Maya").characters) == "Maya: finer grind")
        #expect(String(HitText.line(hit, sender: nil).characters) == "finer grind")
    }

    @Test func `a photo without words reads as what it is`() {
        let hit = MessageHit(
            accountId: "a", roomId: "!coffee:localhost", eventId: "$1", senderId: "@maya:localhost", senderName: "Maya",
            senderAvatarUrl: nil, isOwn: false, body: .image(caption: nil), text: "", timestampMs: 0, score: 0, snippet: []
        )
        #expect(String(HitText.line(hit, sender: nil).characters) == Copy.preview(of: .image(caption: nil)))
    }

    private static func hit(_ eventID: String, score: UInt32, at timestamp: Int64) -> MessageHit {
        MessageHit(
            accountId: "a", roomId: "!coffee:localhost", eventId: eventID, senderId: "@maya:localhost", senderName: "Maya",
            senderAvatarUrl: nil, isOwn: false, body: .text(text: "finer grind"), text: "finer grind", timestampMs: timestamp,
            score: score, snippet: [TextMark(text: "finer grind", isMatch: true)]
        )
    }
}
