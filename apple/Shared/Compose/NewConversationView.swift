import XeniaCore
import SwiftUI

/// Add People: picks people to invite to a conversation. New chats and groups start in
/// `NewMessageView`.
struct NewConversationView: View {
    enum Mode: Equatable {
        case invite(ConversationRef)
    }

    let mode: Mode
    let account: AccountId?

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var query = ""
    @State private var directory: [Person] = []
    @State private var isSearching = false
    @State private var selected: [Person] = []
    @State private var selectedToken: String?
    @State private var working = false
    @State private var error: String?
    @FocusState private var searchFocused: Bool
    @State private var knownPeople: [Person] = []

    private var ref: ConversationRef {
        switch mode { case .invite(let ref): ref }
    }

    var body: some View {
        #if os(macOS)
        MacSheet(width: MacSheetMetrics.listWidth, dividesBar: true) {
            MacSheetHeader(ComposeCopy.addPeople)
            fields
                .padding(.horizontal, MacSheetMetrics.margin)
            results
                .frame(height: MacSheetMetrics.listHeight)
        } actions: {
            SheetCancelButton { dismiss() }
            Button("Add", action: invite)
                .sheetPrimaryAction()
                .disabled(selected.isEmpty || working)
        }
        .task(id: DirectoryQuery(query: query, account: from?.id)) { await searchDirectory() }
        .errorAlert("Couldn’t Add People", message: $error)
        #else
        NavigationStack {
            VStack(spacing: 0) {
                fields
                    .padding(.horizontal, Theme.Metrics.pageMargin)
                Divider()
                results
                    .listStyle(.plain)
            }
            .navigationTitle(ComposeCopy.addPeople)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add", role: .confirm, action: invite)
                        .disabled(selected.isEmpty || working)
                }
            }
        }
        .task(id: DirectoryQuery(query: query, account: from?.id)) { await searchDirectory() }
        .errorAlert("Couldn’t Add People", message: $error)
        .sensoryFeedback(.selection, trigger: selected.count)
        #endif
    }

    private func invite() {
        guard !selected.isEmpty, !working else { return }
        working = true
        Task {
            defer { working = false }
            do {
                try await model.messenger.invite(conversation: ref, userIds: selected.map(\.userId))
                dismiss()
            } catch {
                self.error = Copy.error(error)
            }
        }
    }

    private var fields: some View {
        VStack(alignment: .leading, spacing: 0) {
            HeaderRow(ComposeCopy.to) {
                RecipientsLayout {
                    ForEach(selected, id: \.userId) { person in
                        RecipientToken(
                            name: person.name,
                            isSelected: selectedToken == person.userId,
                            select: { selectedToken = person.userId },
                            remove: { toggle(person) }
                        )
                        .transition(reduceMotion ? .opacity : .scale(scale: 0.85).combined(with: .opacity))
                    }
                    HStack(spacing: Theme.Spacing.s) {
                        TextField(selected.isEmpty ? ComposeCopy.addressPrompt(network) : "", text: $query)
                            .textFieldStyle(.plain)
                            .focused($searchFocused)
                            .onSubmit(chooseFirst)
                            .onKeyPress(.delete) {
                                guard query.isEmpty, let last = selected.last else { return .ignored }
                                if selectedToken == last.userId { toggle(last) } else { selectedToken = last.userId }
                                return .handled
                            }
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
        }
        .onAppear { searchFocused = true }
        .task(id: from?.id) { loadKnownPeople() }
    }

    private var results: some View {
        let people = candidates
        return List {
            if let typed = typedUserID, !people.contains(where: { $0.userId == typed }) {
                Section {
                    Button { choose(Person(userId: typed, displayName: nil, avatarUrl: nil)) } label: {
                        PersonRow(person: Person(userId: typed, displayName: nil, avatarUrl: nil), isSelectable: true)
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
                                isSelected: selected.contains(where: { $0.userId == person.userId }),
                                isSelectable: true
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
                    Text(ComposeCopy.fullAddress(network))
                }
            }
        }
    }

    private var from: AccountInfo? { model.account(ref.accountId) }

    private var network: Network { from?.network ?? .matrix }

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

    private var typedUserID: String? {
        RecipientInput.address(query, network: network)
    }

    private func loadKnownPeople() {
        knownPeople = model.allConversations.compactMap { room in
            guard room.accountId == ref.accountId, room.isDm, !room.isInvite, let user = room.dmUserId else { return nil }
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
            let found = try await model.messenger.searchPeople(accountId: ref.accountId, query: term)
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

    /// Return takes the top result; with the field empty and people chosen, it adds them.
    private func chooseFirst() {
        if query.trimmingCharacters(in: .whitespaces).isEmpty {
            if !selected.isEmpty { invite() }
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
        selectedToken = nil
    }

    private func choose(_ person: Person) {
        toggle(person)
        query = ""
    }
}
