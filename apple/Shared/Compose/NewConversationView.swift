import XeniaCore
import SwiftUI

/// New Message (pick a person, and the chat opens) and New Group (pick people, name it, create).
struct NewConversationView: View {
    enum Mode: Equatable {
        case message
        case group
        /// Adding people to an existing room.
        case invite(ConversationRef)

        var picksMany: Bool { self != .message }

        var isInvite: Bool {
            if case .invite = self { true } else { false }
        }
    }

    let mode: Mode
    /// The account it starts from, when the screen it opened from says; otherwise chosen here.
    let account: AccountId?

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var directory: [Person] = []
    @State private var isSearching = false
    @State private var selected: [Person] = []
    @State private var groupName = ""
    @State private var working: String?
    @State private var error: String?
    @FocusState private var searchFocused: Bool
    @State private var chosen: AccountId?
    @State private var knownPeople: [Person] = []

    var body: some View {
        #if os(macOS)
        VStack(alignment: .leading, spacing: 0) {
            Text(title)
                .font(.title2.bold())
                .padding([.horizontal, .top], Theme.Spacing.xl)
                .padding(.bottom, Theme.Spacing.s)
            fields
                .padding(.horizontal, Theme.Spacing.xl)
            results
                .frame(minHeight: 280, maxHeight: 380)
            Divider()
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                if mode.picksMany {
                    Button(confirmTitle, action: confirm)
                        .buttonStyle(.borderedProminent)
                        .keyboardShortcut(.defaultAction)
                        .disabled(selected.isEmpty || working != nil)
                }
            }
            .padding(Theme.Spacing.xl)
        }
        .frame(width: 440)
        .task(id: DirectoryQuery(query: query, account: from?.id)) { await searchDirectory() }
        .errorAlert("Couldn’t Start the Conversation", message: $error)
        #else
        NavigationStack {
            VStack(spacing: 0) {
                fields
                    .padding(.leading, Theme.Spacing.l)
                Divider()
                results
                    .listStyle(.plain)
            }
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
                if mode.picksMany {
                    ToolbarItem(placement: .confirmationAction) {
                        Button(confirmTitle, role: .confirm, action: confirm)
                            .disabled(selected.isEmpty || working != nil)
                    }
                }
            }
        }
        .task(id: DirectoryQuery(query: query, account: from?.id)) { await searchDirectory() }
        .errorAlert("Couldn’t Start the Conversation", message: $error)
        .sensoryFeedback(.selection, trigger: selected.count)
        #endif
    }

    private var title: LocalizedStringKey {
        switch mode {
        case .message: "New Message"
        case .group: "New Group"
        case .invite: "Add People"
        }
    }

    private var confirmTitle: LocalizedStringKey {
        if case .invite = mode { return "Add" }
        return "Create"
    }

    private func confirm() {
        if case .invite(let ref) = mode { invite(ref) } else { createGroup() }
    }

    private func invite(_ ref: ConversationRef) {
        guard !selected.isEmpty, working == nil else { return }
        working = "invite"
        Task {
            defer { working = nil }
            do {
                try await model.messenger.invite(conversation: ref, userIds: selected.map(\.userId))
                dismiss()
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    /// The header rows, as in Mail and Messages: From (with several accounts), To with the chosen
    /// people as tokens, and a group's name. Labels sit in one column, rows between hairlines.
    private var fields: some View {
        Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: Theme.Spacing.s, verticalSpacing: 0) {
            if !mode.isInvite, eligible.count > 1 {
                HeaderRow(Text("From:")) {
                    Picker(AccountsCopy.from, selection: Binding(
                        get: { from?.id },
                        set: { new in
                            guard new != from?.id else { return }
                            chosen = new
                            selected = []
                            directory = []
                        }
                    )) {
                        ForEach(eligible, id: \.id) { account in
                            Text(account.displayTitle)
                                .tag(AccountId?.some(account.id))
                        }
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .fixedSize()
                }
                rowDivider
            }
            HeaderRow(Text("To:")) {
                RecipientsLayout {
                    ForEach(selected, id: \.userId) { person in
                        RecipientToken(name: person.name) { toggle(person) }
                    }
                    HStack(spacing: Theme.Spacing.s) {
                        TextField(selected.isEmpty ? addressPrompt : "", text: $query)
                            .textFieldStyle(.plain)
                            .focused($searchFocused)
                            .onSubmit(chooseFirst)
                            .autocorrectionDisabled()
                            #if os(iOS)
                            .textInputAutocapitalization(.never)
                            .keyboardType(.emailAddress)
                            #endif
                        if isSearching {
                            ProgressView().controlSize(.small)
                        }
                    }
                }
                .animation(Theme.Motion.row, value: selected.map(\.userId))
            }
            if mode == .group {
                rowDivider
                HeaderRow(Text("Name:")) {
                    TextField("Optional", text: $groupName)
                        .textFieldStyle(.plain)
                }
            }
        }
        .onAppear { searchFocused = true }
        .task(id: from?.id) { loadKnownPeople() }
    }

    private var rowDivider: some View {
        GridRow {
            Divider().gridCellColumns(2)
        }
    }

    private var results: some View {
        let people = candidates
        return List {
            if let typed = typedUserID, !people.contains(where: { $0.userId == typed }) {
                Section {
                    Button { choose(Person(userId: typed, displayName: nil, avatarUrl: nil)) } label: {
                        PersonRow(person: Person(userId: typed, displayName: nil, avatarUrl: nil), isWorking: working == typed)
                    }
                    .buttonStyle(.plain)
                }
            }
            if !people.isEmpty {
                Section(query.isEmpty ? "Recent" : "People") {
                    ForEach(people, id: \.userId) { person in
                        Button { choose(person) } label: {
                            PersonRow(
                                person: person,
                                isWorking: working == person.userId,
                                isSelected: selected.contains(where: { $0.userId == person.userId }),
                                isSelectable: mode.picksMany
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .environment(\.accountID, from?.id)
        .overlay {
            if people.isEmpty, typedUserID == nil, !isSearching,
               query.trimmingCharacters(in: .whitespaces).count >= 2 {
                ContentUnavailableView {
                    Label("No One Found", systemImage: "person.crop.circle.badge.questionmark")
                } description: {
                    Text("Type their full address, like \(exampleAddress).")
                }
            }
        }
    }

    /// The accounts this can start from.
    private var eligible: [AccountInfo] {
        switch mode {
        case .message: model.accounts(where: \.directChats)
        case .group: model.accounts(where: \.groups)
        case .invite(let ref): model.account(ref.accountId).map { [$0] } ?? []
        }
    }

    /// The account it starts from: the one chosen, the one it was opened for, or the first.
    private var from: AccountInfo? {
        let accounts = eligible
        return accounts.first { $0.id == chosen } ?? accounts.first { $0.id == account } ?? accounts.first
    }

    /// People you already chat with in that account first, then the directory's matches.
    private var candidates: [Person] {
        let term = normalizeForSearch(text: query.trimmingCharacters(in: .whitespaces))
        let matchingKnown = term.isEmpty ? Array(knownPeople.prefix(12)) : knownPeople.filter {
            normalizeForSearch(text: $0.name).contains(term) || normalizeForSearch(text: $0.userId).contains(term)
        }
        var seen = Set(matchingKnown.map(\.userId))
        let me = from?.address
        let extra = directory.filter { seen.insert($0.userId).inserted && $0.userId != me }
        return matchingKnown + extra
    }

    /// A full address typed into the field, as the account's network writes them.
    private var typedUserID: String? {
        let text = query.trimmingCharacters(in: .whitespaces)
        guard text.count > 3, !text.contains(" ") else { return nil }
        switch from?.network ?? .matrix {
        case .matrix:
            return text.hasPrefix("@") && text.contains(":") ? text : nil
        case .xmpp:
            return XMPPSignInModel.domain(of: text) != nil ? text : nil
        }
    }

    private var exampleAddress: String {
        switch from?.network ?? .matrix {
        case .matrix: "@maya:matrix.org"
        case .xmpp: "maya@example.org"
        }
    }

    private var addressPrompt: String {
        switch from?.network ?? .matrix {
        case .matrix: AccountsCopy.matrixAddressPrompt
        case .xmpp: AccountsCopy.addressPrompt
        }
    }

    /// The people in the account's one-to-one chats, read once per account.
    private func loadKnownPeople() {
        guard let id = from?.id else {
            knownPeople = []
            return
        }
        knownPeople = model.allConversations.compactMap { room in
            guard room.accountId == id, room.isDm, !room.isInvite, let user = room.dmUserId else { return nil }
            return Person(userId: user, displayName: room.name, avatarUrl: room.avatarUrl)
        }
    }

    private func searchDirectory() async {
        let term = query.trimmingCharacters(in: .whitespaces)
        guard term.count >= 2 else {
            directory = []
            isSearching = false
            return
        }
        isSearching = true
        do {
            try await Task.sleep(for: .milliseconds(250))
            guard let account = from?.id else { return }
            let found = try await model.messenger.searchPeople(accountId: account, query: term)
            // Only the answer for what's typed now counts.
            guard !Task.isCancelled, term == query.trimmingCharacters(in: .whitespaces) else { return }
            directory = found
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled else { return }
            directory = []
        }
        isSearching = false
    }

    /// Return takes the top result: a typed address, or the first person listed. With the field
    /// empty and people chosen, it creates the group (the field would otherwise keep the Return).
    private func chooseFirst() {
        if query.trimmingCharacters(in: .whitespaces).isEmpty {
            if mode.picksMany, !selected.isEmpty { confirm() }
        } else if let typed = typedUserID, !candidates.contains(where: { $0.userId == typed }) {
            choose(Person(userId: typed, displayName: nil, avatarUrl: nil))
        } else if let first = candidates.first {
            choose(first)
        }
    }

    private func toggle(_ person: Person) {
        if let index = selected.firstIndex(where: { $0.userId == person.userId }) {
            selected.remove(at: index)
        } else {
            selected.append(person)
        }
    }

    private func choose(_ person: Person) {
        switch mode {
        case .group, .invite:
            toggle(person)
            query = ""
        case .message:
            guard working == nil else { return }
            working = person.userId
            Task {
                defer { working = nil }
                do {
                    guard let account = from?.id else { return }
                    let ref = try await model.messenger.startDirectChat(accountId: account, userId: person.userId)
                    dismiss()
                    model.navigation.open(ref)
                } catch {
                    self.error = Copy.error(error)
                }
            }
        }
    }

    private func createGroup() {
        guard !selected.isEmpty, working == nil else { return }
        working = "group"
        Task {
            defer { working = nil }
            do {
                guard let account = from?.id else { return }
                let ref = try await model.messenger.createGroup(accountId: account, name: groupName, userIds: selected.map(\.userId))
                dismiss()
                model.navigation.open(ref)
            } catch {
                self.error = Copy.error(error)
            }
        }
    }
}

/// One header row: its label in the first column, the field beside it.
private struct HeaderRow<Content: View>: View {
    let label: Text
    @ViewBuilder let content: Content

    init(_ label: Text, @ViewBuilder content: () -> Content) {
        self.label = label
        self.content = content()
    }

    var body: some View {
        GridRow {
            label
                .foregroundStyle(.secondary)
                .gridColumnAlignment(.leading)
                .padding(.vertical, Theme.Spacing.m)
            content
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, Theme.Spacing.m)
                .padding(.trailing, Theme.Spacing.l)
        }
    }
}

/// A chosen person in the To line. Tapping it takes them off.
private struct RecipientToken: View {
    let name: String
    let remove: () -> Void

    var body: some View {
        Button(action: remove) {
            HStack(spacing: 4) {
                Text(name).lineLimit(1)
                Image(systemName: "xmark")
                    .font(.caption2.weight(.bold))
                    .foregroundStyle(.tint.opacity(0.7))
            }
            .foregroundStyle(.tint)
            .padding(.horizontal, Theme.Spacing.s)
            .padding(.vertical, 3)
            .background(.tint.opacity(0.12), in: .capsule)
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("Remove \(name)"))
        .transition(.scale(scale: 0.8).combined(with: .opacity))
    }
}

/// Tokens wrap like Mail's To line; the last subview (the typing field) takes what's left of
/// the last line, or a line of its own when too little is left.
private struct RecipientsLayout: Layout {
    var spacing: CGFloat = 6
    var lineSpacing: CGFloat = 6
    var minimumField: CGFloat = 120

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? 320
        let height = arrange(width: width, subviews: subviews).map(\.maxY).max() ?? 0
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (frame, subview) in zip(arrange(width: bounds.width, subviews: subviews), subviews) {
            subview.place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                proposal: ProposedViewSize(frame.size)
            )
        }
    }

    /// Frames in lines, each item centered on its line's height.
    private func arrange(width: CGFloat, subviews: Subviews) -> [CGRect] {
        var lines: [[(index: Int, size: CGSize, x: CGFloat)]] = [[]]
        var x: CGFloat = 0
        for (index, subview) in subviews.enumerated() {
            var size: CGSize
            if index == subviews.count - 1 {
                if x > 0, width - x < minimumField {
                    lines.append([])
                    x = 0
                }
                let fieldWidth = max(width - x, 0)
                size = CGSize(width: fieldWidth, height: subview.sizeThatFits(ProposedViewSize(width: fieldWidth, height: nil)).height)
            } else {
                size = subview.sizeThatFits(ProposedViewSize(width: width, height: nil))
                size.width = min(size.width, width)
                if x > 0, x + size.width > width {
                    lines.append([])
                    x = 0
                }
            }
            lines[lines.count - 1].append((index, size, x))
            x += size.width + spacing
        }
        var frames = [CGRect](repeating: .zero, count: subviews.count)
        var y: CGFloat = 0
        for line in lines where !line.isEmpty {
            let height = line.map(\.size.height).max() ?? 0
            for item in line {
                frames[item.index] = CGRect(
                    origin: CGPoint(x: item.x, y: y + (height - item.size.height) / 2),
                    size: item.size
                )
            }
            y += height + lineSpacing
        }
        return frames
    }
}
