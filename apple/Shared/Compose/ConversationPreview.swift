import XeniaCore
import SwiftUI

/// The recent messages of the conversation New Message would continue, as Messages shows them
/// under the To line: newest at the bottom, scrolling, but nothing in it to act on.
struct ConversationPreview: View {
    let ref: ConversationRef

    @Environment(AppModel.self) private var model
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast
    @State private var conversation: ConversationModel

    init(ref: ConversationRef) {
        self.ref = ref
        _conversation = State(initialValue: ConversationModel(ref: ref, focus: .live))
    }

    var body: some View {
        let room = model.conversation(ref)
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(conversation.rows.suffix(Self.shown)) { row in
                    TimelineRowView(row: row)
                }
            }
            // The times a row keeps past its trailing edge (shown by a swipe in the conversation)
            // stay out of sight here.
            .clipped()
            .padding(.horizontal, Theme.Metrics.pageMargin)
            .padding(.vertical, Theme.Spacing.m)
            .allowsHitTesting(false)
        }
        .defaultScrollAnchor(.bottom)
        .scrollDismissesKeyboard(.never)
        .environment(conversation)
        .environment(\.conversationContext, ConversationContext(
            isGroup: !(room?.isDm ?? false),
            ownBubble: .of(ref.accountId, in: model, dark: colorScheme == .dark, increasedContrast: colorSchemeContrast == .increased)
        ))
        .environment(\.accountID, ref.accountId)
        .task { await conversation.open(model: model) }
        .onDisappear { conversation.close() }
        .accessibilityElement(children: .contain)
    }

    /// Enough to see where the conversation stands; the rest is in the conversation.
    private static let shown = 40
}
