import XeniaCore
import SwiftUI

/// New Message, as Messages has it: who it's to, and the first message. One person opens or
/// starts their chat; two or more make a group, with an optional name.
struct NewMessageView: View {
    enum Field: Hashable { case to, name, message }

    @State private var compose: NewMessageModel
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @FocusState private var focus: Field?

    init(compose: NewMessageModel) {
        _compose = State(initialValue: compose)
    }

    var body: some View {
        content
            .onAppear {
                if compose.known.isEmpty { compose.setKnown(from: model.allConversations) }
                focus = .to
            }
            // Sent ones were taken already; what's left would wait on disk until next launch.
            .onDisappear { compose.staged.discardAll() }
            .task(id: DirectoryQuery(query: compose.query, account: compose.fromID)) {
                await compose.searchDirectory(messenger: model.messenger)
            }
            .onChange(of: compose.query) { withAnimation(motion) { compose.queryChanged() } }
            .task(id: compose.lookup) { await findExisting() }
            .onChange(of: NewMessageModel.eligible(in: model, asGroup: compose.startsAsGroup).map(\.id)) {
                withAnimation(motion) {
                    compose.update(accounts: NewMessageModel.eligible(in: model, asGroup: compose.startsAsGroup))
                }
            }
            .task(id: compose.unnamed.map(\.id)) { await nameTyped() }
            #if os(iOS)
            .sensoryFeedback(.selection, trigger: compose.recipients.count)
            .sensoryFeedback(.error, trigger: compose.failures)
            #endif
            .tint(Color.ownBubble)
    }

    @ViewBuilder
    private var content: some View {
        #if os(macOS)
        VStack(spacing: 0) {
            HStack {
                Text(title)
                    .font(.headline)
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .controlSize(.small)
            }
            .padding(.horizontal, Theme.Spacing.l)
            .padding(.top, Theme.Spacing.m)
            .padding(.bottom, Theme.Spacing.xs)
            page
                .frame(maxHeight: .infinity)
        }
        .frame(minWidth: 460, idealWidth: 540, maxWidth: 720, minHeight: 380, idealHeight: 480, maxHeight: 720)
        #else
        NavigationStack {
            page
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel", role: .cancel) { dismiss() }
                    }
                    // Without a message: Create makes the group, Open opens the chat. Typing
                    // one hands over to the Send arrow by the field.
                    if let title = compose.startTitle {
                        ToolbarItem(placement: .confirmationAction) {
                            if compose.isSending {
                                ProgressView()
                            } else {
                                Button(title, role: .confirm, action: send)
                                    .disabled(!compose.canSend)
                            }
                        }
                    }
                }
        }
        .presentationDetents([.large])
        #endif
    }

    private var title: String {
        compose.startsAsGroup ? ComposeCopy.newGroup : ComposeCopy.newMessage
    }

    @ViewBuilder
    private var page: some View {
        if compose.accounts.isEmpty {
            ContentUnavailableView {
                Label(ComposeCopy.noAccounts, systemImage: "person.crop.circle.badge.plus")
            } actions: {
                Button(ComposeCopy.addAccount) { model.navigation.sheet = .addAccount }
                    .buttonStyle(.borderedProminent)
            }
        } else {
            VStack(spacing: 0) {
                header
                    .padding(.horizontal, Theme.Metrics.pageMargin)
                Divider()
                below
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { composer }
        }
    }

    // MARK: Header

    /// From, To and a group's name, as Mail lays out its header: labels in one column, each row
    /// between hairlines. The name row grows in with the second person and folds away with them.
    private var header: some View {
        VStack(alignment: .leading, spacing: 0) {
            if compose.showsFrom {
                HeaderRow(ComposeCopy.from) {
                    FromChooser(accounts: compose.accounts, selection: compose.fromID) { id in
                        withAnimation(motion) { compose.setFrom(id) }
                        focus = .to
                    }
                }
                Divider()
            }
            HeaderRow(ComposeCopy.to) { toLine }
            if compose.showsGroupName {
                VStack(alignment: .leading, spacing: 0) {
                    Divider()
                    HeaderRow(ComposeCopy.name) {
                        TextField(ComposeCopy.groupName, text: $compose.groupName)
                            .textFieldStyle(.plain)
                            .focused($focus, equals: .name)
                            .submitLabel(.next)
                            .onSubmit { focus = .message }
                    }
                }
                .transition(rowTransition)
            }
        }
        .clipped()
    }

    private var toLine: some View {
        HStack(alignment: .firstTextBaseline, spacing: Theme.Spacing.s) {
            RecipientsLayout {
                ForEach(compose.recipients) { person in
                    RecipientToken(
                        name: person.name,
                        isSelected: compose.selectedToken == person.id,
                        select: {
                            withAnimation(Theme.Motion.press) { compose.selectedToken = person.id }
                            focus = .to
                        },
                        remove: { withAnimation(motion) { compose.remove(person) } }
                    )
                    .transition(tokenTransition)
                }
                TextField(compose.recipients.isEmpty ? ComposeCopy.addressPrompt(compose.network) : "", text: $compose.query)
                    .textFieldStyle(.plain)
                    .focused($focus, equals: .to)
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    .keyboardType(.emailAddress)
                    .submitLabel(compose.query.isEmpty ? .next : .done)
                    .keyboardRisesWithSheet()
                    #endif
                    .onSubmit(submitTo)
                    .onKeyPress(.delete) {
                        var handled = false
                        withAnimation(motion) { handled = compose.backspace() }
                        return handled ? .handled : .ignored
                    }
                    .onKeyPress(.downArrow) { moveHighlight(by: 1) }
                    .onKeyPress(.upArrow) { moveHighlight(by: -1) }
                    .onKeyPress(.escape) {
                        guard compose.isBrowsing else { return .ignored }
                        withAnimation(listMotion) { compose.isBrowsing = false }
                        return .handled
                    }
            }
            if compose.isSearching {
                ProgressView()
                    .controlSize(.small)
                    .transition(.opacity)
            }
            Button {
                withAnimation(listMotion) { compose.isBrowsing.toggle() }
                focus = .to
            } label: {
                Image(systemName: "plus.circle")
                    .imageScale(.large)
                    #if os(iOS)
                    .tapTarget(22)
                    #endif
            }
            .buttonStyle(.plain)
            .foregroundStyle(.tint)
            .accessibilityLabel(Text(ComposeCopy.addPeople))
            #if os(macOS)
            .help(ComposeCopy.addPeople)
            #endif
        }
        .animation(listMotion, value: compose.isSearching)
    }

    /// Whether the people in the To line already have a conversation, a moment after they
    /// change, so adding several in a row asks once.
    private func findExisting() async {
        guard let asked = compose.lookup else { return }
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }
        let found = await model.messenger.findConversation(accountId: asked.account, userIds: asked.people)
        guard !Task.isCancelled else { return }
        compose.found(found, for: asked)
    }

    /// An address typed in full shows as its owner's name once the server says it.
    private func nameTyped() async {
        for person in compose.unnamed {
            guard let found = try? await model.messenger.profile(accountId: person.account, userId: person.address),
                  !Task.isCancelled else { continue }
            withAnimation(motion) { compose.named(person, found) }
        }
    }

    private func moveHighlight(by step: Int) -> KeyPress.Result {
        var moved = false
        withAnimation(highlightMotion) { moved = compose.moveHighlight(by: step) }
        return moved ? .handled : .ignored
    }

    /// Return in the To line: who's typed becomes a token; with nothing typed, on to the message.
    private func submitTo() {
        if compose.query.trimmingCharacters(in: .whitespaces).isEmpty {
            if !compose.recipients.isEmpty { focus = compose.showsGroupName && compose.groupName.isEmpty ? .name : .message }
        } else {
            withAnimation(motion) { _ = compose.commit() }
            focus = .to
        }
    }

    // MARK: Below the header

    private var below: some View {
        let suggestions = compose.suggestions
        let note = suggestions.isEmpty ? compose.note : nil
        return ZStack(alignment: .top) {
            // The conversation's space, as in Messages: tapping it goes to the message.
            Color.clear
                .contentShape(.rect)
                .onTapGesture { if !compose.recipients.isEmpty { focus = .message } }
                .accessibilityHidden(true)
            if !suggestions.isEmpty {
                SuggestionList(
                    people: suggestions,
                    highlighted: compose.highlighted,
                    showsAccount: compose.showsFrom && compose.recipients.isEmpty,
                    accounts: compose.accounts,
                    motion: listMotion,
                    highlightMotion: highlightMotion,
                    hover: { index in withAnimation(highlightMotion) { compose.highlighted = index } },
                    choose: { person in
                        withAnimation(motion) { compose.add(person) }
                        focus = .to
                    }
                )
                .background(.background)
                // Gone at once when someone is chosen, so the header can grow into the space.
                .transition(.asymmetric(insertion: .opacity, removal: .opacity.animation(.easeOut(duration: 0.08))))
            } else if let existing = compose.existing {
                ConversationPreview(ref: existing)
                    .id(existing)
                    .transition(.opacity)
            } else if let note {
                Text(note)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, Theme.Metrics.pageMargin)
                    .padding(.vertical, Theme.Spacing.m)
                    .transition(.opacity)
            }
        }
        .animation(listMotion, value: suggestions.isEmpty)
        .animation(previewMotion, value: compose.existing)
        .animation(listMotion, value: note)
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.s) {
            if let error = compose.error {
                Text(error)
                    .font(.footnote)
                    .foregroundStyle(.red)
                    .padding(.horizontal, Theme.Spacing.s)
                    .keyframeAnimator(initialValue: CGFloat.zero, trigger: compose.failures) { line, x in
                        line.offset(x: reduceMotion ? 0 : x)
                    } keyframes: { _ in
                        KeyframeTrack {
                            SpringKeyframe(-7, duration: 0.07)
                            SpringKeyframe(6, duration: 0.08)
                            SpringKeyframe(-3, duration: 0.08)
                            SpringKeyframe(0, duration: 0.12)
                        }
                    }
                    .transition(.opacity)
            }
            FirstMessageField(
                text: $compose.text,
                placeholder: placeholder,
                canSend: compose.canSend && (compose.hasText || compose.staged.hasSendable || isMac),
                isSending: compose.isSending,
                sendLabel: ComposeCopy.send,
                startTitle: isMac ? compose.startTitle : nil,
                focus: $focus,
                focusValue: .message,
                staged: compose.staged,
                send: send
            )
        }
        .padding(.horizontal, Theme.Spacing.m)
        .padding(.top, Theme.Spacing.s)
        .padding(.bottom, bottomPadding)
        .animation(motion, value: compose.error)
    }

    private var isMac: Bool {
        #if os(macOS)
        true
        #else
        false
        #endif
    }

    private var placeholder: String {
        if model.hasSeveralAccounts, let from = compose.from {
            return AccountsCopy.composerPlaceholder(account: from.displayTitle)
        }
        return ComposeCopy.message
    }

    private var bottomPadding: CGFloat {
        #if os(macOS)
        Theme.Spacing.m
        #else
        Theme.Spacing.s
        #endif
    }

    private func send() {
        let navigation = model.navigation
        let staged = compose.staged
        compose.send(messenger: model.messenger) { ref in
            let outgoing = staged.takeSendable()
            if !outgoing.isEmpty { navigation.handedAttachments = (ref, outgoing) }
            #if os(iOS)
            // The conversation goes in behind the sheet first, unanimated, so the sheet slides
            // away to reveal it instead of the list pushing while it leaves.
            let sheet = navigation.sheet
            withTransaction(\.disablesAnimations, true) {
                navigation.open(ref)
                navigation.composerFocus = ref
                navigation.sheet = sheet
            }
            Task { @MainActor in navigation.sheet = nil }
            #else
            navigation.open(ref)
            navigation.composerFocus = ref
            #endif
        }
    }

    // MARK: Motion

    private var motion: Animation {
        reduceMotion ? .easeOut(duration: 0.15) : .snappy(duration: 0.3, extraBounce: 0.08)
    }

    /// Rows coming and going as the words change: quick, so typing never waits on them.
    private var listMotion: Animation {
        reduceMotion ? .easeOut(duration: 0.12) : .snappy(duration: 0.2)
    }

    private var previewMotion: Animation {
        .easeInOut(duration: reduceMotion ? 0.15 : 0.25)
    }

    private var highlightMotion: Animation {
        reduceMotion ? .easeOut(duration: 0.1) : .snappy(duration: 0.16)
    }

    /// A new token takes the place of the words it was typed from, growing out of where they
    /// start; the field moves along after it.
    private var tokenTransition: AnyTransition {
        reduceMotion ? .opacity : .scale(scale: 0.8, anchor: .leading).combined(with: .opacity)
    }

    /// The rows below make room as the stack grows, so the row itself only fades.
    private var rowTransition: AnyTransition { .opacity }
}

/// People matching what's typed, under the To line. Rows come and go in place as the words
/// change; on the Mac the arrow keys and the pointer slide the highlight, and Return takes it.
private struct SuggestionList: View {
    let people: [Recipient]
    let highlighted: Int
    let showsAccount: Bool
    let accounts: [AccountInfo]
    let motion: Animation
    let highlightMotion: Animation
    let hover: (Int) -> Void
    let choose: (Recipient) -> Void

    @Namespace private var highlight

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(people.enumerated()), id: \.element.id) { index, person in
                        Button { choose(person) } label: {
                            SuggestionRow(person: person, account: showsAccount ? accountTitle(person.account) : nil)
                                .background {
                                    if isMac, index == highlighted {
                                        // Soft, so the names stay readable while it slides.
                                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                                            .fill(.tint.opacity(0.16))
                                            .matchedGeometryEffect(id: "highlight", in: highlight)
                                    }
                                }
                        }
                        .buttonStyle(.plain)
                        .id(person.id)
                        // Rows leaving go at once, so the ones moving up never pass through them.
                        .transition(.asymmetric(insertion: .opacity, removal: .opacity.animation(.easeOut(duration: 0.06))))
                        #if os(macOS)
                        .onHover { if $0 { hover(index) } }
                        #endif
                    }
                }
                .padding(.vertical, Theme.Spacing.xs)
                #if os(macOS)
                .padding(.horizontal, Theme.Spacing.s)
                #endif
                .animation(motion, value: people.map(\.id))
                .animation(highlightMotion, value: highlighted)
            }
            .scrollDismissesKeyboard(.never)
            .onChange(of: highlighted) { _, index in
                guard isMac, people.indices.contains(index) else { return }
                proxy.scrollTo(people[index].id)
            }
        }
    }

    private func accountTitle(_ id: AccountId) -> String? {
        accounts.first { $0.id == id }?.displayTitle
    }

    private var isMac: Bool {
        #if os(macOS)
        true
        #else
        false
        #endif
    }
}

private struct SuggestionRow: View {
    let person: Recipient
    let account: String?

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            AvatarView(name: person.name, seed: person.address, url: person.avatarUrl, size: avatarSize, account: person.account)
            VStack(alignment: .leading, spacing: 1) {
                Text(person.name)
                    .lineLimit(1)
                if person.name != person.address {
                    Text(person.address)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: Theme.Spacing.s)
            if let account {
                Text(account)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
        .padding(.vertical, verticalPadding)
        .padding(.horizontal, horizontalPadding)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }

    private var avatarSize: CGFloat {
        #if os(macOS)
        28
        #else
        36
        #endif
    }

    private var verticalPadding: CGFloat {
        #if os(macOS)
        Theme.Spacing.xs + 1
        #else
        Theme.Spacing.s
        #endif
    }

    private var horizontalPadding: CGFloat {
        #if os(macOS)
        Theme.Spacing.s
        #else
        Theme.Metrics.pageMargin
        #endif
    }
}
